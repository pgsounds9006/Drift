use std::collections::HashSet;

use crate::v1::{
    Placement, PlacementPreview, Shortcut, ShortcutDrag, ShortcutEdit, ShortcutOutcome,
    ShortcutState, ShortcutTransition, Shortcuts, placement_preview::Effect,
    shortcut_edit::Operation,
};

impl ShortcutDrag {
    #[must_use]
    pub fn aim(&mut self, count: u64, gap: Option<u64>) -> PlacementPreview {
        let preview = Placement {
            count,
            source_index: self.source_index,
            gap,
        }
        .preview();
        self.gap = match preview.effect() {
            Effect::Insert | Effect::Move => gap,
            _ => None,
        };
        preview
    }

    pub fn release(self) -> Option<ShortcutEdit> {
        Some(ShortcutEdit {
            target: Some(self.source?),
            operation: Some(Operation::Put(self.gap?)),
        })
    }
}

impl ShortcutState {
    pub fn pick(&self, source: Shortcut) -> Option<ShortcutDrag> {
        if !self.can_pin(&source.key) || !source.folder.as_ref()?.valid() {
            return None;
        }
        let source_index = self
            .visible()
            .position(|s| s.key == source.key)
            .map(|i| i as u64);
        Some(ShortcutDrag {
            source: Some(source),
            gap: None,
            source_index,
        })
    }

    pub fn can_pin(&self, key: &[u8]) -> bool {
        !key.is_empty() && !self.fixed_keys.iter().any(|fixed| fixed == key)
    }

    pub fn pinned(&self, key: &[u8]) -> bool {
        self.can_pin(key) && self.entries.iter().any(|entry| entry.key == key)
    }

    pub fn visible(&self) -> impl Iterator<Item = &Shortcut> {
        let mut seen = HashSet::new();
        self.entries
            .iter()
            .filter(move |entry| self.can_pin(&entry.key) && seen.insert(entry.key.as_slice()))
    }

    pub fn snapshot(&self) -> Shortcuts {
        Shortcuts {
            folders: self
                .entries
                .iter()
                .filter_map(|s| s.folder.clone())
                .collect(),
        }
    }

    fn apply(&mut self, edit: ShortcutEdit) -> ShortcutOutcome {
        let (Some(target), Some(operation)) = (edit.target, edit.operation) else {
            return ShortcutOutcome::InvalidEdit;
        };
        if target.key.is_empty() || !target.folder.as_ref().is_some_and(|p| p.valid()) {
            return ShortcutOutcome::InvalidEdit;
        }
        if !self.can_pin(&target.key) {
            return ShortcutOutcome::Fixed;
        }
        let gap = match operation {
            Operation::Ensure(_) => {
                if self.pinned(&target.key) {
                    return ShortcutOutcome::Unchanged;
                }
                self.entries.push(target);
                return ShortcutOutcome::Added;
            }
            Operation::Remove(_) => {
                if !self.pinned(&target.key) {
                    return ShortcutOutcome::Unchanged;
                }
                self.entries.retain(|s| s.key != target.key);
                return ShortcutOutcome::Removed;
            }
            Operation::Put(gap) => gap,
        };
        let visible: Vec<_> = self.visible().collect();
        let placement = Placement {
            count: visible.len() as u64,
            source_index: visible
                .iter()
                .position(|s| s.key == target.key)
                .map(|i| i as u64),
            gap: Some(gap),
        };
        let moving = match placement.preview().effect() {
            Effect::Insert => false,
            Effect::Move => true,
            Effect::Unchanged => return ShortcutOutcome::Unchanged,
            _ => return ShortcutOutcome::InvalidEdit,
        };
        // Identify the next visible item before removing the source.
        let before = visible.get(gap as usize).map(|s| s.key.clone());

        // Move the original spelling and any aliases together. Invisible
        // entries of other keys stay in their original relative order.
        let (items, outcome) = if moving {
            let items = self
                .entries
                .extract_if(.., |s| s.key == target.key)
                .collect();
            (items, ShortcutOutcome::Moved)
        } else {
            (vec![target], ShortcutOutcome::Added)
        };
        let at = before
            .and_then(|key| self.entries.iter().position(|s| s.key == key))
            .unwrap_or(self.entries.len());
        self.entries.splice(at..at, items);
        outcome
    }
}

/// The caller supplies lexical identity. Edits never resolve paths or touch disk.
#[must_use]
pub fn edit_shortcuts(mut state: ShortcutState, edit: ShortcutEdit) -> ShortcutTransition {
    let outcome = state.apply(edit);
    ShortcutTransition {
        state: Some(state),
        outcome: outcome.into(),
    }
}
