//! Folder observations. Keep the listing's native metadata immutable.
//! Sorting takes one snapshot, rendering uses the most recent matching value.
mod cache;
use super::{Column, Row, Sort};
use crate::{
    localization::{Message, text},
    platform,
};
pub(crate) use cache::SizeCache;
use drift_core::v1::{
    EntryIdentity, FolderMeasurement, IndexCoverage, IndexOmission, index_coverage::Freshness,
};
use sha2::{Digest, Sha256};
use std::{cmp::Ordering, collections::HashMap, path::Path, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MeasuredSize {
    pub bytes: u64,
    pub observed_ms: i64,
    pub status: SizeStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SizeStatus {
    freshness: Freshness,
    unread: bool,
    denied: bool,
}

impl From<&IndexCoverage> for SizeStatus {
    fn from(coverage: &IndexCoverage) -> Self {
        Self {
            freshness: coverage.freshness(),
            unread: !coverage.omissions.is_empty(),
            denied: coverage
                .omissions
                .contains(&(IndexOmission::AccessDenied as i32)),
        }
    }
}

impl SizeStatus {
    pub fn amount(self, bytes: u64) -> Option<u64> {
        (bytes > 0 || self.confirmed()).then_some(bytes)
    }

    pub fn label(self, bytes: u64, locale: super::Locale) -> gpui_kit::SharedString {
        match self.amount(bytes) {
            None => "—".into(),
            Some(bytes) if self.confirmed() => super::size_label(bytes, locale),
            Some(bytes) => format!("≈{}", super::size_label(bytes, locale)).into(),
        }
    }

    pub fn access_denied(self) -> bool {
        self.denied
    }

    pub fn confirmed(self) -> bool {
        !self.unread && self.freshness == Freshness::Current
    }

    pub fn warnings(self) -> impl Iterator<Item = Message> {
        let missing = self.unread.then_some(if self.denied {
            text::ANALYSIS_DENIED
        } else {
            text::ANALYSIS_UNREAD
        });
        let freshness = match self.freshness {
            Freshness::Current => None,
            Freshness::Pending => Some(text::ANALYSIS_CHANGED),
            _ => Some(text::ANALYSIS_UNVERIFIED),
        };
        [missing, freshness].into_iter().flatten()
    }
}

impl MeasuredSize {
    pub fn amount(self) -> Option<u64> {
        self.status.amount(self.bytes)
    }

    // The disk snapshot can arrive after a new scan or another window's save.
    fn priority(self) -> (bool, i64) {
        (self.status.confirmed(), self.observed_ms)
    }
}

pub(super) type Key = [u8; 32];
type Entries = HashMap<Key, MeasuredSize>;

fn identity_key(id: &EntryIdentity) -> Key {
    Sha256::new()
        .chain_update((id.folder_key.len() as u64).to_le_bytes())
        .chain_update(&id.folder_key)
        .chain_update(&id.entry_key)
        .finalize()
        .into()
}

fn parent_key(parent: &[u8]) -> Key {
    Sha256::digest(parent).into()
}

#[derive(Clone, Default)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct FolderSizes(HashMap<Key, Arc<Entries>>);

impl FolderSizes {
    pub fn from_measurements(samples: impl IntoIterator<Item = FolderMeasurement>) -> Self {
        let mut grouped = Self::default();
        for sample in samples {
            let Some(coverage) = sample
                .coverage
                .as_ref()
                .filter(|_| sample.observed_unix_ms > 0)
            else {
                continue;
            };
            let Some(parent) = sample.parent.as_ref().and_then(platform::decode) else {
                continue;
            };
            let key = platform::path_key(Path::new(&parent));
            let Some(identity) = sample
                .identity
                .filter(|id| !id.folder_key.is_empty() && !id.entry_key.is_empty())
            else {
                continue;
            };
            if !key.is_empty() {
                Arc::make_mut(grouped.0.entry(parent_key(&key)).or_default()).insert(
                    identity_key(&identity),
                    MeasuredSize {
                        bytes: sample.logical_bytes,
                        observed_ms: sample.observed_unix_ms,
                        status: SizeStatus::from(coverage),
                    },
                );
            }
        }
        grouped
    }

    pub fn merge(&mut self, mut incoming: Self) {
        use std::collections::hash_map::Entry;
        if self.0.is_empty() {
            *self = incoming;
            return;
        }
        // A late disk restore can be much larger than the first live batch.
        if incoming.0.len() > self.0.len() {
            std::mem::swap(self, &mut incoming);
        }
        for (key, entries) in incoming.0 {
            match self.0.entry(key) {
                Entry::Vacant(slot) => {
                    slot.insert(entries);
                }
                Entry::Occupied(mut slot) => {
                    let previous = Arc::make_mut(slot.get_mut());
                    for (identity, sample) in Arc::unwrap_or_clone(entries) {
                        if previous
                            .get(&identity)
                            .is_some_and(|v| v.priority() > sample.priority())
                        {
                            continue;
                        }
                        previous.insert(identity, sample);
                    }
                }
            }
        }
    }

    pub fn for_parent(&self, parent: &[u8]) -> Sizes {
        if self.0.is_empty() || parent.is_empty() {
            return Sizes::default();
        }
        Sizes {
            manual: self.0.get(&parent_key(parent)).cloned(),
            ..Sizes::default()
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Sizes {
    manual: Option<Arc<Entries>>,
    indexed: Option<Arc<HashMap<Key, u64>>>,
    indexed_at: i64,
}

impl Sizes {
    // Compare on the reader's executor, not during a frame. A new observation
    // time updates the tooltip but doesn't replace the sort input.
    pub fn updated_index(&self, totals: crate::index::analysis::usage::Totals) -> Self {
        if totals.entries.is_empty() || totals.observed_ms <= 0 {
            return Self::default();
        }
        let entries = totals
            .entries
            .into_iter()
            .map(|(identity, bytes)| (identity_key(&identity), bytes))
            .collect();
        let amounts = match &self.indexed {
            Some(previous) if **previous == entries => previous.clone(),
            _ => Arc::new(entries),
        };
        Self {
            manual: None,
            indexed: Some(amounts),
            indexed_at: totals.observed_ms,
        }
    }

    pub fn same_indexed_amounts(&self, other: &Self) -> bool {
        same_map(&self.indexed, &other.indexed)
    }

    pub fn get(&self, row: &Row) -> Option<MeasuredSize> {
        if !row.directory || self.is_empty() {
            return None;
        }
        let identity = row.identity.as_deref()?;
        let key = row
            .size_identity
            .get_or_init(|| Box::new(identity_key(identity)));
        if let Some(bytes) = self
            .indexed
            .as_ref()
            .and_then(|entries| entries.get(key.as_ref()))
        {
            return Some(MeasuredSize {
                bytes: *bytes,
                observed_ms: self.indexed_at,
                status: SizeStatus {
                    freshness: Freshness::Current,
                    unread: false,
                    denied: false,
                },
            });
        }
        self.manual.as_ref()?.get(key.as_ref()).copied()
    }
    pub fn is_empty(&self) -> bool {
        self.manual.is_none() && self.indexed.is_none()
    }
}

#[derive(Clone, Default)]
pub(crate) struct DirectoryOrder {
    pub sort: Sort,
    pub sizes: Sizes,
}

impl super::Listing {
    pub(crate) fn sizes(&self, manual: &FolderSizes) -> Sizes {
        let mut sizes = manual.for_parent(&self.folder_key);
        sizes.indexed = self.indexed_sizes.indexed.clone();
        sizes.indexed_at = self.indexed_sizes.indexed_at;
        sizes
    }

    pub(crate) fn directory_order(&self) -> DirectoryOrder {
        DirectoryOrder {
            sort: self.sort,
            sizes: self.size_order.clone(),
        }
    }

    // Each sort and its incoming directory batches use one immutable size snapshot.
    pub(crate) fn capture_sizes(&mut self, sizes: &FolderSizes) {
        self.size_order = if self.sort.column == Column::Size {
            self.sizes(sizes)
        } else {
            Sizes::default()
        };
    }
}

impl From<Sort> for DirectoryOrder {
    fn from(sort: Sort) -> Self {
        Self {
            sort,
            sizes: Sizes::default(),
        }
    }
}

fn same_map<T>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl DirectoryOrder {
    pub fn matches(&self, other: &Self) -> bool {
        self.sort == other.sort
            && self.sizes.same_indexed_amounts(&other.sizes)
            && same_map(&self.sizes.manual, &other.sizes.manual)
    }

    pub(super) fn compare(&self, a: &Row, b: &Row) -> Ordering {
        if self.sort.column == Column::Size && a.directory && b.directory && !self.sizes.is_empty()
        {
            // Unknown sizes are last in either direction. Zero is a measurement.
            let amount = |row| self.sizes.get(row).and_then(MeasuredSize::amount);
            return match (amount(a), amount(b)) {
                (Some(left), Some(right)) => {
                    let order = left.cmp(&right);
                    (if self.sort.descending {
                        order.reverse()
                    } else {
                        order
                    })
                    .then_with(|| self.sort.compare(a, b))
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => self.sort.compare(a, b),
            };
        }
        self.sort.compare(a, b)
    }
}
