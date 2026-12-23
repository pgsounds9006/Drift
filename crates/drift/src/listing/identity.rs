//! A scan may be in flight while the previous snapshot is still visible.
//! The session and query provider allocate numbers independently. Keep the
//! namespace until a request or selection crosses the protobuf boundary.
use super::Listing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScanId(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SnapshotId {
    #[default]
    Empty,
    Scan(ScanId),
    Query(u64),
}

impl SnapshotId {
    pub(crate) fn sequence(self) -> u64 {
        match self {
            Self::Empty => 0,
            Self::Scan(id) => id.0,
            Self::Query(id) => id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TabId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ListingOrigin {
    tab: TabId,
    snapshot: SnapshotId,
}

impl ListingOrigin {
    pub(crate) fn new(tab: u64, snapshot: SnapshotId) -> Self {
        Self {
            tab: TabId(tab),
            snapshot,
        }
    }
    pub(crate) fn tab(self) -> u64 {
        self.tab.0
    }
    pub(crate) fn snapshot(self) -> SnapshotId {
        self.snapshot
    }
}

impl Listing {
    pub(crate) fn showing_current_scan(&self) -> bool {
        self.scan_id
            .is_some_and(|id| self.displayed == SnapshotId::Scan(id))
    }
}
