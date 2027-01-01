//! Window-scoped file operations. A worker consumes the request. Keep just
//! enough evidence to interpret its receipt without reading the new selection.
mod history;
mod log;
use super::clipboard::Clipboard;
use crate::{
    feedback::{Notice, action_message},
    filesystem::{Transfer, TransferControl, TransferReply},
    localization::{Message, text},
    platform,
};
use drift_core::v1::{
    ActionError, ActionResult, FolderCreation, ItemTarget, RenameItem, TransferResult, TrashItems,
    delete_items::Mode, drop_items::Effect, transfer_result::Receipt,
};
pub(super) use history::Direction;
use history::FileHistory;
pub(super) use log::DeleteBlock;
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct FileOperations {
    pub(super) clipboard: Clipboard,
    pub(super) log: log::FileLog,
    history: FileHistory,
    next_id: u64,
    in_flight: BTreeMap<u64, Running>,
    deleting: bool,
}

struct Running {
    percent: Option<u8>,
    cancel: Option<TransferControl>,
    allows_delete: bool,
}

// A painted button may outlive this job. Keep the control with its owner.
#[derive(Clone, Copy)]
pub(crate) struct TransferStatus {
    pub id: u64,
    pub percent: Option<u8>,
    pub stopping: bool,
}

pub(super) struct Pending {
    id: u64,
    change: Change,
    replay: Option<Direction>,
    destinations: HashSet<Vec<u8>>,
    sources: HashSet<Vec<u8>>,
}

// The same classification binds undo evidence, feedback and refresh policy.
enum Change {
    Copy,
    Internal(Effect),
    Return,
    Rename(RenameItem),
    Paste,
    Create,
    Delete(Mode, usize),
    Restore(TrashItems),
    Purge,
}

impl From<&Transfer> for Change {
    fn from(request: &Transfer) -> Self {
        match request {
            Transfer::Delete(batch) => Self::Delete(batch.mode(), batch.items.len()),
            Transfer::Restore(ids) => Self::Restore(ids.clone()),
            Transfer::Purge(_) => Self::Purge,
            Transfer::CreateFolder(_) => Self::Create,
            Transfer::Rename(edit) => Self::Rename(edit.clone()),
            Transfer::ReturnItems(_) => Self::Return,
            Transfer::PasteInto(_) => Self::Paste,
            Transfer::InternalDrop(drop) => Self::Internal(drop.effect()),
            Transfer::Drop(_) | Transfer::ImportDrop(_) => Self::Copy,
        }
    }
}

pub(super) struct Completion {
    pub notice: Notice,
    pub deletion: Option<bool>,
    pub renamed: Option<RenameItem>,
    pub trash_changed: bool,
    pub refresh: Option<Refresh>,
}

pub(super) struct Refresh {
    pub folders: HashSet<Vec<u8>>,
    pub uncertain: bool,
    pub search: bool,
    pub created: Option<FolderCreation>,
}

impl FileOperations {
    pub(super) fn transferring(&self) -> bool {
        !self.in_flight.is_empty()
    }

    // A queued operation has no estimate yet. Never average unrelated work
    // units or erase a running transfer's progress when another one starts.
    pub(super) fn status(&self) -> Option<TransferStatus> {
        let (&id, job) = self
            .in_flight
            .iter()
            .find(|(_, job)| job.percent.is_some())
            .or_else(|| self.in_flight.iter().find(|(_, job)| job.cancel.is_some()))?;
        Some(TransferStatus {
            id,
            percent: job.percent,
            stopping: job.cancel.as_ref()?.requested(),
        })
    }

    pub(super) fn request_cancel(&self, id: u64) -> bool {
        let Some(control) = self.in_flight.get(&id).and_then(|job| job.cancel.as_ref()) else {
            return false;
        };
        if control.requested() {
            return false;
        }
        control.request();
        true
    }

    pub(super) fn allows_delete(&self) -> bool {
        self.in_flight.values().all(|job| job.allows_delete)
    }

    pub(super) fn update_progress(
        &mut self,
        pending: &Pending,
        snapshot: drift_core::v1::TransferProgress,
    ) -> bool {
        let Some(value) = self.in_flight.get_mut(&pending.id) else {
            return false;
        };
        let percent = (snapshot.total != 0 && snapshot.completed <= snapshot.total)
            .then(|| (u64::from(snapshot.completed) * 100 / u64::from(snapshot.total)) as u8);
        std::mem::replace(&mut value.percent, percent) != percent
    }

    pub(super) fn pending(&self) -> bool {
        self.transferring() || self.clipboard.pending()
    }

    pub(super) fn deleting(&self) -> bool {
        self.deleting
    }

    pub(super) fn replay(&mut self, direction: Direction) -> Result<Transfer, Message> {
        if self.pending() {
            return Err(text::FILE_OPERATION_BUSY);
        }
        self.history.request(direction)
    }

    pub(super) fn start(
        &mut self,
        request: Transfer,
        replay: Option<Direction>,
        submit: &dyn Fn(Transfer) -> Result<TransferReply, ActionError>,
    ) -> Result<(Pending, TransferReply), ActionError> {
        let destination = match &request {
            Transfer::PasteInto(paste) => paste.destination.as_ref(),
            Transfer::Drop(drop) => drop.destination.as_ref(),
            Transfer::ImportDrop(drop) => drop.destination.as_ref(),
            Transfer::InternalDrop(drop) => drop.destination.as_ref(),
            Transfer::CreateFolder(folder) => folder.destination.as_ref(),
            _ => None,
        };
        let mut destinations = HashSet::new();
        if let Some(path) = destination.and_then(platform::decode) {
            destinations.insert(platform::path_key(Path::new(&path)));
        }
        let sources: &[ItemTarget] = match &request {
            Transfer::InternalDrop(drop) if drop.effect() == Effect::Move => &drop.items,
            Transfer::Delete(delete) => &delete.items,
            Transfer::Rename(rename) => rename.item.as_slice(),
            _ => &[],
        };
        let pending = Pending {
            id: self.next_id,
            change: Change::from(&request),
            replay,
            destinations,
            sources: sources
                .iter()
                .filter_map(platform::mutable_path)
                .filter_map(|path| path.parent().map(platform::path_key))
                .collect(),
        };
        let allows_delete = replay.is_none() && crate::filesystem::is_file_transfer(&request);
        let started = log::Submission::new(&request);
        let reply = submit(request);
        self.log.record(
            pending.id,
            started,
            reply
                .as_ref()
                .map(|reply| reply.control.trace.clone())
                .map_err(|error| *error),
        );
        let reply = reply?;
        self.deleting |= matches!(pending.change, Change::Delete(..));
        self.in_flight.insert(
            pending.id,
            Running {
                percent: None,
                cancel: reply.progress.is_some().then(|| reply.control.clone()),
                allows_delete,
            },
        );
        self.next_id += 1;
        Ok((pending, reply))
    }

    pub(super) fn finish(&mut self, pending: Pending, mut reply: TransferResult) -> Completion {
        let Pending {
            id,
            change,
            replay,
            destinations: mut folders,
            sources,
        } = pending;
        let cancel = self.in_flight.remove(&id).and_then(|job| job.cancel);
        let result = reply.result.unwrap_or_default();
        self.log.finish(id, result);
        let completed = result == ActionResult::completed();
        let deletion = matches!(change, Change::Delete(..)).then_some(completed);
        if deletion.is_some() {
            self.deleting = false;
        }
        let uncertain = matches!(
            result.failure(),
            Some(ActionError::Interrupted | ActionError::Partial)
        );
        let effect = match change {
            Change::Internal(effect) => effect,
            Change::Copy => Effect::Copy,
            _ => reply.effect(),
        };
        let notice = match replay {
            Some(direction) if completed => Notice::Message(direction.done()),
            _ if result.failure() == Some(ActionError::Partial)
                && cancel.is_some_and(|c| c.requested()) =>
            {
                Notice::Error(text::TRANSFER_PARTIAL_AFTER_CANCEL)
            }
            _ => change.notice(result, reply.receipt.as_ref(), effect),
        };
        let trash_changed = result != ActionResult::cancelled()
            && (change.recycling().is_some()
                || matches!(change, Change::Restore(_) | Change::Purge));

        // Even a cancelled batch may have moved some items. Only rejections
        // known to precede execution can skip the refresh.
        let refresh = if matches!(
            result.failure(),
            Some(
                ActionError::Conflict
                    | ActionError::Busy
                    | ActionError::Disabled
                    | ActionError::InvalidData
                    | ActionError::InvalidInput
            )
        ) {
            None
        } else {
            if uncertain {
                folders.extend(sources);
            }
            for parent in &reply.source_folders {
                if let Some(path) = platform::decode(parent) {
                    folders.insert(platform::path_key(Path::new(&path)));
                }
            }
            let created = match (&change, &reply.receipt) {
                (Change::Create, Some(Receipt::Creation(created)))
                    if completed && created.valid() =>
                {
                    Some(created.clone())
                }
                _ => None,
            };
            let search = matches!(
                change,
                Change::Delete(..)
                    | Change::Return
                    | Change::Rename(_)
                    | Change::Internal(Effect::Move)
            ) || (matches!(change, Change::Restore(_))
                && !reply.source_folders.is_empty());
            Some(Refresh {
                folders,
                uncertain,
                search,
                created,
            })
        };
        self.history.finish(replay, &mut reply, &change);
        let renamed = match change {
            Change::Rename(edit) if completed => Some(edit),
            _ => None,
        };
        Completion {
            notice,
            deletion,
            renamed,
            trash_changed,
            refresh,
        }
    }
}

impl Change {
    fn recycling(&self) -> Option<usize> {
        match self {
            Self::Delete(mode, count) if *mode != Mode::Permanent => Some(*count),
            _ => None,
        }
    }

    fn notice(&self, result: ActionResult, receipt: Option<&Receipt>, effect: Effect) -> Notice {
        use ActionError as Error;
        use Change::*;
        let recycled = match receipt {
            Some(Receipt::Recycled(items)) => items.ids.len(),
            _ => 0,
        };
        if let Some(error) = result.failure() {
            return match (error, self) {
                (Error::Busy, _) => Notice::Message(text::TRANSFER_PATH_BUSY),
                (Error::TrashUnavailable, _) if self.recycling().is_some() => {
                    Notice::Error(text::TRASH_REFUSED)
                }
                (Error::Partial, _) if self.recycling().is_some() && recycled != 0 => {
                    Notice::Error(text::TRASH_DELETE_PARTIAL)
                }
                (Error::Partial, Restore(_)) => Notice::Error(text::TRASH_RESTORE_PARTIAL),
                (Error::NotFound, Restore(_) | Purge) => Notice::Error(text::TRASH_NOT_FOUND),
                (Error::Conflict, Restore(_)) => Notice::Error(text::TRASH_CONFLICT),
                (Error::Conflict, Return) => Notice::Error(text::FILE_HISTORY_CONFLICT),
                (Error::Conflict, Rename(_)) => Notice::Message(text::RENAME_CONFLICT),
                (Error::Conflict, Delete(..)) => Notice::Error(text::DELETE_CONFLICT),
                (Error::AccessDenied, Rename(_)) => Notice::Message(text::RENAME_DENIED),
                (Error::Conflict, Internal(_)) => Notice::Error(text::DROP_CONFLICT),
                (Error::Conflict, _) => Notice::Message(text::PASTE_CLIPBOARD_CHANGED),
                (Error::Disabled, _) => Notice::Message(text::PASTE_EMPTY),
                (Error::Partial, _) => Notice::Error(text::TRANSFER_PARTIAL),
                (Error::Skipped, _) => Notice::Message(text::TRANSFER_SKIPPED),
                (Error::Interrupted, _) => Notice::Error(text::TRANSFER_INTERRUPTED),
                _ => Notice::Error(action_message(error)),
            };
        }
        if result == ActionResult::cancelled() {
            return Notice::Message(match self {
                Return => text::MOVE_CANCELLED,
                Purge | Delete(..) | Restore(_) => text::DELETE_CANCELLED,
                Rename(_) => text::RENAME_CANCELLED,
                _ if effect == Effect::Move => text::MOVE_CANCELLED,
                _ if effect == Effect::Copy => text::COPY_CANCELLED,
                _ => text::TRANSFER_CANCELLED,
            });
        }
        Notice::Message(match self {
            Restore(_) => text::TRASH_RESTORED,
            Delete(..) if self.recycling() == Some(recycled) => text::TRASH_RECYCLED,
            Purge | Delete(..) => text::DELETE_DONE,
            Rename(_) => text::RENAME_DONE,
            Create => text::FOLDER_CREATED,
            _ if effect == Effect::Move => text::MOVE_DONE,
            _ if effect == Effect::Copy => text::COPY_OPERATION_DONE,
            _ => text::TRANSFER_DONE,
        })
    }
}
