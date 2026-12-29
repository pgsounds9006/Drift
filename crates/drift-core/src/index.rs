//! Pure checks at the boundary of an index read. No paths are resolved here.

use crate::v1::{
    CollectIndex, IndexCoverage, IndexEvent, IndexRevision, IndexSearchRequest, IndexSearchResult,
    SearchError, SearchPage, index_coverage::Freshness,
};

impl IndexRevision {
    pub(crate) fn valid(&self) -> bool {
        !self.scope_id.is_empty() && self.generation != 0
    }
}

impl CollectIndex {
    /// A new scope starts at generation one. A missing batch cannot be
    /// skipped, even when the next event says that the scan finished.
    pub fn in_sequence(&self, previous: Option<&IndexRevision>, next: &IndexEvent) -> bool {
        next.follows(&self.scope_id, previous)
    }
}

impl IndexEvent {
    pub fn follows(&self, scope_id: &[u8], previous: Option<&IndexRevision>) -> bool {
        let Some(revision) = &self.revision else {
            return false;
        };
        self.update.is_some()
            && revision.valid()
            && revision.scope_id == scope_id
            && match previous {
                None => revision.generation == 1,
                Some(last) => {
                    last.valid()
                        && last.scope_id == scope_id
                        && last.generation.checked_add(1) == Some(revision.generation)
                }
            }
    }
}

impl IndexSearchRequest {
    /// Check the binding before combining pages. A partial source can still
    /// supply hits, including zero. Its coverage must travel with the result.
    pub fn check_page<'a>(
        &self,
        reply: &'a IndexSearchResult,
    ) -> Result<&'a SearchPage, SearchError> {
        let invalid = SearchError::InvalidResult;
        let request = self.page.as_ref().ok_or(invalid)?;
        let result = reply.page.as_ref().ok_or(invalid)?;
        let page = request.check_page(result).map_err(|error| {
            if reply.sources.is_empty() {
                error
            } else {
                invalid
            }
        })?;
        if self.revisions.is_empty() || self.revisions.len() != reply.sources.len() {
            return Err(invalid);
        }
        for (i, (revision, source)) in self.revisions.iter().zip(&reply.sources).enumerate() {
            if !revision.valid()
                || self.revisions[..i]
                    .iter()
                    .any(|r| r.scope_id == revision.scope_id)
                || source.observed_unix_ms <= 0
                || source.coverage.is_none()
            {
                return Err(invalid);
            }
            if source.revision.as_ref() != Some(revision) {
                return Err(SearchError::Expired);
            }
        }
        Ok(page)
    }
}

impl IndexCoverage {
    pub fn is_complete_and_current(&self) -> bool {
        self.omissions.is_empty() && self.freshness() == Freshness::Current
    }
}
