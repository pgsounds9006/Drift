//! A tab owns one live listing. Session changes, restoration and the isolated
//! onboarding preview are the only ways to create or remove that pair.
use super::Explorer;
use crate::{
    feedback::Notice,
    filesystem::{self, location},
    listing::{Listing, ListingOrigin, ScanId, SnapshotId, analysis::Analysis},
    localization::text,
    platform,
    storage::Store,
};
use drift_core::{
    transition,
    v1::{
        ActionError, DirectoryEvent, DirectoryPatch, Effect, EndAnalysis, Event, FilterRecent,
        Outcome, SavedTabs, SearchSession, SearchStatus, SessionState, SnapshotRef, StartSearch,
        Tab, event::Action, saved_tab::Content,
    },
};
use gpui_kit::{Context, Task, Window};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Default)]
pub(crate) struct Tabs {
    state: SessionState,
    live: HashMap<u64, LiveTab>,
    activation: u64,
    next_snapshot: u64,
    memory: Option<TabMemory>,
}

// Activation order belongs to open tabs, including duplicates of the same
// folder. It is neither persisted as a visit nor shared across windows.
struct LiveTab {
    listing: Listing,
    last_active: u64,
}

impl LiveTab {
    fn new(tab: &Tab) -> Self {
        Self {
            listing: Listing::for_tab(tab),
            last_active: 0,
        }
    }
}

#[test]
fn opening_the_active_history_tab_succeeds_without_changing_the_id() {
    let mut tabs = Tabs::default();
    let location = crate::filesystem::location(std::path::Path::new(r"C:\example"));
    tabs.apply(Action::OpenTab(location)).unwrap();
    let first = tabs
        .apply(Action::OpenRecent(Default::default()))
        .unwrap()
        .target;
    let again = tabs
        .apply(Action::OpenRecent(Default::default()))
        .unwrap()
        .target;
    assert_eq!(first, again);
    let before = tabs.state.clone();
    assert_eq!(
        tabs.apply(Action::ActivateTab(u64::MAX)).err(),
        Some(Outcome::TabNotFound)
    );
    assert_eq!(tabs.state, before);
    tabs.state.last_id = u64::MAX - 1;
    assert_eq!(tabs.check_id_capacity(2), Err(Outcome::IdExhausted));
    assert_eq!(tabs.check_id_capacity(1), Ok(()));
}

pub(super) struct TabChange {
    pub(super) effects: Vec<Effect>,
    pub(super) target: u64,
    pub(super) active: ActiveChange,
    pub(super) visit: bool,
}

// Tab membership can change without replacing the current input context.
#[derive(Clone, Copy)]
pub(super) enum ActiveChange {
    Unchanged,
    Navigate,
    Reveal { index: usize, opening: bool },
}

impl Tabs {
    pub(crate) fn state(&self) -> &SessionState {
        &self.state
    }

    pub(crate) fn ordered(&self) -> &[Tab] {
        &self.state.tabs
    }

    pub(crate) fn active_id(&self) -> u64 {
        self.state.active_tab_id
    }

    pub(crate) fn active_tab(&self) -> Option<&Tab> {
        self.state.active_tab()
    }

    pub(crate) fn last_active_folder(&self, target: &Path) -> Option<u64> {
        let key = platform::path_key(target);
        self.ordered()
            .iter()
            .filter(|tab| {
                tab.location()
                    .and_then(filesystem::path)
                    .is_some_and(|path| platform::path_key(&path) == key)
            })
            .max_by_key(|tab| self.live[&tab.id].last_active)
            .map(|tab| tab.id)
    }

    pub(crate) fn active(&self) -> &Listing {
        &self.live[&self.active_id()].listing
    }

    pub(crate) fn active_mut(&mut self) -> &mut Listing {
        self.listing_mut(self.active_id()).unwrap()
    }

    pub(crate) fn listing(&self, id: u64) -> Option<&Listing> {
        self.live.get(&id).map(|tab| &tab.listing)
    }

    pub(crate) fn listing_mut(&mut self, id: u64) -> Option<&mut Listing> {
        self.live.get_mut(&id).map(|tab| &mut tab.listing)
    }

    // Borrow the metadata and its listing together without copying a tab's
    // history or looking up the row by its current position.
    pub(crate) fn pair_mut(&mut self, id: u64) -> Option<(&Tab, &mut Listing)> {
        Some((self.state.tab(id)?, &mut self.live.get_mut(&id)?.listing))
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (u64, &Listing)> {
        self.live.iter().map(|(&id, tab)| (id, &tab.listing))
    }

    pub(crate) fn for_matching(
        &mut self,
        matches: impl Fn(&Tab) -> bool,
        mut visit: impl FnMut(u64, &mut Listing),
    ) {
        for tab in &self.state.tabs {
            if matches(tab) {
                visit(tab.id, &mut self.live.get_mut(&tab.id).unwrap().listing);
            }
        }
    }

    pub(crate) fn origin(&self) -> ListingOrigin {
        ListingOrigin::new(self.active_id(), self.active().displayed)
    }

    pub(crate) fn at_mut(&mut self, origin: ListingOrigin) -> Option<&mut Listing> {
        self.listing_mut(origin.tab())
            .filter(|listing| listing.displayed == origin.snapshot())
    }

    pub(crate) fn snapshot(&mut self, count: usize) -> SnapshotRef {
        self.next_snapshot += 1;
        SnapshotRef {
            id: self.next_snapshot,
            entry_count: count as u64,
        }
    }

    // Check a multi-step command before committing its first transition.
    // No other command can allocate IDs during one window update.
    pub(super) fn check_id_capacity(&self, count: u64) -> Result<(), Outcome> {
        self.state
            .last_id
            .checked_add(count)
            .map(|_| ())
            .ok_or(Outcome::IdExhausted)
    }

    fn transition(&mut self, action: Action) -> Result<Vec<Effect>, Outcome> {
        let result = transition(
            std::mem::take(&mut self.state),
            Event {
                action: Some(action),
            },
        );
        let outcome = result.outcome();
        self.state = result.state.expect("transition returns a session");
        match outcome {
            Outcome::Applied => Ok(result.effects),
            rejected => Err(rejected),
        }
    }

    // Background traffic never reconciles tab membership or emits UI commands.
    // Keep this private so a caller cannot discard the effects of a navigation.
    fn update(&mut self, action: Action) -> Result<(), Outcome> {
        let effects = self.transition(action)?;
        debug_assert!(effects.is_empty());
        Ok(())
    }

    pub(super) fn replace_collection(
        &mut self,
        change: drift_core::v1::ReplaceCollection,
    ) -> Result<u64, Outcome> {
        self.update(Action::ReplaceCollection(change))?;
        Ok(self.state.last_id)
    }

    pub(super) fn accept_directory(&mut self, event: DirectoryEvent) -> bool {
        self.update(Action::Directory(event)).is_ok()
    }

    pub(crate) fn patch(&mut self, patch: DirectoryPatch) -> Option<&mut Listing> {
        let id = patch.tab_id;
        self.update(Action::PatchDirectory(patch)).ok()?;
        self.listing_mut(id)
    }

    // Both kinds of query allocate one ID in the transition. Capture it
    // before the caller can advance this session again.
    pub(crate) fn start_search(
        &mut self,
        request: StartSearch,
    ) -> Result<(&SearchSession, &mut Listing), Outcome> {
        let id = request.tab_id;
        self.update(Action::StartSearch(request))?;
        let (tab, listing) = self.pair_mut(id).ok_or(Outcome::InvalidState)?;
        Ok((tab.search().ok_or(Outcome::InvalidState)?, listing))
    }

    pub(crate) fn filter_recent(
        &mut self,
        id: u64,
        filter: String,
    ) -> Option<(SnapshotId, &mut Listing)> {
        self.update(Action::FilterRecent(FilterRecent { tab_id: id, filter }))
            .ok()?;
        Some((SnapshotId::Query(self.state.last_id), self.listing_mut(id)?))
    }

    pub(crate) fn search_status(&mut self, status: SearchStatus) {
        let _ = self.update(Action::SearchStatus(status));
    }

    pub(super) fn replace_analysis(
        &mut self,
        change: drift_core::v1::ReplaceAnalysis,
    ) -> Result<(), Outcome> {
        let id = change.tab_id;
        self.update(Action::ReplaceAnalysis(change))?;
        // Drop the scan, pending file reads, tree and selection as one unit.
        *self
            .listing_mut(id)
            .and_then(Listing::analysis_mut)
            .ok_or(Outcome::InvalidState)? = Analysis::default();
        Ok(())
    }

    pub(super) fn start_analysis(&mut self, id: u64) -> Result<u64, Outcome> {
        self.update(Action::StartAnalysis(id))?;
        Ok(self.state.last_id)
    }

    pub(super) fn pending_analysis(&mut self, id: u64, request_id: u64) -> Option<&mut Analysis> {
        let (tab, listing) = self.pair_mut(id)?;
        tab.analysis().filter(|a| a.request_id == request_id)?;
        listing.analysis_mut()
    }

    pub(super) fn end_analysis(&mut self, tab_id: u64, request_id: u64) -> Option<&mut Listing> {
        self.update(Action::EndAnalysis(EndAnalysis { tab_id, request_id }))
            .ok()?;
        self.listing_mut(tab_id)
    }

    pub(super) fn cancel_scan(&mut self, id: u64, request: ScanId) {
        if let Some(view) = self.listing_mut(id)
            && view.scan_id == Some(request)
        {
            view.scan = None;
        }
    }

    pub(super) fn apply(&mut self, action: Action) -> Result<TabChange, Outcome> {
        let previous = self.active_id();
        let closed = match &action {
            Action::CloseTab(id) => Some(*id),
            _ => None,
        };
        let target = match &action {
            Action::RefreshTab(id) => Some(*id),
            _ => closed,
        };
        let opening = action.is_open_request();
        // An explicit activation also initializes the current tab on restore.
        let activate = opening || matches!(action, Action::ActivateTab(_));
        let navigate = matches!(
            action,
            Action::Navigate(_) | Action::Back(_) | Action::Forward(_) | Action::Refresh(_)
        );
        let new_location = matches!(&action, Action::Navigate(location)
            if self.active_tab().is_some_and(|tab| tab.location() != Some(location)));
        let visit = new_location
            || matches!(
                action,
                Action::OpenTab(_) | Action::Back(_) | Action::Forward(_)
            );

        let effects = self.transition(action)?;

        // A rejected close (including the last tab) must keep its tasks.
        if let Some(id) = closed {
            self.live.remove(&id);
        }
        let id = self.active_id();
        let active = if activate || id != previous {
            let index = self.state.tabs.iter().position(|tab| tab.id == id).unwrap();
            self.activation += 1;
            self.live
                .entry(id)
                .or_insert_with(|| LiveTab::new(&self.state.tabs[index]))
                .last_active = self.activation;
            ActiveChange::Reveal { index, opening }
        } else if navigate {
            ActiveChange::Navigate
        } else {
            ActiveChange::Unchanged
        };
        if new_location && id == previous {
            self.active_mut().discard_forward();
        }
        Ok(TabChange {
            effects,
            target: target.unwrap_or(id),
            active,
            visit,
        })
    }

    fn from_state(state: SessionState) -> Self {
        let live = state
            .tabs
            .iter()
            .map(|tab| (tab.id, LiveTab::new(tab)))
            .collect();
        Self {
            state,
            live,
            ..Self::default()
        }
    }

    fn restore(state: SessionState, saved: &SavedTabs, folders_first: bool) -> Self {
        let mut tabs = Self::from_state(state);
        for entry in &saved.tabs {
            let id = tabs.state.tabs[entry.position as usize].id;
            let listing = tabs.listing_mut(id).unwrap();
            listing.sort.folders_first = folders_first;
            if let Some(Content::Navigation(nav)) = &entry.content
                && listing.is_directory()
            {
                listing.resume_folder(nav);
            }
        }
        tabs
    }

    #[cfg(feature = "onboarding")]
    pub(crate) fn preview(&self, origin: Option<drift_core::v1::Location>) -> Self {
        let mut state = self.state.clone();
        // The lesson shows the source folder of a query without sharing its
        // live tasks or acquiring a writer for the user's session.
        if let Some(origin) = origin
            && let Some(tab) = state
                .tabs
                .iter_mut()
                .find(|tab| tab.id == state.active_tab_id)
        {
            tab.content = Some(drift_core::v1::tab::Content::Navigation(
                drift_core::v1::NavigationSession::dormant(origin),
            ));
            tab.return_to = None;
        }
        let mut preview = Self::from_state(state);
        preview.next_snapshot = self.next_snapshot;
        for (&id, tab) in &mut preview.live {
            let copy = &mut tab.listing;
            if let Some(list) = self.listing(id)
                && !list.is_query_tab()
            {
                copy.rows = list.rows.clone();
                copy.scan_id = list.scan_id;
                copy.displayed = list.displayed;
                copy.selection = list.selection.clone();
                copy.sort = list.sort;
                if list.is_collection() {
                    copy.details = list.details.clone();
                }
                if let crate::listing::ListingSource::Trash(copy_trash) = &mut copy.source
                    && let Some(trash) = list.trash()
                {
                    copy_trash.clone_from(trash);
                    copy.details = list.details.clone();
                }
            }
        }
        preview
    }

    #[cfg(any(feature = "onboarding", test))]
    pub(crate) fn can_save(&self) -> bool {
        self.memory.is_some()
    }

    #[cfg(all(test, feature = "onboarding"))]
    pub(crate) fn disable_save(&mut self) {
        self.memory = None;
    }

    fn saved(&self, closing: bool) -> SavedTabs {
        let mut saved = self.state.saved_tabs();
        let durable: Vec<_> = self
            .state
            .tabs
            .iter()
            .filter(|t| t.collection().is_none())
            .collect();
        for entry in &mut saved.tabs {
            let tab = durable[entry.position as usize];
            if let Some(Content::Navigation(nav)) = &mut entry.content
                && !tab.is_trash()
            {
                self.live[&tab.id].listing.save_folder(nav, closing);
            }
        }
        saved
    }
}

pub(crate) struct TabMemory {
    file: Store<SavedTabs>,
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

impl Explorer {
    pub(super) fn open_tabs(
        &mut self,
        mut folders: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut memory = self.host.shortcuts.as_ref().map(|store| TabMemory {
            file: store.sibling(TabMemory::FILE),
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
            self.panes = crate::view::PaneWidths::restored(tabs.tabs_width, tabs.tree_width);
            self.tabs = Tabs::restore(state, &tabs, self.settings.values.folders_first);
            self.dispatch(Action::ActivateTab(self.tabs.active_id()), window, cx);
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
            self.tabs.memory = memory;
            if self.tabs.memory.is_some() {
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
        if let Some(mut memory) = self.tabs.memory.take() {
            // Capture the final edit and bookmarks even during the debounce interval.
            let _ = memory.file.save(self.saved_tabs(true));
            // Dropping the store drains writes before reopening a tray window.
        }
    }

    fn saved_tabs(&self, closing: bool) -> SavedTabs {
        let mut saved = self.tabs.saved(closing);
        saved.tabs_width = f32::from(self.panes.tabs).round() as u32;
        saved.tree_width = f32::from(self.panes.tree).round() as u32;
        saved.expanded = self.tree.saved_branches();
        saved
    }

    pub(crate) fn remember_tabs(&mut self, cx: &mut Context<Self>) {
        if let Some(memory) = &mut self.tabs.memory {
            memory.schedule(cx);
        }
    }
}

impl TabMemory {
    fn schedule(&mut self, cx: &mut Context<Explorer>) {
        // Debounce the snapshot itself. Each IME change can update a search.
        self.timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let reply = view.update(cx, |this, _| {
                let saved = this.saved_tabs(false);
                let file = &mut this.tabs.memory.as_mut()?.file;
                let reply = file.save(saved);
                // GPUI's test scheduler cannot be woken by the native writer.
                #[cfg(test)]
                file.flush();
                Some(reply)
            });
            let Ok(Some(reply)) = reply else { return };
            let error = match reply {
                Ok(rx) => rx.recv().await.unwrap_or_default().failure(),
                Err(error) => Some(error),
            };
            if let Some(error) = error {
                let _ = view.update(cx, |this, cx| {
                    let message = if error == ActionError::Conflict {
                        this.tabs.memory = None;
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
