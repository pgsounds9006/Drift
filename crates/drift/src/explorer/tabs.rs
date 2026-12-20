//! Only committed locations and search text cross a restart. Directory scans,
//! input widgets, file selections and tab identities belong to one window.
use super::*;
use crate::{platform, search::Search, storage::Store};
use drift_core::v1::{SavedTab, SavedTabs, tab::Load};

pub(crate) struct TabMemory {
    file: Store<SavedTabs>,
    pending: Option<SavedTabs>,
    timer: Option<Task<()>>,
}

impl TabMemory {
    pub(crate) const FILE: &'static str = "tabs.pb";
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
        let mut restored = None;
        let saved = memory.as_mut().map(|m| {
            m.file.read(|tabs| {
                // This is purely lexical. A disconnected share is still a valid tab.
                if !tabs.tabs.iter().all(|t| {
                    t.location
                        .as_ref()
                        .and_then(filesystem::path)
                        .is_some_and(|path| path.is_absolute() || platform::server(&path).is_some())
                }) {
                    return false;
                }
                restored = tabs.resume();
                restored.is_some()
            })
        });
        if folders.is_empty()
            && let (Some(state), Some(Ok(tabs))) = (restored, &saved)
        {
            self.session = state;
            for entry in &tabs.tabs {
                let id = self.session.tabs[entry.position as usize].id;
                let mut listing = Listing::default();
                listing.sort.folders_first = self.settings.values.folders_first;
                listing.search = entry.search_query.clone().map(Search::restored);
                self.listings.insert(id, listing);
            }
            self.dispatch(Action::ActivateTab(self.session.active_tab_id), window, cx);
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
        if matches!(saved, Some(Err(_))) {
            self.notify(Notice::Error(text::TABS_READ_ERROR), cx);
        } else {
            self.tab_memory = memory;
        }
    }

    pub(crate) fn remember_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(memory) = self.tab_memory.as_mut() else {
            return;
        };
        let mut entries: Vec<_> = self.session.tabs.iter().enumerate().collect();
        entries.sort_unstable_by_key(|(_, tab)| tab.id);
        let mut saved = SavedTabs::default();
        for &(position, tab) in &entries {
            if tab.id == self.session.active_tab_id {
                saved.active_position = position as u32;
            }
            let return_index = match tab.load {
                Some(Load::Search(id) | Load::Recent(id)) => entries
                    .binary_search_by_key(&id, |(_, t)| t.id)
                    .ok()
                    .map(|i| i as u32),
                _ => None,
            };
            let search_query = match tab.load {
                Some(Load::Search(_)) => self.listings[&tab.id]
                    .search
                    .as_ref()
                    .map(|s| s.query.clone()),
                _ => None,
            };
            saved.tabs.push(SavedTab {
                position: position as u32,
                location: tab.location().cloned(),
                search_query,
                return_index,
                recent: matches!(tab.load, Some(Load::Recent(_))),
            });
        }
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
