use super::{Id, LocalIndex, name, store::traversable};
use crate::{filesystem, platform};
use drift_core::v1::{DirectoryError, IndexBatch, IndexOmission, index_event::Update};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
};

pub(super) fn omission(error: &io::Error) -> IndexOmission {
    match error.kind() {
        io::ErrorKind::PermissionDenied => IndexOmission::AccessDenied,
        io::ErrorKind::NotFound | io::ErrorKind::Unsupported => IndexOmission::Unavailable,
        _ => IndexOmission::ReadFailed,
    }
}

impl LocalIndex {
    // Re-observe only named parents. Defer new subtrees until both sides of
    // a possible move have been seen. Readers see the whole burst or none.
    pub(super) fn reconcile(&mut self, dirs: HashSet<PathBuf>) -> Result<(), DirectoryError> {
        let mut roots = HashMap::new();
        for changed in &dirs {
            let mut path = changed.as_path();
            while let Ok(relative) = path.strip_prefix(&self.root) {
                if let Some(id) = self.store.folder_id(relative) {
                    roots.insert(id, self.store.path(&self.root, id));
                    break;
                }
                let Some(parent) = path.parent() else { break };
                path = parent;
            }
        }
        let mut roots: Vec<_> = roots.into_iter().collect();
        roots.sort_unstable_by_key(|(_, path)| path.components().count());
        let mut batch = IndexBatch::default();
        let mut removed = HashSet::new();
        let mut modified = HashMap::new();
        for (id, path) in roots {
            let mut ancestor = id;
            while ancestor != 0 && !removed.contains(&ancestor) {
                ancestor = self.store.entries[&ancestor].parent_id;
            }
            if ancestor != 0 {
                continue;
            }
            let expected = self.store.entries.get(&id).map(|e| e.object_id.clone());
            let start = batch.removed_ids.len();
            if let Some(stamp) = self.observe(&path, id, expected.as_deref(), &mut batch)?
                && id != 0
                && self.store.entries[&id].modified_unix_ms != Some(stamp)
            {
                modified.insert(id, stamp);
            }
            removed.extend(batch.removed_ids[start..].iter().copied());
        }

        let mut pending = Vec::new();
        let old: HashMap<_, _> = batch
            .removed_ids
            .iter()
            .filter_map(|&id| {
                let row = &self.store.entries[&id];
                (traversable(row) && !row.object_id.is_empty()).then_some((&row.object_id, id))
            })
            .collect();
        let mut moved = HashSet::new();
        for (at, row) in batch.upserts.iter_mut().enumerate() {
            if let Some(stamp) = modified.remove(&row.id) {
                row.modified_unix_ms = Some(stamp);
            }
            if !traversable(row) || self.store.folders.contains_key(&row.id) {
                continue;
            }
            let path = self.store.path(&self.root, row.parent_id).join(name(row));
            if let Some(&previous) = old.get(&row.object_id)
                && self.excluded.is_empty()
                && {
                    let from = self.store.path(&self.root, previous);
                    !dirs
                        .iter()
                        .any(|d| d.starts_with(&path) || d.starts_with(&from))
                }
                && moved.insert(previous)
            {
                row.id = previous;
            } else {
                pending.push((at, path));
            }
        }
        batch.removed_ids.retain(|id| !moved.contains(id));
        // A child addition updates its own directory's timestamp. The handle
        // we just enumerated already has it, so no grandparent read is needed.
        for (id, stamp) in modified {
            let mut row = self.store.entries[&id].clone();
            row.modified_unix_ms = Some(stamp);
            batch.upserts.push(row);
        }
        while let Some((at, path)) = pending.pop() {
            let start = batch.upserts.len();
            let row = &batch.upserts[at];
            let (id, object) = (row.id, row.object_id.clone());
            if let Some(stamp) = self.observe(&path, id, Some(&object), &mut batch)? {
                batch.upserts[at].modified_unix_ms = Some(stamp);
            }
            for (i, child) in batch.upserts[start..].iter().enumerate() {
                if traversable(child) {
                    pending.push((start + i, path.join(name(child))));
                }
            }
        }
        self.publish(Update::Batch(batch));
        Ok(())
    }

    fn observe(
        &mut self,
        path: &Path,
        id: Id,
        expected: Option<&[u8]>,
        batch: &mut IndexBatch,
    ) -> Result<Option<i64>, DirectoryError> {
        let mut previous: HashMap<_, _> = self
            .store
            .folders
            .get(&id)
            .into_iter()
            .flat_map(|f| f.members())
            .map(|child| (name(&self.store.entries[&child]), child))
            .collect();
        let mut omissions = Vec::new();
        let mut modified = None;
        let read = (|| -> io::Result<()> {
            let (stamp, entries) = self.reader.directory(path, expected)?;
            modified = Some(stamp);
            for row in entries {
                let mut row = row?;
                let component = name(&row);
                if !self.excluded.is_empty()
                    && self
                        .excluded
                        .contains(&platform::path_key(&path.join(&component)))
                {
                    if omissions.is_empty() {
                        omissions.push(IndexOmission::Excluded.into());
                    }
                    continue;
                }
                let same = previous.get(&*component).copied().filter(|old| {
                    let old = &self.store.entries[old];
                    !row.object_id.is_empty()
                        && old.object_id == row.object_id
                        && old.kind == row.kind
                        && old.link == row.link
                        && old.may_be_placeholder == row.may_be_placeholder
                });
                if same.is_some() {
                    previous.remove(&*component);
                }
                row.id = same.unwrap_or_else(|| {
                    let next = self.next_id;
                    self.next_id += 1;
                    next
                });
                row.parent_id = id;
                if same.is_none_or(|old| self.store.entries[&old] != row) {
                    batch.upserts.push(row);
                }
            }
            Ok(())
        })();
        if let Err(error) = read {
            if id == 0 {
                return Err(filesystem::classify(error));
            }
            omissions.push(omission(&error).into());
        }
        batch.removed_ids.extend(previous.into_values());
        batch.reports.push(self.report(id, omissions));
        Ok(modified)
    }
}
