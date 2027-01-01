//! Immutable analysis trees. No current index or filesystem is required.
use crate::folder_size::ChildTotals;
use crate::v1::{
    AnalysisFile, AnalysisFilesResult, AnalysisReadError, AnalysisResult, AnalysisRoot,
    AnalyzeFolders, DirectoryError, FolderSizePage, FolderTotals, IndexRevision, ItemKind,
    ItemTarget, PathValue, ReadAnalysisFiles, ReadAnalysisPage,
    analysis_files_result::{Failure, Files, Outcome, failure::Reason},
};

fn valid_folder(target: &ItemTarget) -> bool {
    target.kind() == ItemKind::Folder && target.valid()
}

pub(crate) fn valid_targets(folders: &[ItemTarget]) -> bool {
    !folders.is_empty() && folders.iter().all(valid_folder)
}

impl AnalyzeFolders {
    pub fn valid(&self) -> bool {
        self.request_id != 0 && valid_targets(&self.folders)
    }
}

impl ReadAnalysisFiles {
    pub fn valid(&self) -> bool {
        self.scope.is_some_and(|key| key.request_id != 0)
            && self.path.as_ref().is_some_and(|path| path.valid())
            && !self.directory_object_id.is_empty()
            && self.direct.is_some()
            && self.revision.as_ref().is_none_or(IndexRevision::valid)
    }

    pub fn failed(&self, reason: Reason) -> AnalysisFilesResult {
        AnalysisFilesResult {
            scope: self.scope,
            outcome: Some(Outcome::Failed(Failure {
                reason: Some(reason),
            })),
        }
    }

    pub fn listed(&self, entries: Vec<AnalysisFile>) -> AnalysisFilesResult {
        let Some(totals) = self.direct.filter(|_| self.valid()) else {
            return self.failed(Reason::InvalidRequest(Default::default()));
        };
        if let Err(reason) = totals.check_files(&entries, |_| true) {
            return self.failed(reason);
        }
        AnalysisFilesResult {
            scope: self.scope,
            outcome: Some(Outcome::Files(Files { entries })),
        }
    }
}

impl FolderTotals {
    /// Verify the original totals and names in one pass. Unknown lengths stay
    /// unknown and contribute no bytes. Hosts can require a native component.
    pub fn check_files(
        &self,
        entries: &[AnalysisFile],
        is_component: impl Fn(&PathValue) -> bool,
    ) -> Result<(), Reason> {
        let changed = Reason::Changed(Default::default());
        if entries.len() as u64 != self.files {
            return Err(changed);
        }
        let invalid = Reason::InvalidRequest(Default::default());
        let mut bytes = 0u64;
        for entry in entries {
            let name = entry.name.as_ref().ok_or(invalid)?;
            if !name.valid() || !is_component(name) {
                return Err(invalid);
            }
            bytes = bytes
                .checked_add(entry.logical_bytes.unwrap_or_default())
                .ok_or(changed)?;
        }
        (bytes == self.logical_bytes).then_some(()).ok_or(changed)
    }
}

impl AnalysisFilesResult {
    pub fn into_files(self, expected: &ReadAnalysisFiles) -> Result<Vec<AnalysisFile>, Reason> {
        self.into_files_with(expected, |_| true)
    }

    pub fn into_files_with(
        self,
        expected: &ReadAnalysisFiles,
        is_component: impl Fn(&PathValue) -> bool,
    ) -> Result<Vec<AnalysisFile>, Reason> {
        let invalid = Reason::InvalidRequest(Default::default());
        if self.scope != expected.scope || !expected.valid() {
            return Err(invalid);
        }
        match self.outcome {
            Some(Outcome::Files(files)) => {
                expected
                    .direct
                    .ok_or(invalid)?
                    .check_files(&files.entries, is_component)?;
                Ok(files.entries)
            }
            Some(Outcome::Failed(Failure {
                reason: Some(reason),
            })) => {
                if let Reason::Read(code) = reason
                    && !DirectoryError::try_from(code)
                        .is_ok_and(|e| e != DirectoryError::Unspecified)
                {
                    return Err(invalid);
                }
                Err(reason)
            }
            _ => Err(invalid),
        }
    }
}

impl AnalysisRoot {
    /// Verify a flat tree in one pass, from children to parents. A truncated
    /// tree or a subtotal that hides a child's omission cannot be published.
    pub fn valid_tree(&self) -> bool {
        if self.observed_unix_ms <= 0
            || self.nodes.is_empty()
            || !self.target.as_ref().is_some_and(valid_folder)
            || !self.revision.as_ref().is_none_or(IndexRevision::valid)
        {
            return false;
        }
        let mut children = vec![ChildTotals::default(); self.nodes.len()];
        for (i, node) in self.nodes.iter().enumerate().rev() {
            let Some(size) = &node.size else { return false };
            if size.folder_id != i as u64 || !children[i].matches_all(size) {
                return false;
            }
            if i == 0 {
                return node.parent_id == 0;
            }
            if node.parent_id >= i as u64 {
                return false;
            }
            let parent = node.parent_id as usize;
            let Some(parent_size) = &self.nodes[parent].size else {
                return false;
            };
            if !children[parent].include(parent_size, size) {
                return false;
            }
        }
        false
    }

    pub fn page(
        &self,
        id: u64,
        offset: u64,
        limit: u32,
    ) -> Result<FolderSizePage, AnalysisReadError> {
        use AnalysisReadError::{InvalidRange, InvalidTree, NotFound};
        let folder = self
            .nodes
            .get(usize::try_from(id).map_err(|_| NotFound)?)
            .ok_or(NotFound)?
            .size
            .as_ref()
            .ok_or(InvalidTree)?;
        let count = folder.direct.ok_or(InvalidTree)?.folders;
        if limit == 0 || offset > count {
            return Err(InvalidRange);
        }
        let mut children: Vec<_> = self
            .nodes
            .iter()
            .skip(1)
            .filter(|node| node.parent_id == id)
            .filter_map(|node| node.size.as_ref())
            .collect();
        if folder.folder_id != id || children.len() as u64 != count {
            return Err(InvalidTree);
        }
        children.sort_unstable_by_key(|s| s.order_key());
        let page = FolderSizePage {
            observed_unix_ms: self.observed_unix_ms,
            folder: Some(folder.clone()),
            children: children
                .into_iter()
                .skip(usize::try_from(offset).map_err(|_| InvalidRange)?)
                .take(limit as usize)
                .cloned()
                .collect(),
        };
        page.matches_window(offset, limit)
            .then_some(page)
            .ok_or(InvalidTree)
    }
}

impl AnalysisResult {
    pub fn valid(&self) -> bool {
        self.request_id != 0
            && self.started_unix_ms > 0
            && self.finished_unix_ms >= self.started_unix_ms
            && !self.roots.is_empty()
            && self.roots.iter().all(AnalysisRoot::valid_tree)
    }

    pub fn page(&self, request: &ReadAnalysisPage) -> Result<FolderSizePage, AnalysisReadError> {
        if self.request_id == 0 || request.request_id != self.request_id {
            return Err(AnalysisReadError::StaleRequest);
        }
        self.roots
            .get(request.target_index as usize)
            .ok_or(AnalysisReadError::NotFound)?
            .page(request.folder_id, request.offset, request.limit)
    }
}
