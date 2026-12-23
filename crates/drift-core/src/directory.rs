use crate::v1::{
    DirectoryChange, DirectoryChangeBatch, DirectoryDelta, DirectoryEntry, DirectoryError,
    DirectoryEvent, Effect, Empty, ListDirectory, Outcome, Pending, Tab, directory_change::Change,
    directory_change_batch::Update as WatchUpdate, directory_event::Update, effect::Command,
    navigation_session::Load,
};

impl DirectoryError {
    pub fn known(code: i32) -> Option<Self> {
        Self::try_from(code)
            .ok()
            .filter(|e| *e != Self::Unspecified)
    }
}

impl DirectoryChangeBatch {
    pub fn observed(subscription_id: u64, changes: Option<Vec<DirectoryChange>>) -> Self {
        let update = match changes {
            Some(changes) => WatchUpdate::Delta(DirectoryDelta { changes }),
            None => WatchUpdate::Invalidated(Empty {}),
        };
        Self {
            subscription_id,
            update: Some(update),
        }
    }

    /// None invalidates the entire snapshot. Some(&[]) confirms no changes.
    pub fn changes(&self) -> Option<&[DirectoryChange]> {
        if self.subscription_id == 0 {
            return None;
        }
        let WatchUpdate::Delta(delta) = self.update.as_ref()? else {
            return None;
        };
        for entry in &delta.changes {
            let name = match entry.change.as_ref()? {
                Change::Removed(name) => name,
                Change::Inserted(row) | Change::Modified(row) => row.name.as_ref()?,
            };
            if !name.valid() {
                return None;
            }
        }
        Some(&delta.changes)
    }
}

impl DirectoryEntry {
    /// Ordinary browsing only. A direct path or an explicit index search still works.
    pub fn visible_in_folder(&self) -> bool {
        !(self.hidden && self.system_managed)
    }
}

pub(super) fn cancel(tab: &Tab) -> Option<Effect> {
    match tab.directory_load() {
        Some(Load::Pending(pending)) => Some(Command::CancelDirectory(pending.request_id).into()),
        _ => None,
    }
}

pub(super) fn start(tab: &mut Tab, request_id: u64) -> Vec<Effect> {
    let mut effects = Vec::with_capacity(2);
    effects.extend(cancel(tab));
    tab.navigation_mut().expect("directory request").load = Some(Load::Pending(Pending {
        request_id,
        last_sequence: 0,
    }));
    effects.push(
        Command::ListDirectory(ListDirectory {
            request_id,
            location: tab.location().cloned(),
        })
        .into(),
    );
    effects
}

pub(super) fn patch(tabs: &mut [Tab], patch: crate::v1::DirectoryPatch) -> Result<(), Outcome> {
    let next = patch.snapshot.ok_or(Outcome::InvalidEvent)?;
    let index = tabs
        .iter()
        .position(|t| t.id == patch.tab_id)
        .ok_or(Outcome::Stale)?;
    let tab = &tabs[index];
    if !matches!(tab.directory_load(), Some(Load::Ready(_)))
        || tab
            .snapshot()
            .is_none_or(|s| s.id != patch.base_snapshot_id)
    {
        return Err(Outcome::Stale);
    }
    if next.id == 0
        || tabs
            .iter()
            .any(|t| t.snapshot().is_some_and(|s| s.id == next.id))
    {
        return Err(Outcome::InvalidEvent);
    }
    tabs[index].navigation_mut().ok_or(Outcome::Stale)?.snapshot = Some(next);
    Ok(())
}

pub(super) fn receive(tabs: &mut [Tab], event: DirectoryEvent) -> Result<(), Outcome> {
    let update = event.update.ok_or(Outcome::InvalidEvent)?;
    if event.request_id == 0 || event.sequence == 0 {
        return Err(Outcome::InvalidEvent);
    }

    // A background tab may still own the request. Never route by path or focus.
    let index = tabs
        .iter()
        .position(|tab| {
            matches!(tab.directory_load(), Some(Load::Pending(p))
            if p.request_id == event.request_id && event.sequence > p.last_sequence)
        })
        .ok_or(Outcome::Stale)?;

    if let Update::Progress(next) | Update::Completed(next) = update {
        if next.id == 0
            || tabs
                .iter()
                .any(|tab| tab.snapshot().is_some_and(|s| s.id == next.id))
        {
            return Err(Outcome::InvalidEvent);
        }
        // Sequence zero may still display a snapshot from before the refresh.
        let tab = &tabs[index];
        if matches!(tab.directory_load(), Some(Load::Pending(p)) if p.last_sequence > 0)
            && tab
                .snapshot()
                .is_some_and(|prior| next.entry_count < prior.entry_count)
        {
            return Err(Outcome::InvalidEvent);
        }
    }

    let tab = tabs[index].navigation_mut().ok_or(Outcome::Stale)?;
    match update {
        Update::Progress(snapshot) | Update::Completed(snapshot) => {
            tab.snapshot = Some(snapshot);
            tab.load = Some(if matches!(update, Update::Completed(_)) {
                Load::Ready(Empty {})
            } else {
                Load::Pending(Pending {
                    request_id: event.request_id,
                    last_sequence: event.sequence,
                })
            });
        }
        Update::Failed(reason) => {
            if DirectoryError::known(reason).is_none() {
                return Err(Outcome::InvalidEvent);
            }
            tab.load = Some(Load::Failed(reason));
            tab.snapshot = None;
        }
        Update::Cancelled(_) => {
            tab.load = Some(Load::Cancelled(Empty {}));
            tab.snapshot = None;
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn only_a_current_completed_snapshot_can_shrink_in_place() {
    use crate::v1::{DirectoryPatch, SnapshotRef};
    let mut tabs = [Tab {
        id: 1,
        content: Some(crate::v1::tab::Content::Navigation(
            crate::v1::NavigationSession {
                load: Some(Load::Ready(Empty {})),
                snapshot: Some(SnapshotRef {
                    id: 7,
                    entry_count: 2,
                }),
                ..Default::default()
            },
        )),
        ..Default::default()
    }];
    let mut change = DirectoryPatch {
        tab_id: 1,
        base_snapshot_id: 7,
        snapshot: Some(SnapshotRef {
            id: 8,
            entry_count: 1,
        }),
    };
    assert_eq!(patch(&mut tabs, change), Ok(()));
    assert_eq!(tabs[0].snapshot(), change.snapshot);
    assert_eq!(patch(&mut tabs, change), Err(Outcome::Stale));
    start(&mut tabs[0], 3);
    change.base_snapshot_id = 8;
    change.snapshot.as_mut().unwrap().id = 9;
    assert_eq!(patch(&mut tabs, change), Err(Outcome::Stale));
    assert_eq!(tabs[0].snapshot().unwrap().id, 8);
}

#[cfg(test)]
#[test]
fn an_incomplete_watch_delta_never_becomes_a_partial_edit_or_an_empty_success() {
    use crate::v1::path_value::Representation;
    use prost::Message;
    let removed = DirectoryChange {
        change: Some(Change::Removed(Representation::Text("old".into()).into())),
    };
    let update = DirectoryChangeBatch::observed(1, Some(vec![removed.clone()]));
    assert_eq!(update.changes().unwrap(), std::slice::from_ref(&removed));
    let empty = DirectoryChangeBatch::observed(1, Some(vec![]));
    let decoded = DirectoryChangeBatch::decode(empty.encode_to_vec().as_slice()).unwrap();
    assert_eq!(decoded.changes(), Some([].as_slice()));
    for lost in [
        DirectoryChangeBatch::observed(1, None),
        DirectoryChangeBatch::observed(1, Some(vec![removed, DirectoryChange::default()])),
        DirectoryChangeBatch::decode(&b"\x08\x01\x10\x01"[..]).unwrap(),
    ] {
        assert!(lost.changes().is_none());
    }
}
