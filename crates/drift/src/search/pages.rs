//! One query's rows and page tasks. Only a new viewport can evict pending
//! reads. Measuring row zero or resolving a selection never moves the viewport.
use super::{Hit, PAGE, Search, SearchRow};
use crate::platform;
use drift_core::v1::{SearchError, SearchRequest, SearchResult, SearchSession};
use gpui_kit::Task;
use lru::LruCache;
use std::{
    collections::{HashMap, HashSet},
    num::NonZeroUsize,
    ops::{Range, RangeInclusive},
    path::PathBuf,
};

pub(super) struct Pages {
    total: Option<usize>,
    cache: LruCache<usize, Vec<SearchRow>>,
    loading: HashMap<usize, Task<()>>,
    failed_pages: HashSet<usize>,
    // A newer index generation can replace the still visible frame without
    // putting the current query into a loading state.
    replacement: Option<Task<()>>,
}

impl Default for Pages {
    fn default() -> Self {
        Self {
            total: None,
            cache: LruCache::new(NonZeroUsize::new(8).unwrap()),
            loading: HashMap::new(),
            failed_pages: HashSet::new(),
            replacement: None,
        }
    }
}

fn request(session: &SearchSession, page: usize) -> SearchRequest {
    SearchRequest {
        query_id: session.query_id,
        query: session.query.clone(),
        order: session.order,
        descending: session.descending,
        offset: (page * PAGE) as u32,
        limit: PAGE as u32,
    }
}

impl Pages {
    pub(super) fn cancel(&mut self) {
        self.loading.clear();
        self.replacement = None;
    }

    pub(super) fn replace_at(
        &mut self,
        session: &SearchSession,
        top: usize,
        start: impl FnOnce(SearchRequest) -> Task<()>,
    ) {
        self.cancel();
        self.replacement = Some(start(request(session, top / PAGE)));
    }

    pub(super) fn failed_at(&self, index: usize) -> bool {
        self.failed_pages.contains(&(index / PAGE))
    }

    pub(super) fn load(
        &mut self,
        session: &SearchSession,
        index: usize,
        start: impl FnOnce(SearchRequest) -> Task<()>,
    ) -> bool {
        let page = index / PAGE;
        if self.total.is_some_and(|total| index >= total)
            || self.cache.get(&page).is_some()
            || self.loading.contains_key(&page)
            || self.failed_pages.contains(&page)
        {
            return false;
        }
        self.loading.insert(page, start(request(session, page)));
        true
    }

    pub(super) fn viewport(
        &mut self,
        session: &SearchSession,
        rows: Range<usize>,
        visible: RangeInclusive<usize>,
        pending: Option<usize>,
        mut start: impl FnMut(SearchRequest) -> Task<()>,
    ) {
        // GPUI also asks for row zero just to measure it.
        if rows.is_empty() || rows == (0..1) {
            return;
        }
        let Some(total) = self.total else { return };
        let end = rows.end.min(total);
        if rows.start >= end {
            return;
        }
        let requested = rows.start / PAGE..=(end - 1) / PAGE;
        let visible = *visible.start() / PAGE..=*visible.end() / PAGE;
        let pending = pending.map(|index| index / PAGE);
        // The same frame can request several disjoint runs.
        let needed = |page: &usize| {
            visible.contains(page) || requested.contains(page) || Some(*page) == pending
        };
        self.loading.retain(|page, _| needed(page));
        self.failed_pages.retain(needed);
        for page in requested {
            self.load(session, page * PAGE, &mut start);
        }
    }

    #[cfg(test)]
    pub(super) fn evict_all(&mut self) {
        self.cache.clear();
    }
}

pub(super) struct Accepted {
    pub first: bool,
    pub total: usize,
    pub invalidated: bool,
}

impl Search {
    pub(crate) fn total(&self) -> Option<usize> {
        self.pages.total
    }

    pub fn pending(&self) -> bool {
        !self.pages.loading.is_empty()
    }

    pub fn has_failed_pages(&self) -> bool {
        !self.pages.failed_pages.is_empty()
    }

    pub(super) fn retry_pages(&mut self) {
        self.pages.failed_pages.clear();
    }

    // A retryable page failure leaves the query and its other pages usable.
    pub(super) fn fail_page(&mut self, page: usize, error: SearchError) -> Option<SearchError> {
        self.selection.stop_restoring();
        if self.pages.total.is_some()
            && matches!(
                error,
                SearchError::Unavailable | SearchError::Disconnected | SearchError::TimedOut
            )
        {
            self.pages.failed_pages.insert(page);
            return None;
        }
        self.pages = Pages::default();
        Some(error)
    }

    pub fn hit(&self, index: usize) -> Option<&SearchRow> {
        self.pages.cache.peek(&(index / PAGE))?.get(index % PAGE)
    }

    // A click belongs to the displayed row, even if the provider later
    // supplies a different object at the very same path and offset.
    pub(crate) fn displays(&self, row: &std::sync::Arc<crate::listing::Row>) -> bool {
        self.hit(row.ordinal as usize)
            .is_some_and(|hit| std::sync::Arc::ptr_eq(&hit.file, row))
    }

    pub(super) fn receive_page(
        &mut self,
        request: &SearchRequest,
        reply: Result<SearchResult, SearchError>,
    ) -> Result<Accepted, SearchError> {
        let page = request.offset as usize / PAGE;
        self.pages.loading.remove(&page);
        let reply = reply?;
        let result = request.check_page(&reply)?;
        let total = result.total as usize;
        if self.pages.total.is_some_and(|old| old != total) {
            return Err(SearchError::InvalidResult);
        }
        let mut hits = Vec::with_capacity(result.hits.len());
        for hit in &result.hits {
            let path = hit
                .path
                .as_ref()
                .and_then(platform::decode)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or(SearchError::InvalidResult)?;
            hits.push(SearchRow {
                icon_scan: crate::icons::Scan::Search {
                    epoch: self.icon_epoch,
                    object: hit.object_id.clone().into(),
                    modified: hit.modified_unix_ms,
                    size: hit.size_bytes,
                },
                object: hit.object_id.clone(),
                file: std::sync::Arc::new(crate::listing::Row::new(
                    platform::folder_name(&path).to_owned(),
                    drift_core::v1::DirectoryEntry {
                        ordinal: (page * PAGE + hits.len()) as u64,
                        directory: hit.directory,
                        hidden: hit.hidden,
                        may_be_placeholder: hit.may_be_placeholder,
                        size_bytes: hit.size_bytes,
                        modified_unix_ms: hit.modified_unix_ms,
                        ..Default::default()
                    },
                )),
                item: Hit {
                    path,
                    directory: hit.directory,
                },
            });
        }
        // A live index can change between pages, even with the same count.
        // Never transfer a previous selection to a different file.
        let start = page * PAGE;
        let stale = self.selection.observe(start, &hits, total);
        self.pages.cache.put(page, hits);
        let first = self.pages.total.is_none();
        if first {
            self.revision += 1;
        }
        self.pages.total = Some(total);
        Ok(Accepted {
            first,
            total,
            invalidated: stale,
        })
    }
}

#[test]
fn viewport_changes_preserve_selection_work_and_release_obsolete_requests() {
    let session = SearchSession {
        query_id: 42,
        query: "work".into(),
        descending: true,
        ..Default::default()
    };
    let mut pages = Pages {
        total: Some(6 * PAGE),
        ..Default::default()
    };
    let mut reads = vec![];
    let mut read = |request: SearchRequest| {
        assert_eq!(request.query_id, session.query_id);
        assert_eq!(request.query, session.query);
        assert!(request.descending);
        reads.push(request.offset as usize);
        Task::ready(())
    };
    let pending = 5 * PAGE + 2;
    assert!(pages.load(&session, pending, &mut read));
    assert!(!pages.load(&session, pending, &mut read));
    for range in [PAGE..PAGE + 4, 2 * PAGE..2 * PAGE + 4, 0..1] {
        pages.viewport(
            &session,
            range,
            PAGE..=2 * PAGE + 4,
            Some(pending),
            &mut read,
        );
    }
    assert!(pages.loading.contains_key(&1) && pages.loading.contains_key(&2));
    pages.viewport(
        &session,
        4 * PAGE..7 * PAGE,
        4 * PAGE..=5 * PAGE,
        Some(pending),
        &mut read,
    );
    assert_eq!(reads, [5 * PAGE, PAGE, 2 * PAGE, 4 * PAGE]);
    assert_eq!(pages.loading.len(), 2);
    assert!(pages.loading.contains_key(&4) && pages.loading.contains_key(&5));
    pages.cancel();
    assert!(pages.loading.is_empty());
}
