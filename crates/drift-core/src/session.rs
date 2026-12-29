mod saved;

use crate::analysis::valid_targets;
use crate::directory;
use crate::v1::{
    AnalysisSession, Collection, CollectionSession, Effect, Empty, Event, ItemKind, Location,
    MoveTab, NavigationSession, Outcome, Placement, RecentSession, SearchError, SearchSession,
    SessionState, SnapshotRef, Tab, effect::Command, event::Action, navigation_session::Load,
    placement_preview, search_session::Load as SearchLoad, tab::Content,
};
use std::collections::BTreeSet;

type Effects = Result<Vec<Effect>, Outcome>;

impl Action {
    /// The active tab in the applied transition identifies the opened session.
    /// It may be an existing tab, and its first read need not have started.
    pub fn is_open_request(&self) -> bool {
        matches!(
            self,
            Self::OpenTab(_)
                | Self::OpenSearch(_)
                | Self::OpenRecent(_)
                | Self::OpenAnalysis(_)
                | Self::OpenCollection(_)
        )
    }
}

impl From<Command> for Effect {
    fn from(command: Command) -> Self {
        Self {
            command: Some(command),
        }
    }
}

impl Collection {
    pub const MAX_ITEMS: usize = 512;
    pub const MAX_TITLE: usize = 120;
    pub fn valid(&self) -> bool {
        !self.title.trim().is_empty()
            && self.title.chars().count() <= Self::MAX_TITLE
            && !self.title.chars().any(char::is_control)
            && (1..=Self::MAX_ITEMS).contains(&self.items.len())
            && self.items.iter().all(|item| {
                item.valid() && matches!(item.kind(), ItemKind::File | ItemKind::Folder)
            })
    }
}

impl Tab {
    pub fn collection(&self) -> Option<&CollectionSession> {
        match self.content.as_ref()? {
            Content::Collection(collection) => Some(collection),
            _ => None,
        }
    }

    pub fn analysis(&self) -> Option<&AnalysisSession> {
        match self.content.as_ref()? {
            Content::Analysis(analysis) => Some(analysis),
            _ => None,
        }
    }

    pub fn navigation(&self) -> Option<&NavigationSession> {
        match self.content.as_ref()? {
            Content::Navigation(nav) => Some(nav),
            _ => None,
        }
    }

    pub fn navigation_mut(&mut self) -> Option<&mut NavigationSession> {
        match self.content.as_mut()? {
            Content::Navigation(nav) => Some(nav),
            _ => None,
        }
    }

    pub fn search(&self) -> Option<&SearchSession> {
        match self.content.as_ref()? {
            Content::Search(search) => Some(search),
            _ => None,
        }
    }

    pub fn recent(&self) -> Option<&RecentSession> {
        match self.content.as_ref()? {
            Content::Recent(recent) => Some(recent),
            _ => None,
        }
    }

    pub fn is_trash(&self) -> bool {
        self.location().is_some_and(Location::is_trash)
    }

    pub fn location(&self) -> Option<&Location> {
        self.navigation()?.location()
    }

    /// Optional hint for opening a new tab. Never a file command target.
    pub fn new_tab_location(&self) -> Option<&Location> {
        match self.content.as_ref()? {
            Content::Navigation(nav) => nav.location(),
            Content::Search(s) => s.origin.as_ref(),
            Content::Recent(r) => r.origin.as_ref(),
            Content::Analysis(_) | Content::Collection(_) => None,
        }
    }

    pub fn directory_load(&self) -> Option<Load> {
        self.navigation()?.load
    }

    pub fn snapshot(&self) -> Option<SnapshotRef> {
        self.navigation()?.snapshot
    }
}

impl NavigationSession {
    pub fn location(&self) -> Option<&Location> {
        self.history.get(self.cursor as usize)
    }

    pub fn dormant(location: Location) -> Self {
        Self {
            history: vec![location],
            load: Some(Load::Dormant(Empty {})),
            ..Default::default()
        }
    }
}

impl SearchSession {
    fn idle(origin: Option<Location>, query: String) -> Self {
        Self {
            origin,
            query,
            load: Some(SearchLoad::Idle(Empty {})),
            ..Default::default()
        }
    }

    pub fn error(&self) -> Option<SearchError> {
        match self.load? {
            SearchLoad::Failed(code) => SearchError::try_from(code).ok(),
            _ => None,
        }
    }
}

impl SessionState {
    pub fn tab_placement(&self, movement: MoveTab) -> Option<Placement> {
        let source = self.tabs.iter().position(|tab| tab.id == movement.tab_id)?;
        Some(Placement {
            count: self.tabs.len() as u64,
            source_index: Some(source as u64),
            gap: Some(movement.gap),
        })
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tab(self.active_tab_id)
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    // Check routing invariants before accepting an event from a replay.
    fn valid(&self) -> bool {
        if self.tabs.is_empty() {
            return self.active_tab_id == 0;
        }
        let mut recent = false;
        let mut ids = BTreeSet::new();
        // Check links before adding requests to the same ID namespace. A link
        // must name a live tab, even if its old slot has since been reused.
        if !self
            .tabs
            .iter()
            .all(|t| t.id != 0 && t.id <= self.last_id && ids.insert(t.id))
            || !ids.contains(&self.active_tab_id)
            || self.tabs.iter().any(|t| {
                t.return_to
                    .is_some_and(|id| id == t.id || !ids.contains(&id))
            })
        {
            return false;
        }
        let mut snapshots = BTreeSet::new();
        let mut register = |id| id != 0 && id <= self.last_id && ids.insert(id);
        self.tabs.iter().all(|tab| match &tab.content {
            Some(Content::Collection(s)) => {
                tab.return_to.is_none_or(|id| id < tab.id)
                    && s.collection.as_ref().is_some_and(Collection::valid)
                    && (s.generation == tab.id || s.generation > tab.id && register(s.generation))
            }
            Some(Content::Analysis(a)) => {
                tab.return_to.is_none_or(|id| id < tab.id)
                    && valid_targets(&a.folders)
                    && (a.request_id == 0 || register(a.request_id))
            }
            Some(Content::Navigation(nav)) => {
                if tab.return_to.is_some()
                    || !nav.location().is_some_and(Location::valid)
                    || nav
                        .snapshot
                        .is_some_and(|s| s.id == 0 || !snapshots.insert(s.id))
                {
                    return false;
                }
                match nav.load {
                    Some(Load::Pending(p)) => {
                        register(p.request_id) && (p.last_sequence == 0 || nav.snapshot.is_some())
                    }
                    Some(Load::Ready(_)) => nav.snapshot.is_some(),
                    Some(Load::Dormant(_)) => {
                        nav.snapshot.is_none() && nav.history.iter().all(Location::valid)
                    }
                    Some(Load::Failed(code)) => {
                        nav.snapshot.is_none() && crate::v1::DirectoryError::known(code).is_some()
                    }
                    Some(Load::Cancelled(_)) => nav.snapshot.is_none(),
                    None => false,
                }
            }
            Some(Content::Recent(r)) => {
                !std::mem::replace(&mut recent, true)
                    && r.origin.as_ref().is_none_or(Location::valid)
                    && (r.query_id == 0 || register(r.query_id))
            }
            Some(Content::Search(s)) => {
                tab.return_to.is_none_or(|id| id < tab.id)
                    && s.origin.as_ref().is_none_or(Location::valid)
                    && crate::v1::search_request::Order::try_from(s.order).is_ok()
                    && match s.load {
                        Some(SearchLoad::Idle(_)) => {
                            s.query_id == 0 || s.query.is_empty() && register(s.query_id)
                        }
                        Some(SearchLoad::Failed(_)) => {
                            s.error().is_some_and(|e| e != SearchError::Unspecified)
                                && !s.query.is_empty()
                                && register(s.query_id)
                        }
                        Some(SearchLoad::Pending(_) | SearchLoad::Ready(_)) => {
                            !s.query.is_empty() && register(s.query_id)
                        }
                        None => false,
                    }
            }
            None => false,
        })
    }
}

pub(super) fn apply(state: &mut SessionState, event: Event) -> Effects {
    if !state.valid() {
        return Err(Outcome::InvalidState);
    }

    match event.action.ok_or(Outcome::InvalidEvent)? {
        Action::OpenTab(location) => open(state, location),
        Action::OpenCollection(collection) => {
            if !collection.valid() {
                return Err(Outcome::InvalidEvent);
            }
            let generation = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            insert_tab(
                state,
                Content::Collection(CollectionSession {
                    collection: Some(collection),
                    generation,
                }),
            )
        }
        Action::ReplaceCollection(change) => {
            if !change.collection.as_ref().is_some_and(Collection::valid) {
                return Err(Outcome::InvalidEvent);
            }
            let tab = state
                .tabs
                .iter_mut()
                .find(|t| t.id == change.tab_id)
                .ok_or(Outcome::TabNotFound)?;
            let Some(Content::Collection(session)) = &mut tab.content else {
                return Err(Outcome::InvalidEvent);
            };
            let generation = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            *session = CollectionSession {
                collection: change.collection,
                generation,
            };
            state.last_id = generation;
            Ok(Vec::new())
        }
        Action::OpenAnalysis(source) => {
            if !valid_targets(&source.folders) {
                return Err(Outcome::InvalidEvent);
            }
            insert_tab(
                state,
                Content::Analysis(AnalysisSession {
                    folders: source.folders,
                    request_id: 0,
                }),
            )
        }
        Action::ReplaceAnalysis(change) => {
            if !valid_targets(&change.folders) {
                return Err(Outcome::InvalidEvent);
            }
            let tab = state
                .tabs
                .iter_mut()
                .find(|t| t.id == change.tab_id)
                .ok_or(Outcome::TabNotFound)?;
            let Some(Content::Analysis(session)) = &mut tab.content else {
                return Err(Outcome::InvalidEvent);
            };
            *session = AnalysisSession {
                request_id: 0,
                folders: change.folders,
            };
            Ok(Vec::new())
        }
        Action::StartAnalysis(id) => {
            let next = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            let tab = state
                .tabs
                .iter_mut()
                .find(|t| t.id == id)
                .ok_or(Outcome::TabNotFound)?;
            let Some(Content::Analysis(a)) = &mut tab.content else {
                return Err(Outcome::InvalidEvent);
            };
            if a.request_id != 0 {
                return Err(Outcome::InvalidEvent);
            }
            a.request_id = next;
            state.last_id = next;
            Ok(Vec::new())
        }
        Action::EndAnalysis(end) => {
            let tab = state
                .tabs
                .iter_mut()
                .find(|t| t.id == end.tab_id)
                .ok_or(Outcome::Stale)?;
            let Some(Content::Analysis(a)) = &mut tab.content else {
                return Err(Outcome::Stale);
            };
            if end.request_id == 0 || a.request_id != end.request_id {
                return Err(Outcome::Stale);
            }
            a.request_id = 0;
            Ok(Vec::new())
        }
        action @ (Action::OpenSearch(_) | Action::OpenRecent(_)) => {
            let recent = matches!(action, Action::OpenRecent(_));
            let origin = state.active_tab().ok_or(Outcome::TabNotFound)?;
            if recent && let Some(tab) = state.tabs.iter().find(|t| t.recent().is_some()) {
                return activate(state, tab.id);
            }
            let location = origin.new_tab_location().cloned();
            let content = if recent {
                Content::Recent(RecentSession {
                    origin: location,
                    ..Default::default()
                })
            } else {
                Content::Search(SearchSession::idle(location, String::new()))
            };
            insert_tab(state, content)
        }
        Action::StartSearch(change) => {
            let id = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            let tab = state
                .tabs
                .iter_mut()
                .find(|t| t.id == change.tab_id)
                .ok_or(Outcome::TabNotFound)?;
            let Some(Content::Search(search)) = &mut tab.content else {
                return Err(Outcome::InvalidEvent);
            };
            crate::v1::search_request::Order::try_from(change.order)
                .map_err(|_| Outcome::InvalidEvent)?;
            search.query = change.query;
            search.order = change.order;
            search.descending = change.descending;
            search.query_id = id;
            search.load = Some(if search.query.is_empty() {
                SearchLoad::Idle(Empty {})
            } else {
                SearchLoad::Pending(Empty {})
            });
            state.last_id = id;
            Ok(Vec::new())
        }
        Action::SearchStatus(status) => {
            let tab = state
                .tabs
                .iter_mut()
                .find(|t| t.id == status.tab_id)
                .ok_or(Outcome::Stale)?;
            let Some(Content::Search(search)) = &mut tab.content else {
                return Err(Outcome::Stale);
            };
            if search.query_id != status.query_id
                || !matches!(
                    search.load,
                    Some(SearchLoad::Pending(_) | SearchLoad::Ready(_))
                )
            {
                return Err(Outcome::Stale);
            }
            search.load = Some(match status.error {
                Some(code)
                    if SearchError::try_from(code).is_ok_and(|e| e != SearchError::Unspecified) =>
                {
                    SearchLoad::Failed(code)
                }
                Some(_) => return Err(Outcome::InvalidEvent),
                None if matches!(search.load, Some(SearchLoad::Pending(_))) => {
                    SearchLoad::Ready(Empty {})
                }
                None => return Err(Outcome::Stale),
            });
            Ok(Vec::new())
        }
        Action::FilterRecent(filter) => {
            let id = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            let tab = state
                .tabs
                .iter_mut()
                .find(|t| t.id == filter.tab_id)
                .ok_or(Outcome::TabNotFound)?;
            let Some(Content::Recent(recent)) = &mut tab.content else {
                return Err(Outcome::InvalidEvent);
            };
            recent.filter = filter.filter;
            recent.query_id = id;
            state.last_id = id;
            Ok(Vec::new())
        }
        Action::CloseTab(id) => close(state, id),
        Action::MoveTab(movement) => {
            let placement = state.tab_placement(movement).ok_or(Outcome::TabNotFound)?;
            match (placement.source_index, placement.preview().outcome) {
                (Some(_), Some(placement_preview::Outcome::UnchangedAt(_))) => {}
                (Some(from), Some(placement_preview::Outcome::MoveTo(to))) => {
                    let tab = state.tabs.remove(from as usize);
                    state.tabs.insert(to as usize, tab);
                }
                _ => return Err(Outcome::InvalidEvent),
            }
            Ok(Vec::new())
        }
        Action::ActivateTab(id) => activate(state, id),
        Action::RefreshTab(id) => {
            let tab = state
                .tabs
                .iter_mut()
                .find(|tab| tab.id == id)
                .ok_or(Outcome::TabNotFound)?;
            if tab.navigation().is_none() {
                return Err(Outcome::NoPath);
            }
            let request = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            state.last_id = request;
            Ok(directory::start(tab, request))
        }
        Action::CopyPath(_) => {
            let tab = state.active_tab().ok_or(Outcome::TabNotFound)?;
            let path = tab
                .location()
                .and_then(Location::path_value)
                .ok_or(Outcome::NoPath)?;
            Ok(vec![Command::CopyPath(path.into_owned()).into()])
        }
        Action::Directory(event) => {
            directory::receive(&mut state.tabs, event)?;
            Ok(Vec::new())
        }
        Action::PatchDirectory(patch) => {
            directory::patch(&mut state.tabs, patch)?;
            Ok(Vec::new())
        }
        action => navigate(state, action),
    }
}

fn activate(state: &mut SessionState, id: u64) -> Effects {
    let tab = state
        .tabs
        .iter()
        .position(|tab| tab.id == id)
        .ok_or(Outcome::TabNotFound)?;
    if id != state.active_tab_id && state.tabs[tab].recent().is_some() {
        let origin = state.active_tab().ok_or(Outcome::TabNotFound)?;
        let location = origin.new_tab_location().cloned();
        state.tabs[tab].return_to = Some(origin.id);
        if let Some(Content::Recent(recent)) = &mut state.tabs[tab].content {
            recent.origin = location;
        }
    }
    state.active_tab_id = id;
    Ok(Vec::new())
}

fn open(state: &mut SessionState, location: Location) -> Effects {
    if !location.valid() {
        return Err(Outcome::InvalidEvent);
    }
    insert_tab(
        state,
        Content::Navigation(NavigationSession::dormant(location)),
    )
}

// Reserve all IDs before publishing the tab. Navigation alone starts a
// directory request and has no return link. Other tabs keep their caller.
fn insert_tab(state: &mut SessionState, content: Content) -> Effects {
    let id = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
    let mut tab = Tab {
        id,
        content: Some(content),
        ..Tab::default()
    };
    let (last_id, effects) = if tab.navigation().is_some() {
        let request = id.checked_add(1).ok_or(Outcome::IdExhausted)?;
        (request, directory::start(&mut tab, request))
    } else {
        tab.return_to = state.active_tab().map(|origin| origin.id);
        (id, Vec::new())
    };
    state.tabs.push(tab);
    state.active_tab_id = id;
    state.last_id = last_id;
    Ok(effects)
}

fn close(state: &mut SessionState, id: u64) -> Effects {
    let index = state
        .tabs
        .iter()
        .position(|tab| tab.id == id)
        .ok_or(Outcome::TabNotFound)?;
    if state.tabs.len() == 1 {
        return Err(Outcome::LastTab);
    }

    let removed = state.tabs.remove(index);
    for tab in &mut state.tabs {
        if tab.return_to == Some(id) {
            tab.return_to = None;
        }
    }
    if id == state.active_tab_id {
        state.active_tab_id = removed
            .return_to
            .unwrap_or_else(|| state.tabs[index.min(state.tabs.len() - 1)].id);
    }
    Ok(directory::cancel(&removed).into_iter().collect())
}

fn navigate(state: &mut SessionState, action: Action) -> Effects {
    let tab = state
        .tabs
        .iter_mut()
        .find(|tab| tab.id == state.active_tab_id)
        .ok_or(Outcome::TabNotFound)?;
    let Some(nav) = tab.navigation_mut() else {
        return match action {
            Action::Navigate(location) => open(state, location),
            Action::Refresh(_) => Ok(Vec::new()),
            _ => Err(Outcome::NoHistory),
        };
    };
    let request = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
    match action {
        Action::Navigate(location) => {
            if !location.valid() {
                return Err(Outcome::InvalidEvent);
            }
            if nav.location() != Some(&location) {
                let next = nav.cursor.checked_add(1).ok_or(Outcome::IdExhausted)?;
                nav.history.truncate(next as usize);
                nav.history.push(location);
                nav.cursor = next;
                nav.snapshot = None;
            }
        }
        Action::Back(_) | Action::Forward(_) => {
            let next = if matches!(action, Action::Back(_)) {
                nav.cursor.checked_sub(1)
            } else {
                nav.cursor.checked_add(1)
            }
            .ok_or(Outcome::NoHistory)?;
            let target = nav.history.get(next as usize).ok_or(Outcome::NoHistory)?;
            if !target.valid() {
                return Err(Outcome::InvalidState);
            }
            nav.cursor = next;
            nav.snapshot = None;
        }
        Action::Refresh(_) => {}
        _ => return Err(Outcome::InvalidEvent),
    }
    state.last_id = request;
    Ok(directory::start(tab, request))
}
