//! Incremental directory totals. Only native Protobuf components enter the tree.
//! Only folders own child lists and aggregate state.
use super::Id;
use drift_core::v1::{
    FolderSize, FolderTotals, IndexBatch, IndexCoverage, IndexOmission, IndexedEntry, ItemKind,
    PathValue, index_coverage::Freshness,
};
use hashbrown::HashTable;
use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap, HashSet},
    hash::{BuildHasher, RandomState},
};

#[derive(Default)]
pub(super) struct Store {
    // Enabled only for a persistent scope after its first checkpoint.
    pub dirty: Option<HashSet<Id>>,
    pub entries: HashMap<Id, IndexedEntry>,
    pub folders: HashMap<Id, Folder>,
    // Most files have exactly one name. Store only the entry ID in the
    // reverse index, and compare the original identity even on a hash hit.
    links: HashTable<Id>,
    objects: RandomState,
}

#[derive(Default)]
pub(super) struct Folder {
    pub files: HashSet<Id>,
    pub children: HashMap<PathValue, Id>,
    pub report: Vec<i32>,
    direct: Sum,
    total: Sum,
    order: OnceCell<Vec<Id>>,
    pub(super) names: OnceCell<Box<crate::query::names::Names>>,
}

// Signed values also represent a batch's net change. Keep byte arithmetic
// wider than the contract so removing a file can recover from overflow.
#[derive(Default, PartialEq)]
pub struct Sum {
    bytes: i128,
    files: i64,
    folders: i64,
    missing: BTreeMap<i32, i64>,
}

impl Sum {
    pub fn omit(&mut self, reason: IndexOmission) {
        self.reason(reason.into(), 1);
    }
    pub fn count_file(&mut self, bytes: Option<u64>) {
        self.file_size(bytes, 1);
    }
    pub fn include(&mut self, child: &Self) {
        self.add(child, 1);
    }

    fn reason(&mut self, reason: i32, n: i64) {
        let count = self.missing.entry(reason).or_default();
        *count += n;
        if *count == 0 {
            self.missing.remove(&reason);
        }
    }

    fn file(&mut self, entry: &IndexedEntry, n: i64) {
        if entry.link {
            return;
        }
        if entry.may_be_placeholder {
            self.reason(IndexOmission::Unavailable.into(), n);
            return;
        }
        self.file_size(entry.logical_bytes, n);
    }

    fn file_size(&mut self, size: Option<u64>, n: i64) {
        self.files += n;
        if let Some(bytes) = size {
            self.bytes += i128::from(bytes) * i128::from(n);
        } else {
            self.reason(IndexOmission::SizeUnknown.into(), n);
        }
    }

    fn add(&mut self, other: &Self, n: i64) {
        self.bytes += other.bytes * i128::from(n);
        self.files += other.files * n;
        self.folders += other.folders * n;
        for (&reason, &count) in &other.missing {
            self.reason(reason, count * n);
        }
    }

    pub fn totals(&self) -> FolderTotals {
        debug_assert!(self.bytes >= 0 && self.files >= 0 && self.folders >= 0);
        FolderTotals {
            logical_bytes: self.bytes.try_into().unwrap_or(u64::MAX),
            files: self.files as u64,
            folders: self.folders as u64,
        }
    }
}

#[derive(Default)]
struct Delta {
    direct: Sum,
    descendants: Sum,
    waiting: usize,
}

impl Folder {
    pub fn members(&self) -> impl Iterator<Item = Id> + '_ {
        self.files.iter().chain(self.children.values()).copied()
    }

    pub fn coverage(&self, freshness: Freshness) -> IndexCoverage {
        self.total.coverage(freshness)
    }
}

impl Sum {
    pub fn folder(&mut self) {
        self.folders += 1;
    }

    pub fn coverage(&self, freshness: Freshness) -> IndexCoverage {
        let mut omissions: Vec<_> = self.missing.keys().copied().collect();
        if self.bytes > i128::from(u64::MAX) {
            omissions.push(IndexOmission::Overflow.into());
            omissions.sort_unstable();
            omissions.dedup();
        }
        IndexCoverage {
            omissions,
            freshness: freshness.into(),
        }
    }
}

pub fn linked(row: &IndexedEntry) -> bool {
    row.kind() == ItemKind::File
        && !row.link
        && !row.may_be_placeholder
        && !row.object_id.is_empty()
}

pub fn traversable(row: &IndexedEntry) -> bool {
    row.kind() == ItemKind::Folder && !row.link && !row.may_be_placeholder
}

impl Store {
    // No sort during collection or mutation. Only a requested distribution
    // needs ordering, and subsequent pages reuse it.
    pub fn ordered(&self, id: Id) -> &[Id] {
        let folder = &self.folders[&id];
        folder.order.get_or_init(|| {
            let mut ids: Vec<_> = folder.children.values().copied().collect();
            ids.sort_unstable_by_key(|child| {
                (
                    std::cmp::Reverse(self.folders[child].total.totals().logical_bytes),
                    *child,
                )
            });
            ids
        })
    }

    pub fn size(&self, id: Id, freshness: Freshness) -> FolderSize {
        let folder = &self.folders[&id];
        FolderSize {
            folder_id: id,
            name: self.entries.get(&id).and_then(|e| e.name.clone()),
            direct: Some(folder.direct.totals()),
            subtree: Some(folder.total.totals()),
            coverage: Some(folder.coverage(freshness)),
        }
    }

    pub fn aliases<'a>(&'a self, key: &'a [u8]) -> impl Iterator<Item = &'a IndexedEntry> {
        self.links
            .iter_hash(self.objects.hash_one(key))
            .map(|id| &self.entries[id])
            .filter(move |row| row.object_id == key)
    }

    fn forget(&mut self, id: Id) {
        let mut removed = vec![id];
        while let Some(id) = removed.pop() {
            if let Some(dirty) = &mut self.dirty {
                dirty.insert(id);
            }
            let entry = self.entries.remove(&id).unwrap();
            if let Some(folder) = self.folders.remove(&id) {
                removed.extend(folder.members());
            } else if linked(&entry) {
                let hash = self.objects.hash_one(&entry.object_id);
                if let Ok(slot) = self.links.find_entry(hash, |other| *other == id) {
                    slot.remove();
                }
            }
        }
    }

    // The whole batch is validated before the first write. Detach both files
    // and directories before deleting subtrees so moves out of them survive.
    pub fn apply(&mut self, mut batch: IndexBatch) {
        let mut delta = HashMap::<Id, Delta>::new();
        batch.upserts.retain_mut(|row| {
            if let Some(old) = self.entries.get_mut(&row.id)
                && traversable(row)
                && old.parent_id == row.parent_id
                && old.name == row.name
            {
                if *old != *row
                    && let Some(dirty) = &mut self.dirty
                {
                    dirty.insert(row.id);
                }
                std::mem::swap(old, row);
                return false;
            }
            true
        });
        for id in batch
            .removed_ids
            .iter()
            .copied()
            .chain(batch.upserts.iter().map(|e| e.id))
        {
            let Some(old) = self.entries.get(&id) else {
                continue;
            };
            let change = delta.entry(old.parent_id).or_default();
            self.folders.get_mut(&old.parent_id).unwrap().names.take();
            if traversable(old) {
                change.direct.folders -= 1;
                change.descendants.add(&self.folders[&id].total, -1);
                let parent = self.folders.get_mut(&old.parent_id).unwrap();
                parent.children.remove(old.name.as_ref().unwrap());
                parent.order.take();
            } else {
                self.folders
                    .get_mut(&old.parent_id)
                    .unwrap()
                    .files
                    .remove(&id);
                change.direct.file(old, -1);
            }
        }
        for id in batch.removed_ids {
            if self.entries.contains_key(&id) {
                self.forget(id);
            }
        }
        // A removed ancestor has already subtracted these contributions.
        delta.retain(|id, _| self.folders.contains_key(id));
        for row in &batch.upserts {
            if traversable(row) {
                self.folders.entry(row.id).or_default();
            } else if self.entries.contains_key(&row.id) {
                self.forget(row.id);
            }
        }
        // Update surviving aliases once, before attaching the observed names.
        let mut propagated = HashSet::new();
        for row in &batch.upserts {
            if !linked(row) {
                continue;
            }
            let hash = self.objects.hash_one(&row.object_id);
            let mut ids = self.links.iter_hash(hash).peekable();
            if ids.peek().is_none() || !propagated.insert(&row.object_id) {
                continue;
            }
            for other in ids {
                let alias = self.entries.get_mut(other).unwrap();
                if alias.object_id != row.object_id {
                    continue;
                }
                if (alias.logical_bytes, alias.modified_unix_ms)
                    != (row.logical_bytes, row.modified_unix_ms)
                {
                    if let Some(dirty) = &mut self.dirty {
                        dirty.insert(*other);
                    }
                    let change = &mut delta.entry(alias.parent_id).or_default().direct;
                    change.file(alias, -1);
                    alias.logical_bytes = row.logical_bytes;
                    alias.modified_unix_ms = row.modified_unix_ms;
                    change.file(alias, 1);
                }
            }
        }
        for row in batch.upserts {
            let id = row.id;
            if let Some(dirty) = &mut self.dirty {
                dirty.insert(id);
            }
            let change = delta.entry(row.parent_id).or_default();
            self.folders.get_mut(&row.parent_id).unwrap().names.take();
            if traversable(&row) {
                change.direct.folders += 1;
                change.descendants.add(&self.folders[&id].total, 1);
                let parent = self.folders.get_mut(&row.parent_id).unwrap();
                parent.children.insert(row.name.clone().unwrap(), id);
                parent.order.take();
            } else {
                if linked(&row) {
                    self.links
                        .insert_unique(self.objects.hash_one(&row.object_id), id, |other| {
                            self.objects.hash_one(&self.entries[other].object_id)
                        });
                }
                self.folders
                    .get_mut(&row.parent_id)
                    .unwrap()
                    .files
                    .insert(id);
                change.direct.file(&row, 1);
            }
            self.entries.insert(id, row);
        }
        for report in batch.reports {
            let folder = self.folders.get_mut(&report.folder_id).unwrap();
            let reasons = report.coverage.unwrap().omissions;
            if folder.report != reasons {
                if let Some(dirty) = &mut self.dirty {
                    dirty.insert(report.folder_id);
                }
                let change = &mut delta.entry(report.folder_id).or_default().direct;
                for &reason in &folder.report {
                    change.reason(reason, -1);
                }
                for &reason in &reasons {
                    change.reason(reason, 1);
                }
                folder.report = reasons;
            }
        }
        self.aggregate(delta);
    }

    // Each changed branch contributes its net delta once, children first.
    // No walk through an ancestor's other files or subdirectories.
    fn aggregate(&mut self, mut changes: HashMap<Id, Delta>) {
        changes.retain(|_, d| d.direct != Sum::default() || d.descendants != Sum::default());
        let mut todo: Vec<_> = changes.keys().copied().collect();
        while let Some(id) = todo.pop() {
            if id == 0 {
                continue;
            }
            let parent = self.entries[&id].parent_id;
            changes
                .entry(parent)
                .or_insert_with(|| {
                    todo.push(parent);
                    Delta::default()
                })
                .waiting += 1;
        }
        todo.extend(
            changes
                .iter()
                .filter_map(|(&id, d)| (d.waiting == 0).then_some(id)),
        );
        while let Some(id) = todo.pop() {
            let mut change = changes.remove(&id).unwrap();
            let folder = self.folders.get_mut(&id).unwrap();
            folder.direct.add(&change.direct, 1);
            change.descendants.add(&change.direct, 1);
            folder.total.add(&change.descendants, 1);
            if id != 0 {
                let parent = self.entries[&id].parent_id;
                if change.descendants.bytes != 0 {
                    self.folders.get_mut(&parent).unwrap().order.take();
                }
                let next = changes.get_mut(&parent).unwrap();
                next.descendants.add(&change.descendants, 1);
                next.waiting -= 1;
                if next.waiting == 0 {
                    todo.push(parent);
                }
            }
        }
    }
}
