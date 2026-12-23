//! Restore locations and stable bookmarks. Tasks and tab IDs never cross restarts.
use super::*;
use crate::{platform, storage::Store};
use drift_core::v1::{ActionError, SavedTabs, SessionState, saved_tab::Content};

pub(crate) struct TabMemory {
    file: Store<SavedTabs>,
    pending: Option<SavedTabs>,
    timer: Option<Task<()>>,
}

impl TabMemory {
    pub(crate) const FILE: &'static str = "tabs.pb";

    fn load(&mut self) -> Result<Option<(SavedTabs, SessionState)>, ActionError> {
        let Some(bytes) = self.file.snapshot()? else {
            return Ok(None);
        };
        let saved = SavedTabs::from_storage(bytes).ok_or(ActionError::InvalidData)?;
        if saved.tabs.is_empty() {
            return Ok(None);
        }
        let state = saved.resume().ok_or(ActionError::InvalidData)?;
        // Purely lexical. A disconnected share is still a valid tab.
        let valid = |place: &drift_core::v1::Location| {
            place.is_trash()
                || filesystem::path(place)
                    .is_some_and(|path| path.is_absolute() || platform::server(&path).is_some())
        };
        if !state
            .tabs
            .iter()
            .all(|tab| match (tab.navigation(), tab.analysis()) {
                (Some(nav), _) => nav.history.iter().all(valid),
                (_, Some(analysis)) => analysis
                    .folders
                    .iter()
                    .all(|item| item.path.as_ref().is_some_and(|p| valid(&p.clone().into()))),
                _ => tab.new_tab_location().is_none_or(valid),
            })
        {
            return Err(ActionError::InvalidData);
        }
        Ok(Some((saved, state)))
    }
}

impl Drop for TabMemory {
    fn drop(&mut self) {
        // Closing during the debounce interval must keep the final edit.
        if let Some(tabs) = self.pending.take() {
            let _ = self.file.save(tabs);
        }
    }
}

impl Explorer {
    pub(super) fn open_tabs(
        &mut self,
        mut folders: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut memory = self.host.shortcuts.as_ref().map(|store| TabMemory {
            file: store.sibling(TabMemory::FILE),
            pending: None,
            timer: None,
        });
        let saved = memory
            .as_mut()
            .map(TabMemory::load)
            .transpose()
            .map(Option::flatten);
        let invalid = saved.is_err();
        if folders.is_empty()
            && let Ok(Some((tabs, state))) = saved
        {
            self.session = state;
            self.panes = crate::view::PaneWidths::restored(tabs.tabs_width, tabs.tree_width);
            for entry in &tabs.tabs {
                let tab = &self.session.tabs[entry.position as usize];
                let mut listing = Listing::for_tab(tab);
                listing.sort.folders_first = self.settings.values.folders_first;
                if let Some(Content::Navigation(nav)) = &entry.content
                    && listing.is_directory()
                {
                    listing.resume_folder(nav);
                }
                self.listings.insert(tab.id, listing);
            }
            self.dispatch(Action::ActivateTab(self.session.active_tab_id), window, cx);
            self.tree.resume_branches(&tabs.expanded, &self.host, cx);
        } else {
            if folders.is_empty() {
                folders.push(
                    std::env::current_dir()
                        .ok()
                        .or_else(std::env::home_dir)
                        .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR)),
                );
            }
            for path in folders {
                let path = platform::resolve(None, &path);
                self.dispatch(Action::OpenTab(location(&path)), window, cx);
            }
        }
        if invalid {
            self.notify(Notice::Error(text::TABS_READ_ERROR), cx);
        } else {
            self.tab_memory = memory;
            if self.tab_memory.is_some() {
                cx.on_release(|view, _| view.flush_tabs()).detach();
                cx.on_app_quit(|view, _| {
                    view.flush_tabs();
                    std::future::ready(())
                })
                .detach();
            }
        }
    }

    pub(crate) fn flush_tabs(&mut self) {
        if let Some(mut memory) = self.tab_memory.take() {
            memory.pending = Some(self.saved_tabs(true));
            // Dropping the store drains writes before reopening a tray window.
        }
    }

    fn saved_tabs(&self, closing: bool) -> SavedTabs {
        let mut saved = self.session.saved_tabs();
        saved.tabs_width = f32::from(self.panes.tabs).round() as u32;
        saved.tree_width = f32::from(self.panes.tree).round() as u32;
        saved.expanded = self.tree.saved_branches();
        for entry in &mut saved.tabs {
            let tab = &self.session.tabs[entry.position as usize];
            if let Some(Content::Navigation(nav)) = &mut entry.content
                && !tab.is_trash()
            {
                self.listings[&tab.id].save_folder(nav, closing);
            }
        }
        saved
    }

    pub(crate) fn remember_tabs(&mut self, cx: &mut Context<Self>) {
        if self.tab_memory.is_none() {
            return;
        }
        let saved = self.saved_tabs(false);
        let memory = self.tab_memory.as_mut().unwrap();
        memory.pending = Some(saved);
        memory.timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let reply = view.update(cx, |this, _| {
                let memory = this.tab_memory.as_mut()?;
                Some(memory.file.save(memory.pending.take()?))
            });
            let Ok(Some(reply)) = reply else { return };
            let error = match reply {
                Ok(rx) => rx.recv().await.unwrap_or_default().failure(),
                Err(error) => Some(error),
            };
            if let Some(error) = error {
                let _ = view.update(cx, |this, cx| {
                    let message = if error == ActionError::Conflict {
                        this.tab_memory = None;
                        text::TABS_SAVE_CONFLICT
                    } else {
                        text::TABS_SAVE_ERROR
                    };
                    this.notify(Notice::Error(message), cx);
                });
            }
        }));
    }
}
