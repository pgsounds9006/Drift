//! A scan may be in flight while the previous snapshot is still visible.
//! The session and query provider allocate numbers independently. Keep the
//! namespace until a request or selection crosses the protobuf boundary.
use super::{Explorer, Listing};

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
    pub(crate) fn tab(self) -> u64 {
        self.tab.0
    }
    pub(crate) fn snapshot(self) -> SnapshotId {
        self.snapshot
    }
}

impl Explorer {
    pub(crate) fn listing_at_mut(&mut self, origin: ListingOrigin) -> Option<&mut Listing> {
        self.listings
            .get_mut(&origin.tab())
            .filter(|listing| listing.displayed == origin.snapshot())
    }

    pub(crate) fn listing_origin(&self) -> ListingOrigin {
        ListingOrigin {
            tab: TabId(self.session.active_tab_id),
            snapshot: self.active().displayed,
        }
    }
}

impl Listing {
    pub(crate) fn showing_current_scan(&self) -> bool {
        self.scan_id
            .is_some_and(|id| self.displayed == SnapshotId::Scan(id))
    }
}
