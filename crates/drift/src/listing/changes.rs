use std::collections::{HashMap, HashSet};

use super::*;
use drift_core::v1::{DirectoryChange, directory_change::Change};

pub(crate) struct Merged {
    pub rows: Rows,
    pub query: Option<String>,
    pub removed: HashSet<u64>,
    visible: Rows,
    next: u64,
}

// Fold successive batches by native name, keeping the fact that an old
// entry disappeared even when another write immediately follows creation.
pub(crate) fn merge(
    source: Rows,
    changes: Vec<DirectoryChange>,
    mut next: u64,
    order: DirectoryOrder,
    sorting: bool,
    query: Option<String>,
) -> Option<Merged> {
    let mut edits = HashMap::<OsString, (Option<Row>, bool)>::new();
    for change in changes {
        let change = change.change?;
        let inserted = matches!(change, Change::Inserted(_));
        match change {
            Change::Removed(name) => {
                edits.insert(platform::decode(&name)?, (None, true));
            }
            Change::Inserted(entry) | Change::Modified(entry) => {
                // Hiding an existing name retires its selection, even if another
                // change makes that name visible again in the same batch.
                if !entry.visible_in_folder() {
                    edits.insert(platform::decode(entry.name.as_ref()?)?, (None, true));
                    continue;
                }
                let row = Row::try_from(entry).ok()?;
                let edit = edits.entry(row.name.clone()).or_default();
                // The create reply and the watcher may announce the same entry.
                // Only equal, verified identities can survive a duplicate insert.
                // An explicit removal above still retires the old ordinal.
                edit.1 |= inserted
                    && row
                        .identity
                        .as_ref()
                        .is_none_or(|key| key.folder_key.is_empty() || key.entry_key.is_empty())
                    || edit
                        .0
                        .as_ref()
                        .is_some_and(|prior| prior.identity != row.identity);
                edit.0 = Some(row);
            }
        }
    }
    let mut removed = HashSet::new();
    let mut index = Vec::with_capacity(source.len());
    let mut additions = Vec::with_capacity(edits.len());
    for old in source.iter() {
        // Scans may use sparse ordinals. Include retired rows in the high-water mark.
        next = next.max(old.ordinal.checked_add(1)?);
        let Some((new, replaced)) = edits.get(&old.name) else {
            index.push(old.clone());
            continue;
        };
        if !replaced
            && new
                .as_ref()
                .is_some_and(|row| row.directory == old.directory && row.identity == old.identity)
        {
            let mut row = edits.remove(&old.name)?.0?;
            row.ordinal = old.ordinal;
            additions.push(Arc::new(row));
        } else {
            removed.insert(old.ordinal);
        }
    }
    for mut row in edits.into_values().filter_map(|(row, _)| row) {
        row.ordinal = next;
        next = next.checked_add(1)?;
        additions.push(Arc::new(row));
    }
    if sorting {
        // The old index can still be in the previous order.
        index.extend(additions);
    } else if !additions.is_empty() {
        // Only compare new and edited names. Natural comparisons are expensive
        // when a single write lands in a folder with thousands of entries.
        additions.sort_by(|a, b| order.compare(a, b));
        let mut old = index.into_iter();
        index = Vec::with_capacity(old.len() + additions.len());
        for row in additions {
            let count = old
                .as_slice()
                .partition_point(|item| order.compare(item, &row).is_lt());
            index.extend(old.by_ref().take(count));
            index.push(row);
        }
        index.extend(old);
    }
    Some(
        Merged {
            rows: Arc::new(index),
            query: None,
            removed,
            visible: Rows::default(),
            next,
        }
        .project(order, sorting, query),
    )
}

impl Merged {
    pub fn project(mut self, order: DirectoryOrder, resort: bool, query: Option<String>) -> Self {
        if resort {
            self.rows = sorted(self.rows, order);
        }
        self.visible = matching(&self.rows, query.as_deref().unwrap_or_default());
        self.query = query;
        self
    }
}

impl Listing {
    pub(crate) fn filter_query(&self) -> Option<String> {
        self.filter().map(|filter| filter.query.clone())
    }

    pub(crate) fn publish(&mut self, merged: Merged) {
        self.retire(&merged.removed);
        self.pending.next_ordinal = merged.next;
        let previous = self.selection.ordinals.len();
        self.selection.forget(&merged.removed);
        if previous != self.selection.ordinals.len() {
            self.revision += 1;
        }
        keep_position(&self.scroll, &self.rows, &merged.visible);
        if let Some(filter) = self.source.filter_mut() {
            filter.work = None;
            filter.original_selection.forget(&merged.removed);
            if !std::rc::Rc::ptr_eq(&self.scroll.0, &filter.original_scroll.0) {
                keep_position(&filter.original_scroll, &filter.source, &merged.rows);
            }
            filter.source = merged.rows;
        }
        self.show_matches(merged.visible);
    }
}

fn keep_position(scroll: &UniformListScrollHandle, before: &Rows, after: &Rows) {
    let handle = scroll.0.borrow().base_handle.clone();
    let mut offset = handle.offset();
    let top = handle.top_item();
    if offset.y < gpui_kit::px(0.)
        && let Some(item) = before.get(top)
        && let Some(rect) = handle.bounds_for_item(top)
        && let Some(new) = after.iter().position(|row| row.ordinal == item.ordinal)
    {
        offset.y += rect.size.height * (top as f32 - new as f32);
        handle.set_offset(offset);
    }
}
