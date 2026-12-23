//! Single-writer storage. Paths are formed from original components on demand.
//! Only folders own child lists and aggregate state.
use super::{Id, name};
use drift_core::v1::{
    FolderSize, FolderTotals, IndexBatch, IndexCoverage, IndexOmission, IndexedEntry, ItemKind,
    index_coverage::Freshness,
};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Store {
    // Enabled only for a persistent scope after its first checkpoint.
    pub dirty: Option<HashSet<Id>>,
    pub entries: HashMap<Id, IndexedEntry>,
    pub folders: HashMap<Id, Folder>,
    // A directory entry is distinct from the object whose metadata it names.
    links: HashMap<Vec<u8>, Vec<Id>>,
}

#[derive(Default)]
pub(super) struct Folder {
    pub files: HashSet<Id>,
    pub children: HashMap<OsString, Id>,
    pub report: Vec<i32>,
    direct: Sum,
    total: Sum,
    order: OnceCell<Vec<Id>>,
}

// Signed values also represent a batch's net change. Keep byte arithmetic
// wider than the contract so removing a file can recover from overflow.
#[derive(Default, PartialEq)]
pub(super) struct Sum {
    bytes: i128,
    files: i64,
    folders: i64,
    missing: BTreeMap<i32, i64>,
}

impl Sum {
    pub(super) fn reason(&mut self, reason: i32, n: i64) {
        let count = self.missing.entry(reason).or_default();
        *count += n;
        if *count == 0 {
            self.missing.remove(&reason);
        }
    }

    pub(super) fn file(&mut self, entry: &IndexedEntry, n: i64) {
        if entry.link {
            return;
        }
        if entry.may_be_placeholder {
            self.reason(IndexOmission::Unavailable.into(), n);
            return;
        }
        self.file_size(entry.logical_bytes, n);
    }

    pub(super) fn file_size(&mut self, size: Option<u64>, n: i64) {
        self.files += n;
        if let Some(bytes) = size {
            self.bytes += i128::from(bytes) * i128::from(n);
        } else {
            self.reason(IndexOmission::SizeUnknown.into(), n);
        }
    }

    pub(super) fn add(&mut self, other: &Self, n: i64) {
        self.bytes += other.bytes * i128::from(n);
        self.files += other.files * n;
        self.folders += other.folders * n;
        for (&reason, &count) in &other.missing {
            self.reason(reason, count * n);
        }
    }

    pub(super) fn totals(&self) -> FolderTotals {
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
    pub(super) fn folder(&mut self) {
        self.folders += 1;
    }

    pub(super) fn coverage(&self, freshness: Freshness) -> IndexCoverage {
        let mut omissions: Vec<_> = self.missing.keys().copied().collect();
        if self.bytes > i128::from(u64::MAX) {
            omissions.push(IndexOmission::Overflow.into());
        }
        IndexCoverage {
            omissions,
            freshness: freshness.into(),
        }
    }
}

pub(super) fn traversable(row: &IndexedEntry) -> bool {
    row.kind() == ItemKind::Folder && !row.link && !row.may_be_placeholder
}

impl Store {
    pub fn folder_id(&self, relative: &Path) -> Option<Id> {
        relative
            .iter()
            .try_fold(0, |id, part| self.folders[&id].children.get(part).copied())
    }

    pub fn path(&self, root: &Path, mut id: Id) -> PathBuf {
        let mut components = Vec::new();
        while id != 0 {
            let entry = &self.entries[&id];
            components.push(name(entry));
            id = entry.parent_id;
        }
        let mut path = root.to_owned();
        path.extend(components.into_iter().rev());
        path
    }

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

    fn forget(&mut self, id: Id) {
        let mut removed = vec![id];
        while let Some(id) = removed.pop() {
            if let Some(dirty) = &mut self.dirty {
                dirty.insert(id);
            }
            let entry = self.entries.remove(&id).unwrap();
            if let Some(folder) = self.folders.remove(&id) {
                removed.extend(folder.members());
            } else if let Some(links) = self.links.get_mut(&entry.object_id) {
                links.retain(|&other| other != id);
                if links.is_empty() {
                    self.links.remove(&entry.object_id);
                }
            }
        }
    }

    // Detach verified moves before dropping the old subtrees. Incoming records
    // are final observations, so duplicates do not apply a size delta twice.
    pub fn apply(&mut self, mut batch: IndexBatch, verify: impl Fn(&Self, &mut IndexedEntry)) {
        if !self.entries.is_empty() {
            // A changed directory timestamp does not invalidate child order
            // or require detaching and reattaching the whole subtree.
            batch.upserts.retain_mut(|row| {
                if traversable(row)
                    && let Some(old) = self.entries.get_mut(&row.id)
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
        }
        let mut delta = HashMap::<Id, Delta>::new();
        for &id in batch.removed_ids.iter().chain(
            batch
                .upserts
                .iter()
                .filter(|e| traversable(e))
                .map(|e| &e.id),
        ) {
            if let Some(old) = self.entries.get(&id) {
                let change = delta.entry(old.parent_id).or_default();
                if traversable(old) {
                    change.direct.folders -= 1;
                    change.descendants.add(&self.folders[&id].total, -1);
                    let parent = self.folders.get_mut(&old.parent_id).unwrap();
                    parent.children.remove(&*name(old));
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
        }
        for id in batch.removed_ids {
            self.forget(id);
        }
        for mut row in batch.upserts {
            let id = row.id;
            if let Some(dirty) = &mut self.dirty {
                dirty.insert(id);
            }
            let parent = row.parent_id;
            if traversable(&row) {
                let change = delta.entry(parent).or_default();
                change.direct.folders += 1;
                change
                    .descendants
                    .add(&self.folders.entry(id).or_default().total, 1);
                let folder = self.folders.get_mut(&parent).unwrap();
                folder.children.insert(name(&row).into_owned(), id);
                folder.order.take();
            } else {
                // A previous row in this same burst may have adjusted this
                // link already. Subtract the current contribution exactly once.
                if let Some(old) = self.entries.get(&id) {
                    delta.entry(old.parent_id).or_default().direct.file(old, -1);
                } else {
                    self.folders.get_mut(&parent).unwrap().files.insert(id);
                }
                if !row.object_id.is_empty() && !row.link && !row.may_be_placeholder {
                    if self.links.get(&row.object_id).is_some_and(|ids| {
                        ids.iter().any(|other| {
                            let alias = &self.entries[other];
                            *other != id
                                && (alias.logical_bytes, alias.modified_unix_ms)
                                    != (row.logical_bytes, row.modified_unix_ms)
                        })
                    }) {
                        verify(self, &mut row);
                    }
                    let links = if self.entries.contains_key(&id) {
                        &self.links[&row.object_id]
                    } else {
                        let group = self.links.entry(row.object_id.clone()).or_default();
                        group.push(id);
                        &*group
                    };
                    for &other in links.iter().filter(|&&other| other != id) {
                        let alias = self.entries.get_mut(&other).unwrap();
                        if alias.logical_bytes != row.logical_bytes
                            || alias.modified_unix_ms != row.modified_unix_ms
                        {
                            if let Some(dirty) = &mut self.dirty {
                                dirty.insert(other);
                            }
                            let change = &mut delta.entry(alias.parent_id).or_default().direct;
                            change.file(alias, -1);
                            alias.logical_bytes = row.logical_bytes;
                            alias.modified_unix_ms = row.modified_unix_ms;
                            change.file(alias, 1);
                        }
                    }
                }
                delta.entry(parent).or_default().direct.file(&row, 1);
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
