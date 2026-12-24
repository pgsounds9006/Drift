//! User locations form a preorder list. A folder's key identifies its
//! destination; only its occurrence ID identifies the row being edited.
use std::{collections::HashSet, ops::Range};

use crate::v1::{
    CreateLocationGroup, LocationGroup, PathValue, Placement, PlacementPreview, Shortcut,
    ShortcutDrag, ShortcutEdit, ShortcutNode, ShortcutOutcome, ShortcutState, ShortcutTransition,
    Shortcuts, shortcut_edit::Operation,
};

// Bound the depth of trees reconstructed from untrusted local settings.
const MAX_GROUP_DEPTH: usize = 32;

struct Subtree {
    end: usize,
    depth: usize,
}

fn valid_group(group: &LocationGroup, parent: u64) -> bool {
    (!group.section || parent == 0)
        && !group.name.trim().is_empty()
        && !group.name.contains(['\n', '\r', '\0'])
}

fn valid_layout<'a>(nodes: impl Iterator<Item = (u64, u64, Option<&'a LocationGroup>)>) -> bool {
    let mut seen = HashSet::new();
    let mut ancestors = vec![0];
    for (id, parent, group) in nodes {
        if id == 0 || !seen.insert(id) {
            return false;
        }
        while ancestors.last() != Some(&parent) {
            if ancestors.pop().is_none() {
                return false;
            }
        }
        if let Some(group) = group {
            if ancestors.len() > MAX_GROUP_DEPTH || !valid_group(group, parent) {
                return false;
            }
            ancestors.push(id);
        }
    }
    true
}

impl Shortcuts {
    pub fn valid(&self) -> bool {
        self.folders.iter().all(PathValue::valid)
            && (self.layout.is_empty()
                || (self.layout.iter().filter(|n| n.group.is_none()).count() == self.folders.len()
                    && valid_layout(
                        self.layout
                            .iter()
                            .map(|n| (n.id, n.parent, n.group.as_ref())),
                    )))
    }

    pub fn into_state(self, key: impl Fn(&PathValue) -> Vec<u8>) -> ShortcutState {
        let layout = if self.layout.is_empty() {
            (1..=self.folders.len() as u64)
                .map(|id| ShortcutNode {
                    id,
                    ..Default::default()
                })
                .collect()
        } else {
            self.layout
        };
        let mut folders = self.folders.into_iter();
        let last_id = layout.iter().map(|n| n.id).max().unwrap_or_default();
        let entries = layout
            .into_iter()
            .map(|node| {
                let folder = if node.group.is_none() {
                    folders.next()
                } else {
                    None
                };
                Shortcut {
                    key: folder.as_ref().map(&key).unwrap_or_default(),
                    folder,
                    id: node.id,
                    parent: node.parent,
                    group: node.group,
                }
            })
            .collect();
        ShortcutState {
            entries,
            last_id,
            ..Default::default()
        }
    }
}

impl ShortcutDrag {
    #[must_use]
    pub fn aim(&mut self, count: u64, gap: Option<u64>) -> PlacementPreview {
        let preview = Placement {
            count,
            source_index: self
                .source
                .as_ref()
                .filter(|s| s.parent == self.parent)
                .and(self.source_index),
            gap,
        }
        .preview();
        self.gap = gap.filter(|_| preview.changes_order());
        preview
    }

    pub fn release(self) -> Option<ShortcutEdit> {
        Some(ShortcutEdit {
            target: Some(self.source?),
            operation: Some(Operation::Put(self.gap?)),
            parent: self.parent,
        })
    }
}

impl ShortcutState {
    pub fn entry(&self, id: u64) -> Option<&Shortcut> {
        self.entries.iter().find(|s| s.id == id)
    }

    pub fn pick(&self, source: Shortcut) -> Option<ShortcutDrag> {
        let source_index = if source.id == 0 {
            if source.group.is_some()
                || !self.can_pin(&source.key)
                || !source.folder.as_ref()?.valid()
            {
                return None;
            }
            None
        } else {
            Some(self.children(source.parent).position(|s| *s == source)? as u64)
        };
        Some(ShortcutDrag {
            source: Some(source),
            source_index,
            ..Default::default()
        })
    }

    pub fn can_pin(&self, key: &[u8]) -> bool {
        !key.is_empty() && !self.fixed_keys.iter().any(|fixed| fixed == key)
    }

    pub fn pinned(&self, key: &[u8]) -> bool {
        self.can_pin(key) && self.entries.iter().any(|entry| entry.key == key)
    }

    pub fn visible(&self) -> impl Iterator<Item = &Shortcut> {
        self.entries
            .iter()
            .filter(|s| s.group.is_some() || self.can_pin(&s.key))
    }

    pub fn children(&self, parent: u64) -> impl Iterator<Item = &Shortcut> {
        self.visible().filter(move |s| s.parent == parent)
    }

    pub fn snapshot(&self) -> Shortcuts {
        let folders = self
            .entries
            .iter()
            .filter_map(|s| s.folder.clone())
            .collect();
        let plain = self
            .entries
            .iter()
            .enumerate()
            .all(|(index, s)| s.group.is_none() && s.id == index as u64 + 1);
        let layout = if plain {
            Vec::new()
        } else {
            self.entries
                .iter()
                .map(|s| ShortcutNode {
                    id: s.id,
                    parent: s.parent,
                    group: s.group.clone(),
                })
                .collect()
        };
        Shortcuts { folders, layout }
    }

    // A group and its entire subtree always form one contiguous range,
    // including unavailable paths and descendants of collapsed groups.
    fn subtree(&self, start: usize) -> Subtree {
        let root = &self.entries[start];
        if root.group.is_none() {
            return Subtree {
                end: start + 1,
                depth: 0,
            };
        }
        let mut ancestors = vec![root.id];
        let mut depth = 1;
        let mut end = start + 1;
        for child in &self.entries[start + 1..] {
            while ancestors.last() != Some(&child.parent) {
                if ancestors.pop().is_none() {
                    return Subtree { end, depth };
                }
            }
            if child.group.is_some() {
                ancestors.push(child.id);
                depth = depth.max(ancestors.len());
            }
            end += 1;
        }
        Subtree { end, depth }
    }

    fn gap(&self, parent: u64, gap: u64) -> Option<usize> {
        let mut remaining = gap;
        for (index, item) in self.entries.iter().enumerate() {
            if item.parent == parent && (item.group.is_some() || self.can_pin(&item.key)) {
                if remaining == 0 {
                    return Some(index);
                }
                remaining -= 1;
            }
        }
        if remaining != 0 {
            return None;
        }
        if parent == 0 {
            return Some(self.entries.len());
        }
        let start = self
            .entries
            .iter()
            .position(|s| s.id == parent && s.group.is_some())?;
        Some(self.subtree(start).end)
    }

    fn parent_depth(&self, mut parent: u64, moving: u64) -> Option<usize> {
        let mut depth = 0;
        while parent != 0 {
            if parent == moving || depth >= MAX_GROUP_DEPTH {
                return None;
            }
            parent = self.entry(parent).filter(|s| s.group.is_some())?.parent;
            depth += 1;
        }
        Some(depth)
    }

    pub fn can_place(&self, source: &Shortcut, parent: u64) -> bool {
        if source.group.as_ref().is_some_and(|g| g.section) && parent != 0 {
            return false;
        }
        let Some(depth) = self.parent_depth(parent, source.id) else {
            return false;
        };
        if source.group.is_none() {
            return true;
        }
        let Some(start) = self.entries.iter().position(|s| s.id == source.id) else {
            return false;
        };
        self.subtree(start).depth + depth <= MAX_GROUP_DEPTH
    }

    fn next_id(&mut self) -> Option<u64> {
        let max = self.entries.iter().map(|s| s.id).max().unwrap_or_default();
        self.last_id = self.last_id.max(max).checked_add(1)?;
        Some(self.last_id)
    }

    // Both menu availability and commit must include the deepest descendant,
    // even if it is currently hidden inside a collapsed group.
    pub fn can_group(&self, parent: u64, members: &[u64]) -> bool {
        self.group_ranges(parent, members).is_some()
    }

    fn group_ranges(&self, parent: u64, members: &[u64]) -> Option<Vec<Range<usize>>> {
        let depth = self.parent_depth(parent, 0)? + 1;
        if depth > MAX_GROUP_DEPTH {
            return None;
        }
        let mut wanted: HashSet<_> = members.iter().copied().collect();
        let mut ranges = Vec::new();
        for (i, item) in self.entries.iter().enumerate() {
            if wanted.is_empty() {
                break;
            }
            if item.parent == parent && wanted.remove(&item.id) {
                let subtree = self.subtree(i);
                if let Some(group) = &item.group {
                    if group.section || subtree.depth + depth > MAX_GROUP_DEPTH {
                        return None;
                    }
                } else if !self.can_pin(&item.key) {
                    return None;
                }
                ranges.push(i..subtree.end);
            }
        }
        wanted.is_empty().then_some(ranges)
    }

    fn create(&mut self, parent: u64, create: CreateLocationGroup) -> Option<ShortcutOutcome> {
        let group = create.group.filter(|g| valid_group(g, parent))?;
        let ranges = self.group_ranges(parent, &create.members)?;
        let at = match ranges.first() {
            Some(first) => first.start,
            None => self.gap(parent, self.children(parent).count() as u64)?,
        };
        let id = self.next_id()?;
        // Creating a child starts inline naming. Reveal it in the same edit
        // so the persisted layout never has an intermediate, hidden draft.
        if parent != 0 {
            let owner = self
                .entries
                .iter_mut()
                .find(|entry| entry.id == parent)
                .unwrap();
            owner.group.as_mut().unwrap().collapsed = false;
        }
        let mut members = Vec::new();
        for range in ranges.into_iter().rev() {
            self.entries[range.start].parent = id;
            members.extend(self.entries.drain(range).rev());
        }
        members.push(Shortcut {
            id,
            parent,
            group: Some(group),
            ..Default::default()
        });
        self.entries.splice(at..at, members.into_iter().rev());
        Some(ShortcutOutcome::Added)
    }

    fn apply(&mut self, edit: ShortcutEdit) -> Option<ShortcutOutcome> {
        use ShortcutOutcome::*;
        let operation = edit.operation?;
        if let Operation::Create(create) = operation {
            return self.create(edit.parent, create);
        }
        let mut target = edit.target?;
        if target.group.is_none() {
            if target.key.is_empty() || !target.folder.as_ref()?.valid() {
                return None;
            }
            if !self.can_pin(&target.key) {
                return Some(Fixed);
            }
        }
        if target.id == 0 {
            if target.group.is_some() {
                return None;
            }
            let at = match operation {
                Operation::Ensure(_) if self.pinned(&target.key) => return Some(Unchanged),
                Operation::Ensure(_) if edit.parent == 0 => self.entries.len(),
                Operation::Put(gap) if self.can_place(&target, edit.parent) => {
                    self.gap(edit.parent, gap)?
                }
                _ => return None,
            };
            target.id = self.next_id()?;
            target.parent = edit.parent;
            self.entries.insert(at, target);
            return Some(Added);
        }
        let start = self.entries.iter().position(|s| *s == target)?;
        match operation {
            Operation::Put(gap) if self.can_place(&target, edit.parent) => {
                let at = self.gap(edit.parent, gap)?;
                let end = self.subtree(start).end;
                if target.parent == edit.parent {
                    let old = self
                        .children(target.parent)
                        .position(|s| s.id == target.id)? as u64;
                    if gap == old || gap == old + 1 {
                        return Some(Unchanged);
                    }
                }
                self.entries[start].parent = edit.parent;
                if at < start {
                    self.entries[at..end].rotate_right(end - start);
                } else if at > end {
                    self.entries[start..at].rotate_left(end - start);
                }
                Some(Moved)
            }
            Operation::Remove(_) if target.group.is_none() => {
                self.entries.remove(start);
                Some(Removed)
            }
            Operation::Ungroup(_) if target.group.is_some() => {
                self.entries.remove(start);
                for child in &mut self.entries {
                    if child.parent == target.id {
                        child.parent = target.parent;
                    }
                }
                Some(Removed)
            }
            Operation::Update(group) if valid_group(&group, target.parent) => {
                let current = self.entries[start].group.as_mut()?;
                if *current == group {
                    return Some(Unchanged);
                }
                *current = group;
                Some(Updated)
            }
            _ => None,
        }
    }
}

/// The caller supplies lexical identity. Edits never resolve paths or touch disk.
#[must_use]
pub fn edit_shortcuts(mut state: ShortcutState, edit: ShortcutEdit) -> ShortcutTransition {
    let valid = valid_layout(
        state
            .entries
            .iter()
            .map(|s| (s.id, s.parent, s.group.as_ref())),
    );
    let outcome = valid
        .then(|| state.apply(edit))
        .flatten()
        .unwrap_or(ShortcutOutcome::InvalidEdit);
    ShortcutTransition {
        state: Some(state),
        outcome: outcome.into(),
    }
}
