use crate::v1::{ContextItem, EntryIdentity, ItemKind, ItemTarget, PathValue};

impl EntryIdentity {
    pub fn valid(&self) -> bool {
        !self.folder_key.is_empty() && !self.entry_key.is_empty()
    }
}

impl ItemTarget {
    /// Structural checks only. The adapter still verifies the original path
    /// and any captured evidence before mutating an entry.
    pub fn valid(&self) -> bool {
        self.kind() != ItemKind::Unspecified
            && self.path.as_ref().is_some_and(PathValue::valid)
            && self
                .expected_identity
                .as_deref()
                .is_none_or(EntryIdentity::valid)
    }

    pub fn has_evidence(&self) -> bool {
        self.expected_identity.is_some() && self.valid()
    }
}

/// A read-only snapshot has no authority to address a file operation.
impl From<ItemTarget> for ContextItem {
    fn from(target: ItemTarget) -> Self {
        Self {
            path: target.path,
            kind: target.kind,
            ..Default::default()
        }
    }
}
