//! One history across the window's tabs. A replay consumes the same
//! completion data as a new operation, including fresh Recycle Bin IDs.
use super::*;
use crate::filesystem::Transfer;
use drift_core::v1::{
    DeleteItems, FilePlacement, ItemTarget, ReturnItems, TransferResult, TrashItems,
    delete_items::Mode, drop_items::Effect as DropEffect, transfer_result::Receipt,
};
use std::collections::{HashMap, VecDeque};

const LIMIT: usize = 30;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Undo,
    Redo,
}

impl Direction {
    pub(super) fn done(self) -> Message {
        match self {
            Self::Undo => text::FILE_UNDO_DONE,
            Self::Redo => text::FILE_REDO_DONE,
        }
    }
}

// Only the facts needed to bind a receipt survive dispatch. In particular,
// a move without the old path must never become a copy whose inverse deletes.
pub(super) enum Change {
    Copy,
    Move,
    Paste, // The clipboard owner determines the effect at execution time.
    Create,
    Delete(Mode, usize),
    Restore(TrashItems),
    Irreversible,
}

impl From<&Transfer> for Change {
    fn from(request: &Transfer) -> Self {
        match request {
            Transfer::Delete(batch) => Self::Delete(batch.mode(), batch.items.len()),
            Transfer::Restore(ids) => Self::Restore(ids.clone()),
            Transfer::Purge(_) => Self::Irreversible,
            Transfer::CreateFolder(_) => Self::Create,
            Transfer::Rename(_) | Transfer::ReturnItems(_) => Self::Move,
            Transfer::PasteInto(_) => Self::Paste,
            Transfer::InternalDrop(drop) => match drop.effect() {
                DropEffect::Move => Self::Move,
                DropEffect::Copy => Self::Copy,
                DropEffect::Unspecified => Self::Irreversible,
            },
            Transfer::Drop(_) => Self::Copy,
        }
    }
}

impl Change {
    fn accepts(&self, receipt: &Receipt, partial: bool) -> bool {
        match (self, receipt) {
            (Self::Delete(mode, count), Receipt::Recycled(group)) => {
                group.valid()
                    && match mode {
                        Mode::Recycle if !partial => group.ids.len() == *count,
                        Mode::Recycle => group.ids.len() < *count,
                        Mode::ConfirmIfPermanent => group.ids.len() <= *count,
                        _ => false,
                    }
            }
            (Self::Create, Receipt::Creation(created)) => !partial && created.valid(),
            (Self::Restore(request), Receipt::Restored(group)) => {
                group.matches_request(request, partial)
            }
            (change, Receipt::Placements(group)) if !partial && group.valid() => {
                let moved = group.items[0].previous.is_some();
                match change {
                    Self::Paste => true,
                    Self::Copy => !moved,
                    Self::Move => moved,
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

enum Step {
    Restore(Vec<Vec<u8>>),
    // A restored entry retains the ID it consumed for the next replay.
    Recycle(Vec<(ItemTarget, Option<Vec<u8>>)>),
    Return(Vec<FilePlacement>),
    Blocked,
}

impl Step {
    fn request(&self) -> Option<Transfer> {
        Some(match self {
            Self::Restore(ids) => Transfer::Restore(TrashItems { ids: ids.clone() }),
            Self::Recycle(items) => Transfer::Delete(DeleteItems {
                mode: Mode::Recycle.into(),
                items: items.iter().map(|(item, _)| item.clone()).collect(),
            }),
            Self::Return(items) => Transfer::ReturnItems(ReturnItems {
                items: items.clone(),
            }),
            Self::Blocked => return None,
        })
    }

    fn inverse(receipt: Option<Receipt>) -> Self {
        let targets = match receipt {
            Some(Receipt::Recycled(group)) => {
                return Self::Restore(group.ids);
            }
            Some(Receipt::Creation(created)) => created.folder.map(|target| vec![(target, None)]),
            Some(Receipt::Restored(group)) => group
                .items
                .into_iter()
                .map(|item| Some((item.current?, Some(item.id))))
                .collect::<Option<Vec<_>>>(),
            Some(Receipt::Placements(group)) => {
                if group.items.first().is_some_and(|p| p.previous.is_some()) {
                    return Self::Return(group.items);
                }
                group
                    .items
                    .into_iter()
                    .map(|p| Some((p.current?, None)))
                    .collect()
            }
            _ => None,
        };
        match targets {
            Some(items) if items.iter().all(|(t, _)| t.has_evidence()) => Self::Recycle(items),
            _ => Self::Blocked,
        }
    }
}

#[derive(Default)]
pub(super) struct FileHistory {
    undo: VecDeque<Step>,
    redo: VecDeque<Step>,
}

impl FileHistory {
    fn stack(&mut self, dir: Direction) -> &mut VecDeque<Step> {
        match dir {
            Direction::Undo => &mut self.undo,
            Direction::Redo => &mut self.redo,
        }
    }

    pub(super) fn finish(
        &mut self,
        replay: Option<Direction>,
        reply: &mut TransferResult,
        change: Change,
    ) {
        let result = reply.result.unwrap_or_default();
        let partial = result.failure() == Some(ActionError::Partial);
        if result != ActionResult::completed()
            && !partial
            && result.failure() != Some(ActionError::Interrupted)
        {
            return;
        }
        // An interrupted reply cannot authorize an inverse, even if it carries data.
        let receipt = reply.receipt.take().filter(|receipt| {
            (result == ActionResult::completed() || partial) && change.accepts(receipt, partial)
        });
        if let Some(dir) = replay {
            self.complete_replay(dir, partial, receipt.as_ref());
        } else {
            self.redo.clear();
        }
        let inverse = Step::inverse(receipt);
        let stack = if replay == Some(Direction::Undo) {
            &mut self.redo
        } else {
            &mut self.undo
        };
        if matches!(inverse, Step::Blocked) {
            stack.clear();
        }
        if stack.len() == LIMIT {
            stack.pop_front();
        }
        stack.push_back(inverse);
    }

    fn complete_replay(&mut self, dir: Direction, partial: bool, receipt: Option<&Receipt>) {
        let stack = self.stack(dir);
        match (stack.pop_back(), receipt) {
            (Some(Step::Restore(mut remaining)), Some(Receipt::Restored(group))) if partial => {
                let done: HashSet<_> = group.items.iter().map(|i| &i.id).collect();
                remaining.retain(|id| !done.contains(id));
                if !remaining.is_empty() {
                    stack.push_back(Step::Restore(remaining));
                }
            }
            (Some(Step::Recycle(mut items)), Some(Receipt::Recycled(group)))
                if group.ids.len() <= items.len() =>
            {
                // Strict recycling reports a completed prefix in request order.
                let renewed: HashMap<_, _> = items
                    .drain(..group.ids.len())
                    .zip(&group.ids)
                    .filter_map(|((_, old), new)| Some((old?, new)))
                    .collect();
                if partial && !items.is_empty() {
                    stack.push_back(Step::Recycle(items));
                }
                if !renewed.is_empty() {
                    for step in self.undo.iter_mut().chain(&mut self.redo) {
                        if let Step::Restore(pending) = step {
                            for id in pending {
                                if let Some(new_id) = renewed.get(id) {
                                    id.clone_from(new_id);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl Explorer {
    pub(super) fn replay(&mut self, direction: Direction, window: &Window, cx: &mut Context<Self>) {
        if self.file_work_pending() {
            return self.notify(Notice::Message(text::FILE_OPERATION_BUSY), cx);
        }
        let Some(step) = self.file_history.stack(direction).back() else {
            return self.notify(
                Notice::Message(match direction {
                    Direction::Undo => text::FILE_EMPTY_UNDO,
                    Direction::Redo => text::FILE_EMPTY_REDO,
                }),
                cx,
            );
        };
        let Some(request) = step.request() else {
            return self.notify(Notice::Message(text::FILE_HISTORY_BLOCKED), cx);
        };
        self.start_transfer(self.listing_origin(), request, Some(direction), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_core::v1::{EntryIdentity, ItemKind, RestoredItems, restored_items};

    fn restored(id: u8, target: Option<ItemTarget>) -> TransferResult {
        TransferResult {
            receipt: Some(Receipt::Restored(RestoredItems {
                items: vec![restored_items::Item {
                    id: vec![id],
                    current: target,
                }],
            })),
            ..Default::default()
        }
    }

    fn record(
        history: &mut FileHistory,
        dir: Option<Direction>,
        change: Change,
        mut result: TransferResult,
    ) {
        result.result = Some(ActionResult::completed());
        history.finish(dir, &mut result, change);
    }

    fn created(id: u8) -> ItemTarget {
        ItemTarget {
            kind: ItemKind::Folder.into(),
            path: Some(crate::platform::encode(format!("folder-{id}").as_ref())),
            expected_identity: Some(Box::new(EntryIdentity {
                folder_key: vec![42],
                entry_key: vec![id],
            })),
        }
    }

    #[test]
    fn creation_and_copy_redo_restore_the_actual_recycled_items_in_reverse_order() {
        let mut h = FileHistory::default();
        record(
            &mut h,
            None,
            Change::Create,
            TransferResult::created(created(1), None),
        );
        record(
            &mut h,
            None,
            Change::Copy,
            TransferResult {
                receipt: Receipt::placements(vec![FilePlacement {
                    current: Some(created(2)),
                    previous: None,
                }]),
                ..Default::default()
            },
        );
        for id in [2, 1] {
            let Some(Transfer::Delete(undo)) = h.undo.back().and_then(Step::request) else {
                panic!()
            };
            assert_eq!(undo.items, [created(id)]);
            assert_eq!(undo.mode(), Mode::Recycle);
            record(
                &mut h,
                Some(Direction::Undo),
                Change::Delete(Mode::Recycle, 1),
                TransferResult {
                    receipt: Receipt::recycled(vec![vec![id + 10]]),
                    ..Default::default()
                },
            );
        }
        for id in [1, 2] {
            let Some(Transfer::Restore(redo)) = h.redo.back().and_then(Step::request) else {
                panic!()
            };
            assert_eq!(redo.ids, [vec![id + 10]]);
            record(
                &mut h,
                Some(Direction::Redo),
                Change::Restore(redo.clone()),
                restored(redo.ids[0][0], Some(created(id + 20))),
            );
        }
        let Some(Transfer::Delete(undo)) = h.undo.back().and_then(Step::request) else {
            panic!()
        };
        assert_eq!(undo.items, [created(22)]);
    }

    #[test]
    fn manual_restore_and_delete_can_both_be_replayed_with_new_trash_ids() {
        let mut h = FileHistory::default();
        let deleted = |id| TransferResult {
            receipt: Receipt::recycled(vec![vec![id]]),
            ..Default::default()
        };
        let restored = |id| restored(id, Some(created(1)));
        record(&mut h, None, Change::Delete(Mode::Recycle, 1), deleted(1));
        record(
            &mut h,
            None,
            Change::Restore(TrashItems { ids: vec![vec![1]] }),
            restored(1),
        );
        for (dir, id) in [(Direction::Undo, 2), (Direction::Redo, 3)] {
            assert!(matches!(h.stack(dir).back(), Some(Step::Recycle(_))));
            record(
                &mut h,
                Some(dir),
                Change::Delete(Mode::Recycle, 1),
                deleted(id),
            );
            let Some(Transfer::Restore(request)) = h.stack(dir).back().and_then(Step::request)
            else {
                panic!()
            };
            assert_eq!(request.ids, [vec![id]]);
            record(&mut h, Some(dir), Change::Restore(request), restored(id));
            assert!(h.stack(dir).is_empty());
        }
    }

    #[test]
    fn only_matched_receipts_with_complete_evidence_can_be_replayed() {
        let mut missing = restored(10, None);
        let Some(Receipt::Restored(batch)) = &mut missing.receipt else {
            panic!()
        };
        batch.items.push(restored_items::Item {
            id: vec![11],
            current: Some(created(2)),
        });
        let mut h = FileHistory::default();
        record(
            &mut h,
            None,
            Change::Restore(TrashItems {
                ids: vec![vec![10], vec![11]],
            }),
            missing,
        );
        assert!(matches!(h.undo.back(), Some(Step::Blocked)));
        for (change, ids) in [
            (Change::Irreversible, vec![vec![1]]),
            (Change::Delete(Mode::Recycle, 2), vec![vec![1], vec![1]]),
            (Change::Delete(Mode::Permanent, 1), vec![vec![1]]),
        ] {
            record(
                &mut h,
                None,
                change,
                TransferResult {
                    receipt: Receipt::recycled(ids),
                    ..Default::default()
                },
            );
            assert!(matches!(h.undo.back(), Some(Step::Blocked)));
        }
        let mut interrupted = TransferResult::created(created(1), None);
        interrupted.result = None;
        h.finish(None, &mut interrupted, Change::Create);
        assert!(matches!(h.undo.back(), Some(Step::Blocked)));
    }

    #[test]
    fn a_move_without_its_original_path_cannot_turn_undo_into_delete() {
        let mut history = FileHistory::default();
        let source = Transfer::Rename(Default::default());
        let receipt = |previous| TransferResult {
            receipt: Receipt::placements(vec![FilePlacement {
                current: Some(created(2)),
                previous,
            }]),
            ..Default::default()
        };
        record(&mut history, None, Change::from(&source), receipt(None));
        assert!(matches!(history.undo.back(), Some(Step::Blocked)));
        record(
            &mut history,
            None,
            Change::from(&source),
            receipt(created(1).path),
        );
        assert!(matches!(
            history.undo.back().and_then(Step::request),
            Some(Transfer::ReturnItems(_))
        ));
    }

    #[test]
    fn a_receipt_must_match_the_requested_restore_or_folder_creation_before_undo() {
        let request = Transfer::Restore(TrashItems {
            ids: vec![vec![3], vec![4]],
        });
        let mut file = created(1);
        file.kind = ItemKind::File.into();
        for (change, receipt) in [
            (Change::from(&request), restored(5, Some(created(1)))),
            (Change::from(&request), restored(4, Some(created(1)))),
            (Change::Create, TransferResult::created(file, None)),
        ] {
            let mut history = FileHistory::default();
            record(&mut history, None, change, receipt);
            assert!(matches!(history.undo.back(), Some(Step::Blocked)));
        }
        // A partial restore can legitimately skip a conflicting first entry.
        let mut partial = restored(4, Some(created(1)));
        partial.result = Some(ActionResult::failed(ActionError::Partial));
        let mut history = FileHistory::default();
        history.finish(None, &mut partial, Change::from(&request));
        let Some(Transfer::Delete(delete)) = history.undo.back().and_then(Step::request) else {
            panic!("expected only the verified restore");
        };
        assert_eq!(delete.items, [created(1)]);
    }

    #[test]
    fn cancellation_keeps_the_tip_but_permanent_deletion_or_merge_blocks_older_work() {
        for change in [
            Change::Delete(Mode::Permanent, 1),
            Change::Irreversible,
            Change::Paste,
        ] {
            let mut h = FileHistory::default();
            record(
                &mut h,
                None,
                Change::Create,
                TransferResult::created(created(1), None),
            );
            h.finish(
                Some(Direction::Undo),
                &mut TransferResult {
                    result: Some(ActionResult::cancelled()),
                    ..Default::default()
                },
                Change::Delete(Mode::Recycle, 1),
            );
            assert!(matches!(h.undo.back(), Some(Step::Recycle(_))));
            assert!(h.redo.is_empty());
            record(&mut h, None, change, TransferResult::default());
            assert!(matches!(h.undo.back(), Some(Step::Blocked)));
        }
    }
}
