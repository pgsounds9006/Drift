//! What any provider can prove about one page. Path syntax belongs to the host.
use crate::v1::{
    SearchError, SearchPage, SearchRequest, SearchResult, search_request::Order,
    search_result::Outcome,
};

impl SearchRequest {
    pub fn valid(&self) -> bool {
        self.query_id != 0 && self.limit != 0 && Order::try_from(self.order).is_ok()
    }

    pub fn reply(&self, page: Result<SearchPage, SearchError>) -> SearchResult {
        SearchResult {
            query_id: self.query_id,
            offset: self.offset,
            outcome: Some(match page {
                Ok(page) => Outcome::Page(page),
                Err(error) => Outcome::Error(error.into()),
            }),
        }
    }

    pub fn check_page<'a>(&self, reply: &'a SearchResult) -> Result<&'a SearchPage, SearchError> {
        let invalid = SearchError::InvalidResult;
        if !self.valid() || self.query_id != reply.query_id || self.offset != reply.offset {
            return Err(invalid);
        }
        match &reply.outcome {
            Some(Outcome::Page(page)) => {
                let remaining = page.total.checked_sub(self.offset).ok_or(invalid)?;
                if page.hits.len() != remaining.min(self.limit) as usize
                    || !page
                        .hits
                        .iter()
                        .all(|hit| hit.path.as_ref().is_some_and(|p| p.valid()))
                {
                    return Err(invalid);
                }
                Ok(page)
            }
            Some(Outcome::Error(code)) => Err(SearchError::try_from(*code)
                .ok()
                .filter(|error| *error != SearchError::Unspecified)
                .unwrap_or(invalid)),
            None => Err(invalid),
        }
    }
}
