//! The listing owns ordinals. This module alone binds them to native hits,
//! including hits whose page has left the viewport.
use super::{Hit, PAGE, Search, SearchRow, SearchStart};
use drift_core::v1::{EntrySelection, SelectionUnavailableReason};
use std::collections::{BTreeMap, HashMap};

// Presentation metadata is deliberately excluded from Hit equality.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct HitIdentity {
    item: Hit,
    object: Vec<u8>,
}

impl SearchRow {
    fn matches_selection(&self, selected: &HitIdentity) -> bool {
        self.item == selected.item && self.object == selected.object
    }

    pub(crate) fn identity(&self) -> HitIdentity {
        HitIdentity {
            item: self.item.clone(),
            object: self.object.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Selection {
    resolved: BTreeMap<usize, HitIdentity>,
    pending: Option<usize>,
    restore: Option<SortSelection>,
}

impl Selection {
    pub(super) fn restart(&mut self, entries: &EntrySelection, reason: &SearchStart) -> Self {
        let restore = match reason {
            SearchStart::Sort(_) => SortSelection::capture(self, entries),
            SearchStart::Observation => SortSelection::capture(self, entries)
                .filter(|s| s.wanted.keys().all(|hit| !hit.object.is_empty())),
            _ => None,
        };
        Self {
            restore,
            ..Self::default()
        }
    }

    pub(super) fn pending(&self) -> Option<usize> {
        self.pending
    }

    pub(super) fn stop_restoring(&mut self) {
        self.restore = None;
    }

    pub(super) fn observe(&mut self, start: usize, rows: &[SearchRow], total: usize) -> bool {
        if let Some(restore) = &mut self.restore
            && !restore.observe(start, rows, total)
        {
            self.restore = None;
        }
        changed_page(&self.resolved, start, rows)
    }

    pub(super) fn restored(&mut self, request_id: u64) -> Option<EntrySelection> {
        let pending = self.restore.as_ref()?;
        if pending.found.len() != pending.wanted.len() {
            return None;
        }
        let pending = self.restore.take()?;
        let ordinal = |hit: HitIdentity| {
            pending
                .wanted
                .get(&hit)
                .copied()
                .flatten()
                .map(|i| i as u64)
        };
        self.resolved = pending.found;
        Some(EntrySelection {
            request_id,
            ordinals: self.resolved.keys().map(|&i| i as u64).collect(),
            anchor: pending.anchor.and_then(ordinal),
            cursor: pending.cursor.and_then(ordinal),
        })
    }
}

// Reordering is a new index query. Only pages requested by the viewport
// participate, and no partial set of matches is exposed to file commands.
struct SortSelection {
    wanted: HashMap<HitIdentity, Option<usize>>,
    found: BTreeMap<usize, HitIdentity>,
    anchor: Option<HitIdentity>,
    cursor: Option<HitIdentity>,
}

impl SortSelection {
    fn capture(selection: &mut Selection, entries: &EntrySelection) -> Option<Self> {
        if let Some(mut pending) = selection.restore.take() {
            pending.found.clear();
            pending.wanted.values_mut().for_each(|index| *index = None);
            return Some(pending);
        }
        if selection.resolved.is_empty()
            || selection.resolved.len() != entries.ordinals.len()
            || selection.pending.is_some()
        {
            return None;
        }
        let at = |i: u64| selection.resolved.get(&(i as usize)).cloned();
        let anchor = entries.anchor.and_then(at);
        let cursor = entries.cursor.and_then(at);
        let wanted: HashMap<_, _> = std::mem::take(&mut selection.resolved)
            .into_values()
            .map(|hit| (hit, None))
            .collect();
        (wanted.len() == entries.ordinals.len()).then(|| Self {
            wanted,
            found: BTreeMap::new(),
            anchor,
            cursor,
        })
    }

    fn observe(&mut self, start: usize, rows: &[SearchRow], total: usize) -> bool {
        if total < self.wanted.len() || changed_page(&self.found, start, rows) {
            return false;
        }
        for (offset, row) in rows.iter().enumerate() {
            let key = row.identity();
            let Some(index) = self.wanted.get_mut(&key) else {
                continue;
            };
            let next = start + offset;
            if index.is_some_and(|old| old != next) {
                return false;
            }
            *index = Some(next);
            self.found.insert(next, key);
        }
        total > PAGE || self.found.len() == self.wanted.len()
    }
}

fn changed_page(selected: &BTreeMap<usize, HitIdentity>, start: usize, rows: &[SearchRow]) -> bool {
    selected.range(start..start + PAGE).any(|(&i, item)| {
        rows.get(i - start)
            .is_none_or(|row| !row.matches_selection(item))
    })
}

impl Search {
    fn selection_status(&self) -> Result<(), SelectionUnavailableReason> {
        let Some(index) = self.selection.pending else {
            return Ok(());
        };
        Err(if self.pages.failed_at(index) {
            SelectionUnavailableReason::Unresolved
        } else {
            SelectionUnavailableReason::Pending
        })
    }

    // A selection can outlive an evicted page. Supply metadata only if the
    // cached row still belongs to this hit, without scheduling any reads.
    pub(crate) fn selected_rows(
        &self,
    ) -> Result<
        impl ExactSizeIterator<Item = (&Hit, Option<&crate::listing::Row>)>,
        SelectionUnavailableReason,
    > {
        self.selection_status()?;
        Ok(self.selection.resolved.iter().map(|(&index, selected)| {
            let row = self
                .hit(index)
                .filter(|row| row.matches_selection(selected));
            (&selected.item, row.map(|r| r.file.as_ref()))
        }))
    }

    fn selected_hits(&self) -> Option<impl Iterator<Item = &Hit>> {
        if self.selection.resolved.is_empty() || self.selection.pending.is_some() {
            return None;
        }
        Some(self.selection.resolved.values().map(|key| &key.item))
    }

    pub(crate) fn single_hit(&self) -> Option<&Hit> {
        self.selection_status().ok()?;
        if self.selection.resolved.len() != 1 {
            return None;
        }
        self.selection.resolved.values().next().map(|key| &key.item)
    }

    pub fn selected_targets(&self) -> Option<Vec<drift_core::v1::ItemTarget>> {
        Some(
            self.selected_hits()?
                .map(|hit| crate::filesystem::item_target(&hit.path, hit.directory))
                .collect(),
        )
    }

    pub(crate) fn drag_items(
        &self,
        index: usize,
        pressed: &HitIdentity,
        selection: &drift_core::v1::EntrySelection,
    ) -> Option<Vec<drift_core::v1::ItemTarget>> {
        if !self.hit(index)?.matches_selection(pressed) {
            return None;
        }
        match selection.ordinals.as_slice() {
            [only] if *only == index as u64 => Some(vec![crate::filesystem::item_target(
                &pressed.item.path,
                pressed.item.directory,
            )]),
            // Selected search hits may outlive their page. Never substitute a
            // different group of cached hits for the captured selection.
            ids if self
                .selection
                .resolved
                .keys()
                .map(|&index| index as u64)
                .eq(ids.iter().copied()) =>
            {
                self.selected_targets()
            }
            _ => None,
        }
    }

    // The list owns membership. Retain resolved paths across page eviction,
    // and never execute an action with a partially resolved selection.
    pub(crate) fn resolve_selection(&mut self, selection: &EntrySelection) {
        self.selection.restore = None;
        if selection.ordinals.is_empty() {
            self.selection.resolved.clear();
        } else {
            self.selection
                .resolved
                .retain(|&index, _| selection.contains(index as u64));
        }
        self.resolve_from(selection, 0);
    }

    // Ordinals are sorted. When a page arrives, skip the already resolved
    // prefix instead of rescanning the entire selection for every page.
    pub(super) fn resolve_from(&mut self, selection: &EntrySelection, first: usize) {
        self.revision += 1;
        self.selection.pending = None;
        let start = selection.ordinals.partition_point(|&id| id < first as u64);
        for &ordinal in &selection.ordinals[start..] {
            let index = ordinal as usize;
            if self.selection.resolved.contains_key(&index) {
                continue;
            }
            if let Some(hit) = self.hit(index) {
                self.selection.resolved.insert(index, hit.identity());
            } else {
                self.selection.pending = Some(index);
                break;
            }
        }
    }
}
