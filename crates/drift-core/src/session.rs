use std::collections::BTreeSet;

use crate::directory;
use crate::v1::{
    Effect, Empty, Event, Location, MoveTab, Outcome, Placement, SavedTabs, SessionState, Tab,
    effect::Command, event::Action, placement_preview, tab::Load,
};

type Effects = Result<Vec<Effect>, Outcome>;

impl From<Command> for Effect {
    fn from(command: Command) -> Self {
        Self {
            command: Some(command),
        }
    }
}

impl Tab {
    pub fn is_virtual(&self) -> bool {
        matches!(self.load, Some(Load::Search(_) | Load::Recent(_)))
    }

    pub fn location(&self) -> Option<&Location> {
        self.history.get(self.cursor as usize)
    }
}

impl SavedTabs {
    /// Rebuild links in creation order before applying the visual permutation.
    pub fn resume(&self) -> Option<SessionState> {
        let mut tabs = vec![Tab::default(); self.tabs.len()];
        let mut recent = false;
        // Reserve 1 for a search whose original tab has already been closed.
        for (index, entry) in self.tabs.iter().enumerate() {
            let slot = tabs.get_mut(entry.position as usize)?;
            let location = entry.location.as_ref()?;
            if slot.id != 0 || !location.valid() {
                return None;
            }
            let load = if entry.recent {
                if recent
                    || entry.search_query.is_some()
                    || entry
                        .return_index
                        .is_some_and(|i| i as usize >= self.tabs.len() || i as usize == index)
                {
                    return None;
                }
                recent = true;
                Load::Recent(entry.return_index.map_or(1, |i| u64::from(i) + 2))
            } else {
                match (&entry.search_query, entry.return_index) {
                    (None, None) => Load::Dormant(Empty {}),
                    (Some(_), None) => Load::Search(1),
                    (Some(_), Some(i)) if (i as usize) < index => Load::Search(u64::from(i) + 2),
                    _ => return None,
                }
            };
            slot.id = index as u64 + 2;
            slot.history.push(location.clone());
            slot.load = Some(load);
        }
        Some(SessionState {
            last_id: self.tabs.len() as u64 + 1,
            active_tab_id: tabs.get(self.active_position as usize)?.id,
            tabs,
        })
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
        self.tabs.iter().find(|tab| tab.id == self.active_tab_id)
    }

    // Check routing invariants before accepting an event from a replay.
    fn valid(&self) -> bool {
        if self.tabs.is_empty() {
            return self.active_tab_id == 0;
        }

        let mut recent = false;
        let mut ids = BTreeSet::new();
        let mut snapshots = BTreeSet::new();
        let mut register = |id| id != 0 && id <= self.last_id && ids.insert(id);
        self.active_tab().is_some()
            && self.tabs.iter().all(|tab| {
                if !register(tab.id)
                    || !tab.location().is_some_and(Location::valid)
                    || tab
                        .snapshot
                        .is_some_and(|s| s.id == 0 || !snapshots.insert(s.id))
                {
                    return false;
                }
                match tab.load {
                    Some(Load::Pending(p)) => {
                        register(p.request_id) && (p.last_sequence == 0 || tab.snapshot.is_some())
                    }
                    Some(Load::Ready(_)) => tab.snapshot.is_some(),
                    Some(Load::Dormant(_)) => tab.snapshot.is_none() && tab.history.len() == 1,
                    Some(Load::Recent(origin)) => {
                        !std::mem::replace(&mut recent, true)
                            && origin > 0
                            && origin <= self.last_id
                            && origin != tab.id
                            && tab.snapshot.is_none()
                            && tab.history.len() == 1
                    }
                    Some(Load::Search(origin)) => {
                        origin > 0
                            && origin < tab.id
                            && tab.snapshot.is_none()
                            && tab.history.len() == 1
                    }
                    Some(Load::Failed(_) | Load::Cancelled(_)) => true,
                    None => false,
                }
            })
    }
}

pub(super) fn apply(state: &mut SessionState, event: Event) -> Effects {
    if !state.valid() {
        return Err(Outcome::InvalidState);
    }

    match event.action.ok_or(Outcome::InvalidEvent)? {
        Action::OpenTab(location) => open(state, location),
        action @ (Action::OpenSearch(_) | Action::OpenRecent(_)) => {
            let recent = matches!(action, Action::OpenRecent(_));
            let origin = state.active_tab().ok_or(Outcome::TabNotFound)?;
            if recent
                && let Some(i) = state
                    .tabs
                    .iter()
                    .position(|tab| matches!(tab.load, Some(Load::Recent(_))))
            {
                return activate(state, state.tabs[i].id);
            }
            let id = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            state.tabs.push(Tab {
                id,
                history: vec![origin.location().unwrap().clone()],
                load: Some(if recent {
                    Load::Recent(origin.id)
                } else {
                    Load::Search(origin.id)
                }),
                ..Default::default()
            });
            state.last_id = id;
            state.active_tab_id = id;
            Ok(Vec::new())
        }
        Action::CloseTab(id) => close(state, id),
        Action::MoveTab(movement) => {
            let placement = state.tab_placement(movement).ok_or(Outcome::TabNotFound)?;
            let preview = placement.preview();
            match preview.effect() {
                placement_preview::Effect::Unchanged => {}
                placement_preview::Effect::Move => {
                    let from = placement.source_index.unwrap() as usize;
                    let to = preview.final_index.unwrap() as usize;
                    let tab = state.tabs.remove(from);
                    state.tabs.insert(to, tab);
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
            if tab.is_virtual() {
                return Err(Outcome::NoPath);
            }
            let request = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;
            state.last_id = request;
            Ok(directory::start(tab, request))
        }
        Action::CopyPath(_) => {
            let tab = state.active_tab().ok_or(Outcome::TabNotFound)?;
            if tab.is_virtual() {
                return Err(Outcome::NoPath);
            }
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
    if id != state.active_tab_id && matches!(state.tabs[tab].load, Some(Load::Recent(_))) {
        // The shared history tab returns to the most recent caller, even
        // when that caller was created later or the tabs were rearranged.
        let origin = state.active_tab().ok_or(Outcome::TabNotFound)?;
        let location = origin.location().unwrap().clone();
        state.tabs[tab].load = Some(Load::Recent(origin.id));
        state.tabs[tab].history[0] = location;
    }
    state.active_tab_id = id;
    Ok(Vec::new())
}

fn open(state: &mut SessionState, location: Location) -> Effects {
    if !location.valid() {
        return Err(Outcome::InvalidEvent);
    }
    let request = state.last_id.checked_add(2).ok_or(Outcome::IdExhausted)?;
    let mut tab = Tab {
        id: request - 1,
        history: vec![location],
        ..Tab::default()
    };

    let effects = directory::start(&mut tab, request);
    state.last_id = request;
    state.active_tab_id = tab.id;
    state.tabs.push(tab);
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
    if id == state.active_tab_id {
        state.active_tab_id = match removed.load {
            Some(Load::Search(origin) | Load::Recent(origin))
                if state.tabs.iter().any(|t| t.id == origin) =>
            {
                origin
            }
            _ => state.tabs[index.min(state.tabs.len() - 1)].id,
        };
    }
    Ok(directory::cancel(&removed).into_iter().collect())
}

fn navigate(state: &mut SessionState, action: Action) -> Effects {
    if state.active_tab().is_some_and(Tab::is_virtual) {
        return match action {
            Action::Navigate(location) => open(state, location),
            Action::Refresh(_) => Ok(Vec::new()),
            _ => Err(Outcome::NoHistory),
        };
    }
    let tab = state
        .tabs
        .iter_mut()
        .find(|tab| tab.id == state.active_tab_id)
        .ok_or(Outcome::TabNotFound)?;
    let request = state.last_id.checked_add(1).ok_or(Outcome::IdExhausted)?;

    match action {
        Action::Navigate(location) => {
            if !location.valid() {
                return Err(Outcome::InvalidEvent);
            }
            if tab.location() != Some(&location) {
                let next = tab.cursor.checked_add(1).ok_or(Outcome::IdExhausted)?;
                tab.history.truncate(next as usize);
                tab.history.push(location);
                tab.cursor = next;
                tab.snapshot = None;
            }
        }
        Action::Back(_) | Action::Forward(_) => {
            let next = if matches!(action, Action::Back(_)) {
                tab.cursor.checked_sub(1)
            } else {
                tab.cursor.checked_add(1)
            }
            .ok_or(Outcome::NoHistory)?;
            let target = tab.history.get(next as usize).ok_or(Outcome::NoHistory)?;
            if !target.valid() {
                return Err(Outcome::InvalidState);
            }
            tab.cursor = next;
            tab.snapshot = None;
        }
        Action::Refresh(_) => {}
        _ => return Err(Outcome::InvalidEvent),
    }
    state.last_id = request;
    Ok(directory::start(tab, request))
}
