//! Native path resolution and projection belong to the host.
use super::{LocalIndex, absolute};
use crate::platform;
use drift_core::v1::{
    DirectoryError, Empty, FolderSizeRequest, FolderSizeResult, IndexSearchRequest,
    IndexSearchResult, ItemKind, ReadIndexFolderSize, SearchError, SearchHit, SearchIndexEntries,
    SearchPage, folder_size_result::Outcome, index_matches, search_index_entries::Source,
};

impl LocalIndex {
    pub fn search(&mut self, request: &IndexSearchRequest) -> IndexSearchResult {
        let Some(page) = &request.page else {
            return IndexSearchResult::default();
        };
        let mut sources = Vec::new();
        let result = (|| {
            if request.revisions.len() != 1 || !page.valid() {
                return Err(SearchError::InvalidResult);
            }
            if &request.revisions[0] != self.engine.revision() {
                return Err(SearchError::Expired);
            }
            let mut hidden_ids = Vec::new();
            for root in &request.hidden_roots {
                let path = absolute(root).ok_or(SearchError::InvalidResult)?;
                let relative = path
                    .strip_prefix(&self.root)
                    .map_err(|_| SearchError::InvalidResult)?;
                if let Some(id) = self.folder_id(relative) {
                    hidden_ids.push(id);
                }
            }
            let input = SearchIndexEntries {
                page: Some(page.clone()),
                common: None,
                sources: vec![Source {
                    revision: Some(request.revisions[0].clone()),
                    root_sort_key: self.request.root.clone(),
                    root_search_text: self.root.to_string_lossy().into_owned(),
                    hidden_ids,
                    ..Default::default()
                }],
                ..Default::default()
            };
            let output = self.query.page(&[&self.engine], &input);
            let (page, reports) = project(output, &[self.root.as_path()])?;
            sources = reports;
            Ok(page)
        })();
        IndexSearchResult {
            sources,
            page: Some(page.reply(result)),
        }
    }

    pub fn folder_size(&self, request: &FolderSizeRequest) -> FolderSizeResult {
        let invalid = DirectoryError::UnsupportedLocation;
        let resolve = || {
            if request.request_id == 0 || request.limit == 0 {
                return Err(invalid);
            }
            let path = request.folder.as_ref().and_then(absolute).ok_or(invalid)?;
            self.folder_id(path.strip_prefix(&self.root).map_err(|_| invalid)?)
                .ok_or(DirectoryError::NotFound)
        };
        let outcome = if request.revision.as_ref() != Some(self.engine.revision()) {
            Outcome::Expired(Empty {})
        } else {
            match resolve() {
                Ok(folder_id) => {
                    return self.engine.folder_size(&ReadIndexFolderSize {
                        revision: request.revision.clone(),
                        request_id: request.request_id,
                        folder_id,
                        offset: request.offset,
                        limit: request.limit,
                    });
                }
                Err(e) => Outcome::Failed(e.into()),
            }
        };
        FolderSizeResult {
            revision: request.revision.clone(),
            request_id: request.request_id,
            offset: request.offset,
            outcome: Some(outcome),
        }
    }
}

pub(super) fn project(
    output: drift_core::v1::IndexMatches,
    roots: &[&std::path::Path],
) -> Result<(SearchPage, Vec<drift_core::v1::IndexSnapshot>), SearchError> {
    let result = match output.outcome {
        Some(index_matches::Outcome::Page(data)) => data,
        Some(index_matches::Outcome::Error(error)) => {
            return Err(SearchError::try_from(error).unwrap_or(SearchError::InvalidResult));
        }
        None => return Err(SearchError::InvalidResult),
    };
    let mut hits = Vec::with_capacity(result.matches.len());
    for item in result.matches {
        let row = item.entry.ok_or(SearchError::InvalidResult)?;
        let mut path = roots
            .get(item.source_index as usize)
            .ok_or(SearchError::InvalidResult)?
            .to_path_buf();
        for part in item.parents.iter().chain(row.name.iter()) {
            path.push(platform::decode(part).ok_or(SearchError::InvalidResult)?);
        }
        hits.push(SearchHit {
            path: Some(platform::encode(path.as_os_str())),
            directory: row.kind() == ItemKind::Folder,
            hidden: row.hidden,
            may_be_placeholder: row.may_be_placeholder,
            size_bytes: row.logical_bytes,
            modified_unix_ms: row.modified_unix_ms,
            object_id: row.object_id,
        });
    }
    Ok((
        SearchPage {
            total: result.total,
            hits,
        },
        result.sources,
    ))
}
