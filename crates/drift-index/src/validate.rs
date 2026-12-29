//! Validate the final graph, including moves, before touching aggregates.
//! Only changed directories and their ancestor chains need inspection.
use crate::{Engine, Phase, linked, traversable};
use drift_core::v1::{
    IndexBatch, IndexCoverage, IndexFolderReport, IndexOmission, ItemKind,
    index_apply_result::Rejection::{self, *},
    index_coverage::Freshness,
};
use std::collections::{HashMap, HashSet};

impl Engine {
    pub(crate) fn validate(&self, batch: &mut IndexBatch) -> Result<u64, Rejection> {
        let old = &self.store;
        let removed: HashSet<_> = batch.removed_ids.iter().copied().collect();
        if removed.len() != batch.removed_ids.len()
            || removed.iter().any(|id| !old.entries.contains_key(id))
        {
            return Err(InvalidTree);
        }
        let mut next = self.next_id;
        let mut changed = HashMap::with_capacity(batch.upserts.len());
        let mut names = HashSet::with_capacity(batch.upserts.len());
        let mut objects = HashMap::with_capacity(batch.upserts.len());
        let mut parents = HashSet::new();
        let mut renamed = HashSet::new();
        for row in &batch.upserts {
            let id = row.id;
            let name = row.name.as_ref().filter(|s| s.valid()).ok_or(InvalidTree)?;
            if id == 0
                || removed.contains(&id)
                || changed.insert(id, row).is_some()
                || !names.insert((row.parent_id, name))
                || !matches!(row.kind(), ItemKind::File | ItemKind::Folder)
                || (row.logical_bytes.is_some()
                    && (row.kind() != ItemKind::File || row.link || row.may_be_placeholder))
            {
                return Err(InvalidTree);
            }
            if let Some(prev) = old.entries.get(&id) {
                if prev.name != row.name || prev.parent_id != row.parent_id {
                    renamed.insert(row.parent_id);
                }
                if (
                    prev.kind,
                    &prev.object_id,
                    prev.link,
                    prev.may_be_placeholder,
                ) != (row.kind, &row.object_id, row.link, row.may_be_placeholder)
                {
                    return Err(InvalidTree);
                }
            } else if id < self.next_id
                && !self
                    .verification
                    .as_ref()
                    .is_some_and(|saved| saved.permits(row))
            {
                return Err(InvalidTree);
            }
            if !old.entries.contains_key(&id) && old.folders.contains_key(&row.parent_id) {
                renamed.insert(row.parent_id);
            }
            next = next.max(id.checked_add(1).ok_or(InvalidTree)?);
            parents.insert(row.parent_id);
            let pair = (row.logical_bytes, row.modified_unix_ms);
            if linked(row)
                && objects
                    .insert(&row.object_id, row)
                    .is_some_and(|prev| (prev.logical_bytes, prev.modified_unix_ms) != pair)
            {
                return Err(ConflictingMetadata);
            }
        }
        for parent in &renamed {
            if let Some(folder) = old.folders.get(parent) {
                for id in folder.members() {
                    if !removed.contains(&id)
                        && !changed.contains_key(&id)
                        && names.contains(&(*parent, old.entries[&id].name.as_ref().unwrap()))
                    {
                        return Err(InvalidTree);
                    }
                }
            }
        }
        let mut reports = HashSet::new();
        for report in &mut batch.reports {
            let coverage = report.coverage.as_mut().ok_or(InvalidEvent)?;
            if !reports.insert(report.folder_id)
                || coverage.freshness() == Freshness::Unspecified
                || coverage.omissions.iter().any(|&n| {
                    !IndexOmission::try_from(n).is_ok_and(|v| v != IndexOmission::Unspecified)
                })
            {
                return Err(InvalidEvent);
            }
            coverage.omissions.sort_unstable();
            coverage.omissions.dedup();
            parents.insert(report.folder_id);
        }

        // Follow the final parents, never the order of upserts. Cache the
        // proven chains and use an iterative walk for arbitrarily deep trees.
        let mut rooted = HashSet::from([0]);
        let mut path = HashSet::new();
        for mut id in parents {
            while !rooted.contains(&id) {
                if !path.insert(id) || removed.contains(&id) {
                    return Err(InvalidTree);
                }
                let row = changed
                    .get(&id)
                    .copied()
                    .or_else(|| old.entries.get(&id))
                    .filter(|e| traversable(e))
                    .ok_or(InvalidTree)?;
                id = row.parent_id;
            }
            rooted.extend(path.drain());
        }
        // Lack of an explicit direct report cannot certify an empty folder.
        let new_root = (self.phase == Phase::AwaitingBatch).then_some(0);
        let new_folders = batch
            .upserts
            .iter()
            .filter(|e| traversable(e) && !old.folders.contains_key(&e.id))
            .map(|e| e.id);
        for id in new_root.into_iter().chain(new_folders) {
            if !reports.contains(&id) {
                batch.reports.push(IndexFolderReport {
                    folder_id: id,
                    coverage: Some(IndexCoverage {
                        freshness: self.freshness.into(),
                        omissions: vec![IndexOmission::Scanning.into()],
                    }),
                });
            }
        }
        Ok(next)
    }
}
