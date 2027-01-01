//! One mapping for rendering, cursor movement, range selection and rename.
//! Local sorting moves rows without changing their ordinals. A paged query
//! assigns ordinals by position, including pages that have not arrived yet.
use super::{Listing, ListingSource, Row};
use std::{ops::Range, sync::Arc};

pub(crate) enum RowOrder<'a> {
    Local(&'a [Arc<Row>]),
    Indexed(usize),
}

impl Listing {
    pub(crate) fn row_order(&self) -> RowOrder<'_> {
        match &self.source {
            ListingSource::Directory { .. }
            | ListingSource::Collection { .. }
            | ListingSource::History
            | ListingSource::Trash(_)
            | ListingSource::Analysis(_) => RowOrder::Local(&self.rows),
            ListingSource::Search(search) => RowOrder::Indexed(search.total().unwrap_or(0)),
        }
    }
}

impl RowOrder<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Local(rows) => rows.len(),
            Self::Indexed(len) => *len,
        }
    }

    pub(crate) fn position(&self, ordinal: u64) -> Option<usize> {
        match self {
            Self::Local(rows) => rows.iter().position(|row| row.ordinal == ordinal),
            Self::Indexed(len) => (ordinal < *len as u64).then_some(ordinal as usize),
        }
    }

    pub(super) fn ordinal(&self, index: usize) -> u64 {
        debug_assert!(index < self.len());
        match self {
            Self::Local(rows) => rows[index].ordinal,
            Self::Indexed(_) => index as u64,
        }
    }

    pub(crate) fn ordinals(&self, range: Range<usize>) -> Vec<u64> {
        range.map(|index| self.ordinal(index)).collect()
    }
}
