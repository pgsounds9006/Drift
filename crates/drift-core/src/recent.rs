//! Order is determined by the navigation gesture, not the first directory reply.
use crate::v1::{FolderVisit, RecentFolders};

impl RecentFolders {
    pub const LIMIT: usize = 200;

    pub fn record(&mut self, visit: FolderVisit, same: impl Fn(&FolderVisit) -> bool) {
        if visit.started_at <= self.cleared_at {
            return;
        }
        if let Some(index) = self.visits.iter().position(same) {
            if self.visits[index].started_at >= visit.started_at {
                return;
            }
            self.visits.remove(index);
        }
        let index = self
            .visits
            .partition_point(|v| v.started_at > visit.started_at);
        self.visits.insert(index, visit);
        self.visits.truncate(Self::LIMIT);
    }

    pub fn clear_through(&mut self, time: i64) {
        self.cleared_at = self.cleared_at.max(time);
        self.visits.retain(|v| v.started_at > self.cleared_at);
    }
}

#[test]
fn late_arrivals_cannot_evict_a_newer_visit() {
    let mut data = RecentFolders::default();
    for time in (1..=201).rev() {
        data.record(
            FolderVisit {
                started_at: time,
                ..Default::default()
            },
            |_| false,
        );
    }
    assert_eq!(data.visits.len(), 200);
    assert_eq!(data.visits.first().unwrap().started_at, 201);
    assert_eq!(data.visits.last().unwrap().started_at, 2);
}
