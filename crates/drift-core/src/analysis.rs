//! Immutable analysis trees. No current index or filesystem is required.
use crate::folder_size::ChildTotals;
use crate::v1::{
    AnalysisReadError, AnalysisResult, AnalysisRoot, AnalyzeFolders, FolderSizePage, IndexRevision,
    ItemKind, ItemTarget, ReadAnalysisPage,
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
