//! A global order need not sort every unseen page. Each pending range
//! contains exactly the hits at those ranks, in an unspecified order.
use super::{Row, key, text};
use crate::{Engine, Id};
use drift_core::v1::{SearchError, SearchRequest, search_request::Order};
use std::{cmp::Ordering, collections::BTreeMap};

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum SortKey {
    Name([u8; 16]),
    Size(Option<u64>),
    Modified(Option<i64>),
    Location(usize),
}

pub(super) struct Hit {
    pub source: usize,
    pub id: Id,
    primary: SortKey,
}

impl Hit {
    pub fn new(source: usize, row: Row<'_>, name: &str, order: Order, location: usize) -> Self {
        let primary = match order {
            Order::Name => {
                // Most comparisons differ near the start. Keep a fixed-size
                // prefix, falling back to the complete name for every tie.
                let mut prefix = [0; 16];
                if name.is_ascii() {
                    let n = name.len().min(prefix.len());
                    prefix[..n].copy_from_slice(&name.as_bytes()[..n]);
                    prefix.make_ascii_lowercase();
                } else {
                    let name = name.to_lowercase();
                    let n = name.len().min(prefix.len());
                    prefix[..n].copy_from_slice(&name.as_bytes()[..n]);
                }
                SortKey::Name(prefix)
            }
            Order::Size => SortKey::Size(row.entry().logical_bytes),
            Order::Modified => SortKey::Modified(row.entry().modified_unix_ms),
            Order::Location => SortKey::Location(location),
        };
        Self {
            source,
            id: row.id(),
            primary,
        }
    }

    pub fn rank_location(&mut self, ranks: &[usize]) {
        if let SortKey::Location(slot) = &mut self.primary {
            *slot = ranks[*slot];
        }
    }

    fn compare(&self, other: &Self, engines: &[&Engine], descending: bool) -> Ordering {
        let primary = self.primary.cmp(&other.primary);
        if primary != Ordering::Equal {
            return if descending {
                primary.reverse()
            } else {
                primary
            };
        }
        let left = engines[self.source];
        let right = engines[other.source];
        let a = left.store.entries[&self.id].name.as_ref().unwrap();
        let b = right.store.entries[&other.id].name.as_ref().unwrap();
        let mut folded = text(a).to_lowercase().cmp(&text(b).to_lowercase());
        if descending && matches!(self.primary, SortKey::Name(_)) {
            folded = folded.reverse();
        }
        folded
            .then_with(|| key(a).cmp(&key(b)))
            .then_with(|| left.revision.scope_id.cmp(&right.revision.scope_id))
            .then_with(|| self.id.cmp(&other.id))
    }
}

#[derive(Default)]
pub(super) struct Ranked {
    hits: Vec<Hit>,
    pending: BTreeMap<usize, usize>,
}

impl Ranked {
    pub fn new(hits: Vec<Hit>) -> Self {
        Self {
            pending: BTreeMap::from([(0, hits.len())]),
            hits,
        }
    }

    pub fn len(&self) -> usize {
        self.hits.len()
    }

    pub fn page(
        &mut self,
        request: &SearchRequest,
        engines: &[&Engine],
        active: &impl Fn() -> bool,
    ) -> Result<&[Hit], SearchError> {
        let from = request.offset as usize;
        if from > self.hits.len() {
            return Err(SearchError::InvalidResult);
        }
        let to = from
            .saturating_add(request.limit as usize)
            .min(self.hits.len());
        let cmp = |a: &Hit, b: &Hit| a.compare(b, engines, request.descending);
        // Split at medians rather than at successive page offsets. Scrolling
        // through the whole result remains O(n log n) even with tiny pages.
        while let Some((&start, &end)) = self.pending.range(..to).next_back() {
            if end <= from {
                break;
            }
            if !active() {
                return Err(SearchError::Expired);
            }
            let slice = &mut self.hits[start..end];
            if slice.len() <= 1024 {
                slice.sort_unstable_by(cmp);
                self.pending.remove(&start);
            } else {
                let half = slice.len() / 2;
                slice.select_nth_unstable_by(half, cmp);
                self.pending.insert(start, start + half);
                self.pending.insert(start + half, end);
            }
        }
        Ok(&self.hits[from..to])
    }
}
