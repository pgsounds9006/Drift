mod registered;

use super::{Id, LocalIndex, Progress, Reader, name};
use crate::{filesystem, platform};
use drift_core::v1::{
    DirectoryError, IndexBatch, IndexFolderReport, IndexOmission, IndexedEntry,
    index_coverage::Freshness, index_event::Update,
};
use drift_index::{NameFilter, linked, traversable};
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
        self.walk(dirs, false)
    }

    pub(super) fn walk(
        &mut self,
        dirs: HashSet<PathBuf>,
        verify_tree: bool,
    ) -> Result<(), DirectoryError> {
        let mut roots = HashMap::new();
        for changed in &dirs {
            if !self.recursive {
                roots.insert(0, self.root.clone());
                break;
            }
            let mut path = changed.as_path();
            while let Ok(relative) = path.strip_prefix(&self.root) {
                if let Some(id) = self.folder_id(relative) {
                    roots.insert(id, self.path(id));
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
                ancestor = self.engine.entry(ancestor).unwrap().parent_id;
            }
            if ancestor != 0 {
                continue;
            }
            let expected = self.engine.entry(id).map(|e| e.object_id.clone());
            let start = batch.removed_ids.len();
            if let Some(stamp) =
                self.observe(&path, id, expected.as_deref(), &mut batch, verify_tree)?
                && id != 0
                && self.engine.entry(id).unwrap().modified_unix_ms != Some(stamp)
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
                let row = self.engine.entry(id).unwrap();
                (traversable(row) && !row.object_id.is_empty()).then_some((&row.object_id, id))
            })
            .collect();
        let mut moved = HashSet::new();
        for (at, row) in batch.upserts.iter_mut().enumerate() {
            if let Some(stamp) = modified.remove(&row.id) {
                row.modified_unix_ms = Some(stamp);
            }
            if !traversable(row) || (!verify_tree && self.engine.entry(row.id).is_some()) {
                continue;
            }
            if !self.recursive {
                batch
                    .reports
                    .push(Self::report(row.id, vec![IndexOmission::Excluded.into()]));
                continue;
            }
            let path = self.path(row.parent_id).join(name(row));
            if !verify_tree
                && let Some(&previous) = old.get(&row.object_id)
                && self.excluded.is_empty()
                && {
                    let from = self.path(previous);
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
            let mut row = self.engine.entry(id).unwrap().clone();
            row.modified_unix_ms = Some(stamp);
            batch.upserts.push(row);
        }
        while let Some((at, path)) = pending.pop() {
            let start = batch.upserts.len();
            let row = &batch.upserts[at];
            let (id, object) = (row.id, row.object_id.clone());
            if let Some(stamp) = self.observe(&path, id, Some(&object), &mut batch, verify_tree)? {
                batch.upserts[at].modified_unix_ms = Some(stamp);
            }
            for (i, child) in batch.upserts[start..].iter().enumerate() {
                if traversable(child) {
                    pending.push((start + i, path.join(name(child))));
                }
            }
        }
        if self.engine.freshness() != Freshness::Current
            && !batch.reports.iter().any(|report| report.folder_id == 0)
        {
            batch
                .reports
                .push(self.engine.root_report(Freshness::Current));
        }
        self.confirm_aliases(&mut batch)?;
        self.publish(Update::Batch(batch))
    }

    // Windows may report a stale size for one name of a hard-linked file.
    // Resolve conflicts while observing, before the event becomes replayable.
    fn confirm_aliases(&self, batch: &mut IndexBatch) -> Result<(), DirectoryError> {
        let mut seen = HashMap::new();
        let mut conflicts = HashSet::new();
        for (at, row) in batch.upserts.iter().enumerate().filter(|(_, e)| linked(e)) {
            let pair = (row.logical_bytes, row.modified_unix_ms);
            if seen
                .insert(&row.object_id, pair)
                .is_some_and(|previous| previous != pair)
                || self.engine.aliases(&row.object_id).any(|other| {
                    other.id != row.id && (other.logical_bytes, other.modified_unix_ms) != pair
                })
            {
                conflicts.insert(at);
            }
        }
        if conflicts.is_empty() {
            return Ok(());
        }
        drop(seen);
        let parents: HashMap<_, _> = batch
            .upserts
            .iter()
            .filter(|e| traversable(e))
            .map(|e| (e.id, e))
            .collect();
        let mut verified = HashMap::new();
        for at in conflicts {
            let row = &batch.upserts[at];
            if verified.contains_key(&row.object_id) {
                continue;
            }
            let mut parts = vec![name(row)];
            let mut parent = row.parent_id;
            while let Some(folder) = parents.get(&parent) {
                if parts.len() > parents.len() {
                    return Err(DirectoryError::Io);
                }
                parts.push(name(folder));
                parent = folder.parent_id;
            }
            let mut path = self.path(parent);
            path.extend(parts.into_iter().rev());
            let metadata =
                platform::index::file_metadata(&path, &row.object_id).ok_or(DirectoryError::Io)?;
            verified.insert(row.object_id.clone(), metadata);
        }
        for row in batch.upserts.iter_mut().filter(|e| linked(e)) {
            if let Some(&(size, modified)) = verified.get(&row.object_id) {
                row.logical_bytes = Some(size);
                row.modified_unix_ms = Some(modified);
            }
        }
        Ok(())
    }

    fn observe(
        &mut self,
        path: &Path,
        id: Id,
        expected: Option<&[u8]>,
        batch: &mut IndexBatch,
        verify_tree: bool,
    ) -> Result<Option<i64>, DirectoryError> {
        let mut previous: HashMap<_, _> = self
            .engine
            .members(id)
            .map(|child| (child.name.as_ref().unwrap(), child))
            .collect();
        let listing = DirectoryRead {
            reader: &mut self.reader,
            filters: &self.filters,
            excluded: &self.excluded,
            progress: self.progress.as_deref(),
        }
        .list(path, id, expected)?;
        for mut row in listing.entries {
            let component = row.name.as_ref().unwrap();
            let same = previous.get(component).copied().filter(|old| {
                !row.object_id.is_empty()
                    && old.object_id == row.object_id
                    && old.kind == row.kind
                    && old.link == row.link
                    && old.may_be_placeholder == row.may_be_placeholder
            });
            if same.is_some() {
                previous.remove(component);
            }
            row.id = match same {
                Some(old) => old.id,
                None => self
                    .engine
                    .next_entry_id()
                    .checked_add(batch.upserts.len() as u64)
                    .ok_or(DirectoryError::Io)?,
            };
            if (verify_tree && traversable(&row)) || same != Some(&row) {
                batch.upserts.push(row);
            }
        }
        batch
            .removed_ids
            .extend(previous.into_values().map(|row| row.id));
        batch.reports.push(listing.report);
        Ok(listing.modified)
    }
}

// A reader owns only its directory buffer. The collector assigns entry IDs
// and updates the tree, regardless of how many readers list its children.
struct DirectoryRead<'a> {
    reader: &'a mut Reader,
    filters: &'a [NameFilter],
    excluded: &'a HashSet<Vec<u8>>,
    progress: Option<&'a Progress>,
}

struct Listing {
    entries: Vec<IndexedEntry>,
    report: IndexFolderReport,
    modified: Option<i64>,
}

impl DirectoryRead<'_> {
    fn list(
        &mut self,
        path: &Path,
        id: Id,
        expected: Option<&[u8]>,
    ) -> Result<Listing, DirectoryError> {
        if let Some(progress) = &self.progress {
            progress.check()?;
        }
        let check_paths = !self.excluded.is_empty() && {
            let parent = platform::path_key(path);
            self.excluded.iter().any(|key| key.starts_with(&parent))
        };
        let mut rows = Vec::new();
        // Coverage keeps one reason per folder. Count individual observations
        // before coalescing, without locking shared progress per entry.
        let mut skipped = 0;
        let mut unverified = 0;
        let mut placeholders = 0;
        let mut unknown_size = 0;
        let mut modified = None;
        let read = (|| -> io::Result<()> {
            let (stamp, entries) = self.reader.directory(path, expected)?;
            modified = Some(stamp);
            for (at, row) in entries.enumerate() {
                if at.is_multiple_of(1024)
                    && self.progress.as_ref().is_some_and(|p| p.check().is_err())
                {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let mut row = row?;
                let excluded = check_paths
                    && self
                        .excluded
                        .contains(&platform::path_key(&path.join(name(&row))));
                let allowed = self.filters.iter().try_fold(!excluded, |keep, rule| {
                    if keep { rule.allows(&row) } else { Ok(false) }
                });
                match allowed {
                    Ok(true) => {}
                    Ok(false) => {
                        skipped += 1;
                        continue;
                    }
                    // A name we cannot compare is an unverified omission,
                    // not an intentional exclusion by the user.
                    Err(_) => {
                        unverified += 1;
                        continue;
                    }
                }
                if row.may_be_placeholder {
                    placeholders += 1;
                } else if !row.link && row.logical_bytes.is_none() && !traversable(&row) {
                    unknown_size += 1;
                }
                row.parent_id = id;
                rows.push(row);
            }
            Ok(())
        })();
        if let Some(progress) = self.progress {
            progress.check()?;
            progress.diagnostics.observe(
                id,
                [
                    (IndexOmission::Excluded, skipped),
                    (IndexOmission::Unavailable, unverified + placeholders),
                    (IndexOmission::SizeUnknown, unknown_size),
                ],
                path,
                read.as_ref().err(),
            );
            progress
                .seen
                .fetch_add(rows.len(), std::sync::atomic::Ordering::Relaxed);
        }
        let mut omissions = Vec::new();
        if skipped != 0 {
            omissions.push(IndexOmission::Excluded.into());
        }
        if unverified != 0 {
            omissions.push(IndexOmission::Unavailable.into());
        }
        if let Err(error) = read {
            if id == 0 {
                return Err(filesystem::classify(error));
            }
            omissions.push(omission(&error).into());
        }
        Ok(Listing {
            entries: rows,
            report: LocalIndex::report(id, omissions),
            modified,
        })
    }
}
