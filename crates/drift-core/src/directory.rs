use crate::v1::{
    DirectoryError, DirectoryEvent, Effect, Empty, ListDirectory, Outcome, Pending, Tab,
    directory_event::Update, effect::Command, tab::Load,
};

pub(super) fn cancel(tab: &Tab) -> Option<Effect> {
    match tab.load {
        Some(Load::Pending(pending)) => Some(Command::CancelDirectory(pending.request_id).into()),
        _ => None,
    }
}

pub(super) fn start(tab: &mut Tab, request_id: u64) -> Vec<Effect> {
    let mut effects = Vec::with_capacity(2);
    effects.extend(cancel(tab));
    tab.load = Some(Load::Pending(Pending {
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
    if !matches!(tab.load, Some(Load::Ready(_)))
        || tab.snapshot.is_none_or(|s| s.id != patch.base_snapshot_id)
    {
        return Err(Outcome::Stale);
    }
    if next.id == 0
        || tabs
            .iter()
            .any(|t| t.snapshot.is_some_and(|s| s.id == next.id))
    {
        return Err(Outcome::InvalidEvent);
    }
    tabs[index].snapshot = Some(next);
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
            matches!(tab.load, Some(Load::Pending(p))
            if p.request_id == event.request_id && event.sequence > p.last_sequence)
        })
        .ok_or(Outcome::Stale)?;

    if let Update::Progress(next) | Update::Completed(next) = update {
        if next.id == 0
            || tabs
                .iter()
                .any(|tab| tab.snapshot.is_some_and(|s| s.id == next.id))
        {
            return Err(Outcome::InvalidEvent);
        }
        // Sequence zero may still display a snapshot from before the refresh.
        let tab = &tabs[index];
        if matches!(tab.load, Some(Load::Pending(p)) if p.last_sequence > 0)
            && tab
                .snapshot
                .is_some_and(|prior| next.entry_count < prior.entry_count)
        {
            return Err(Outcome::InvalidEvent);
        }
    }

    let tab = &mut tabs[index];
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
            if reason == DirectoryError::Unspecified as i32 {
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
        load: Some(Load::Ready(Empty {})),
        snapshot: Some(SnapshotRef {
            id: 7,
            entry_count: 2,
        }),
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
    assert_eq!(tabs[0].snapshot, change.snapshot);
    assert_eq!(patch(&mut tabs, change), Err(Outcome::Stale));
    start(&mut tabs[0], 3);
    change.base_snapshot_id = 8;
    change.snapshot.as_mut().unwrap().id = 9;
    assert_eq!(patch(&mut tabs, change), Err(Outcome::Stale));
    assert_eq!(tabs[0].snapshot.unwrap().id, 8);
}
