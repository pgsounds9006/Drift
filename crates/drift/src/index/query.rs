use super::{Id, LocalIndex, absolute, name};
use crate::platform;
use drift_core::v1::{
    DirectoryError, Empty, FolderSizePage, FolderSizeRequest, FolderSizeResult, IndexOmission,
    IndexSearchRequest, IndexSearchResult, PathValue, SearchError, SearchHit, SearchPage,
    SearchRequest, folder_size_result::Outcome, index_coverage::Freshness, search_request::Order,
};
use std::collections::{HashMap, HashSet};

// One ordering per active query. The index discards this on publication.
// A page needs full paths for its hits only.
pub(super) struct Matches {
    request: SearchRequest,
    hidden: Vec<PathValue>,
    ids: Vec<Id>,
}

impl Matches {
    fn matches(&self, page: &SearchRequest, hidden: &[PathValue]) -> bool {
        self.request.query_id == page.query_id
            && self.request.query == page.query
            && self.request.order == page.order
            && self.request.descending == page.descending
            && self.hidden == hidden
    }
}

impl LocalIndex {
    pub fn search(&mut self, request: &IndexSearchRequest) -> IndexSearchResult {
        let snapshot = self.snapshot();
        let Some(input) = &request.page else {
            return IndexSearchResult::default();
        };
        let page = (|| {
            if !input.valid() || request.revisions.len() != 1 {
                return Err(SearchError::InvalidResult);
            }
            if self.freshness == Freshness::Recheck || request.revisions[0] != self.revision {
                return Err(SearchError::Expired);
            }
            if self
                .query
                .as_ref()
                .is_none_or(|q| !q.matches(input, &request.hidden_roots))
            {
                self.query = Some(self.find(input, &request.hidden_roots)?);
            }
            let ids = &self.query.as_ref().unwrap().ids;
            let total = ids
                .len()
                .try_into()
                .map_err(|_| SearchError::InvalidResult)?;
            let rest = ids
                .get(input.offset as usize..)
                .ok_or(SearchError::InvalidResult)?;
            let hits = rest
                .iter()
                .take(input.limit as usize)
                .map(|&id| {
                    let row = &self.store.entries[&id];
                    SearchHit {
                        path: Some(platform::encode(
                            self.store.path(&self.root, id).as_os_str(),
                        )),
                        directory: row.kind() == drift_core::v1::ItemKind::Folder,
                        hidden: row.hidden,
                        may_be_placeholder: row.may_be_placeholder,
                        size_bytes: row.logical_bytes,
                        modified_unix_ms: row.modified_unix_ms,
                    }
                })
                .collect();
            Ok(SearchPage { total, hits })
        })();
        IndexSearchResult {
            sources: if page.is_ok() { vec![snapshot] } else { vec![] },
            page: Some(input.reply(page)),
        }
    }

    fn find(&self, request: &SearchRequest, hidden: &[PathValue]) -> Result<Matches, SearchError> {
        // The first provider accepts literal name fragments. Never reinterpret
        // path expressions, wildcards or provider-specific operators.
        if request
            .query
            .contains(['*', '?', ':', '|', '"', '<', '>', '/', '\\', '\0'])
        {
            return Err(SearchError::UnsupportedQuery);
        }
        let order = Order::try_from(request.order).map_err(|_| SearchError::InvalidResult)?;
        let query = request.query.to_lowercase();
        let mut omit = HashSet::new();
        for root in hidden {
            let path = absolute(root).ok_or(SearchError::InvalidResult)?;
            let relative = path
                .strip_prefix(&self.root)
                .map_err(|_| SearchError::InvalidResult)?;
            if let Some(id) = self.store.folder_id(relative) {
                omit.insert(id);
            }
        }
        let mut hits = Vec::new();
        let mut locations = HashMap::new();
        let mut pending = vec![0];
        while let Some(parent) = pending.pop() {
            if omit.contains(&parent) {
                continue;
            }
            let folder = &self.store.folders[&parent];
            pending.extend(folder.children.values().copied());
            for id in folder.members() {
                if omit.contains(&id) {
                    continue;
                }
                let row = &self.store.entries[&id];
                let folded = name(row).to_string_lossy().to_lowercase();
                if !folded.contains(&query) {
                    continue;
                }
                if order == Order::Location {
                    locations
                        .entry(parent)
                        .or_insert_with(|| self.store.path(&self.root, parent));
                }
                hits.push((row, folded));
            }
        }
        hits.sort_unstable_by(|(a, an), (b, bn)| {
            let cmp = match order {
                Order::Name => an.cmp(bn),
                Order::Location => locations[&a.parent_id].cmp(&locations[&b.parent_id]),
                Order::Size => a.logical_bytes.cmp(&b.logical_bytes),
                Order::Modified => a.modified_unix_ms.cmp(&b.modified_unix_ms),
            };
            let cmp = if request.descending {
                cmp.reverse()
            } else {
                cmp
            };
            cmp.then_with(|| an.cmp(bn)).then_with(|| a.id.cmp(&b.id))
        });
        Ok(Matches {
            request: request.clone(),
            hidden: hidden.to_vec(),
            ids: hits.into_iter().map(|(item, _)| item.id).collect(),
        })
    }

    pub fn folder_size(&mut self, request: &FolderSizeRequest) -> FolderSizeResult {
        self.poll();
        let outcome = if request.revision.as_ref() != Some(&self.revision)
            || self.freshness == Freshness::Recheck
        {
            Outcome::Expired(Empty {})
        } else {
            match self.size_page(request) {
                Ok(page) => Outcome::Page(page),
                Err(error) => Outcome::Failed(error.into()),
            }
        };
        FolderSizeResult {
            revision: request.revision.clone(),
            request_id: request.request_id,
            offset: request.offset,
            outcome: Some(outcome),
        }
    }

    fn size_page(&self, request: &FolderSizeRequest) -> Result<FolderSizePage, DirectoryError> {
        let invalid = DirectoryError::UnsupportedLocation;
        if request.request_id == 0 || request.limit == 0 {
            return Err(invalid);
        }
        let path = request.folder.as_ref().and_then(absolute).ok_or(invalid)?;
        let relative = path.strip_prefix(&self.root).map_err(|_| invalid)?;
        let id = self
            .store
            .folder_id(relative)
            .ok_or(DirectoryError::NotFound)?;
        let folder = &self.store.folders[&id];
        if folder
            .report
            .contains(&i32::from(IndexOmission::AccessDenied))
        {
            return Err(DirectoryError::AccessDenied);
        }
        let rest = self
            .store
            .ordered(id)
            .get(usize::try_from(request.offset).map_err(|_| invalid)?..)
            .ok_or(invalid)?;
        Ok(FolderSizePage {
            observed_unix_ms: self.observed,
            folder: Some(self.store.size(id, self.freshness)),
            children: rest
                .iter()
                .take(request.limit as usize)
                .map(|&child| self.store.size(child, self.freshness))
                .collect(),
        })
    }
}
