use crate::v1::{
    ActionError, ActionResult, ClipboardWrite, DirectoryEntry, Empty, FilePlacement,
    FilePlacements, FolderCreation, ItemKind, ItemTarget, RestoredItems, TransferResult,
    TrashItems, action_result::Outcome, clipboard_write::Outcome as Write,
    transfer_result::Receipt,
};

impl ActionResult {
    pub fn completed() -> Self {
        Self {
            outcome: Some(Outcome::Completed(Empty {})),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            outcome: Some(Outcome::Cancelled(Empty {})),
        }
    }

    pub fn failed(reason: ActionError) -> Self {
        Self {
            outcome: Some(Outcome::Failed(reason.into())),
        }
    }

    pub fn failure(&self) -> Option<ActionError> {
        match self.outcome {
            Some(Outcome::Completed(_) | Outcome::Cancelled(_)) => None,
            Some(Outcome::Failed(code)) => Some(ActionError::from_failure(code)),
            None => Some(ActionError::Interrupted),
        }
    }
}

impl ActionError {
    pub(crate) fn from_failure(code: i32) -> Self {
        ActionError::try_from(code)
            .ok()
            .filter(|e| *e != ActionError::Unspecified)
            .unwrap_or(ActionError::Interrupted)
    }
}

impl ClipboardWrite {
    pub fn published(revision: Option<u64>) -> Self {
        Self {
            outcome: Some(match revision {
                Some(revision) if revision != 0 => Write::Published(revision),
                _ => Write::Unversioned(Empty {}),
            }),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            outcome: Some(Write::Cancelled(Empty {})),
        }
    }

    pub fn failed(reason: ActionError) -> Self {
        Self {
            outcome: Some(Write::Failed(reason.into())),
        }
    }

    pub fn failure(&self) -> Option<ActionError> {
        match self.outcome {
            Some(Write::Published(0)) | None => Some(ActionError::Interrupted),
            Some(Write::Failed(code)) => Some(ActionError::from_failure(code)),
            _ => None,
        }
    }
}

impl Receipt {
    pub fn placements(items: Vec<FilePlacement>) -> Option<Self> {
        (!items.is_empty()).then_some(Self::Placements(FilePlacements { items }))
    }

    pub fn recycled(ids: Vec<Vec<u8>>) -> Option<Self> {
        (!ids.is_empty()).then_some(Self::Recycled(TrashItems { ids }))
    }
}

impl TrashItems {
    pub fn valid(&self) -> bool {
        let mut seen = std::collections::HashSet::with_capacity(self.ids.len());
        !self.ids.is_empty() && self.ids.iter().all(|id| !id.is_empty() && seen.insert(id))
    }
}

impl RestoredItems {
    /// A partial restore may skip conflicts, but must still describe a
    /// nonempty subsequence of the requested identities in their original order.
    pub fn matches_request(&self, request: &TrashItems, partial: bool) -> bool {
        if !request.valid() || self.items.is_empty() {
            return false;
        }
        if !partial {
            return self.items.iter().map(|item| &item.id).eq(&request.ids);
        }
        let mut requested = request.ids.iter();
        self.items.len() < request.ids.len()
            && self
                .items
                .iter()
                .all(|item| requested.any(|id| id == &item.id))
    }
}

impl FolderCreation {
    /// The optional listing row and the action must refer to the same folder.
    /// The host checks native parent and child names when publishing the row.
    pub fn valid(&self) -> bool {
        let Some(folder) = &self.folder else {
            return false;
        };
        folder.kind() == ItemKind::Folder
            && folder.valid()
            && self.entry.as_ref().is_none_or(|entry| {
                entry.directory
                    && entry.name.as_ref().is_some_and(|name| name.valid())
                    && entry.identity.as_ref() == folder.expected_identity.as_deref()
            })
    }
}

impl FilePlacements {
    /// A batch is either all moves or all new objects. Mixed outcomes do
    /// not prove that one inverse can be applied to the whole group.
    pub fn valid(&self) -> bool {
        let Some(first) = self.items.first() else {
            return false;
        };
        self.items.iter().all(|placement| {
            placement
                .current
                .as_ref()
                .is_some_and(ItemTarget::has_evidence)
                && placement.previous.is_some() == first.previous.is_some()
                && placement.previous.as_ref().is_none_or(|path| path.valid())
        })
    }
}

impl TransferResult {
    pub fn created(folder: ItemTarget, entry: Option<DirectoryEntry>) -> Self {
        Self {
            result: Some(ActionResult::completed()),
            receipt: Some(Receipt::Creation(FolderCreation {
                folder: Some(folder),
                entry,
            })),
            source_folders: Vec::new(),
        }
    }
}
