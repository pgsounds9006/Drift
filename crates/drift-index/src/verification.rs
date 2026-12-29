//! A saved name is evidence for identity reuse, never a search result.
//! Move one directory at a time out of the private checkpoint as the OS
//! confirms it. The store contains only observations from this walk.
use crate::{Engine, Id, Store, traversable};
use drift_core::v1::{IndexBatch, IndexedEntry};
use std::collections::HashMap;

#[derive(Default)]
struct Directory {
    members: Vec<IndexedEntry>,
    entry: Option<IndexedEntry>,
    omissions: Vec<i32>,
}

pub(super) struct Verification {
    directories: HashMap<Id, Directory>,
    batch: HashMap<Id, IndexedEntry>,
}

fn same_entry(old: &IndexedEntry, row: &IndexedEntry) -> bool {
    old.parent_id == row.parent_id
        && old.name == row.name
        && !row.object_id.is_empty()
        && old.object_id == row.object_id
        && old.kind == row.kind
        && old.link == row.link
        && old.may_be_placeholder == row.may_be_placeholder
}

impl Verification {
    pub(super) fn new(saved: IndexBatch) -> Self {
        let mut directories: HashMap<_, _> = saved
            .reports
            .into_iter()
            .map(|r| {
                (
                    r.folder_id,
                    Directory {
                        omissions: r.coverage.unwrap().omissions,
                        ..Default::default()
                    },
                )
            })
            .collect();
        for row in saved.upserts {
            directories
                .get_mut(&row.parent_id)
                .unwrap()
                .members
                .push(row);
        }
        Self {
            directories,
            batch: HashMap::new(),
        }
    }

    pub(super) fn permits(&self, row: &IndexedEntry) -> bool {
        self.batch
            .get(&row.id)
            .is_some_and(|old| same_entry(old, row))
    }

    pub(super) fn applied(&mut self, store: &mut Store) {
        let dirty = store.dirty.as_mut().unwrap();
        for (id, old) in self.batch.drain() {
            if traversable(&old) {
                // The directory's own observation can arrive in a later batch.
                self.directories.get_mut(&id).unwrap().entry = Some(old);
            } else if store.entries.get(&id) == Some(&old) {
                dirty.remove(&id);
            } else {
                dirty.insert(id);
            }
        }
    }

    pub(super) fn finish(self, store: &mut Store) {
        let dirty = store.dirty.as_mut().unwrap();
        for (id, previous) in self.directories {
            // Deleted or inaccessible parents leave their old children here.
            dirty.extend(previous.members.into_iter().map(|entry| entry.id));
            if id != 0
                && previous.entry.as_ref() == store.entries.get(&id)
                && store
                    .folders
                    .get(&id)
                    .is_some_and(|f| f.report == previous.omissions)
            {
                dirty.remove(&id);
            } else {
                dirty.insert(id);
            }
        }
    }
}

impl Engine {
    /// Offer IDs for newly observed siblings. Unmatched entries keep zero
    /// until the collector assigns fresh IDs above the saved high-water mark.
    pub fn match_saved_entries(&mut self, parent: Id, rows: &mut [IndexedEntry]) {
        let Some(previous) = &mut self.verification else {
            return;
        };
        let Some(directory) = previous.directories.get_mut(&parent) else {
            return;
        };
        let members = std::mem::take(&mut directory.members);
        let names: HashMap<_, _> = members
            .iter()
            .map(|row| (row.name.as_ref().unwrap(), row))
            .collect();
        for row in rows {
            if let Some(old) = row.name.as_ref().and_then(|name| names.get(name))
                && same_entry(old, row)
            {
                row.id = old.id;
            }
        }
        previous
            .batch
            .extend(members.into_iter().map(|old| (old.id, old)));
    }
}
