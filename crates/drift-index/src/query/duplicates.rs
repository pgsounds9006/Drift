//! Duplicate names and metadata are scoped to the visible entries in the
//! query. No content reads, and no counts for names hidden by policy.
use drift_core::v1::IndexedEntry;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Field {
    Name,
    Size,
    Modified,
}

#[derive(PartialEq, Eq, Hash)]
enum Key {
    Name(String),
    Size(Option<u64>),
    Modified(i64),
}
impl Field {
    fn key(self, row: &IndexedEntry, name: &str) -> Option<Key> {
        Some(match self {
            Self::Name => Key::Name(name.to_lowercase()),
            Self::Size if row.kind() == drift_core::v1::ItemKind::Folder => Key::Size(None),
            Self::Size => Key::Size(Some(row.logical_bytes?)),
            Self::Modified => Key::Modified(row.modified_unix_ms?),
        })
    }
}

#[derive(Default)]
pub(super) struct Duplicates {
    fields: Vec<Field>,
    // Once the second occurrence has been seen, the count no longer matters.
    repeated: HashMap<Key, bool>,
}

impl Duplicates {
    pub fn request(&mut self, field: Field) {
        if !self.fields.contains(&field) {
            self.fields.push(field);
        }
    }

    pub fn required(&self) -> bool {
        !self.fields.is_empty()
    }

    pub fn observe(&mut self, row: &IndexedEntry, name: &str) {
        for field in &self.fields {
            if let Some(key) = field.key(row, name) {
                self.repeated
                    .entry(key)
                    .and_modify(|flag| *flag = true)
                    .or_insert(false);
            }
        }
    }

    pub fn matches(&self, field: Field, row: &IndexedEntry, name: &str) -> bool {
        field
            .key(row, name)
            .and_then(|key| self.repeated.get(&key))
            .copied()
            .unwrap_or(false)
    }
}
