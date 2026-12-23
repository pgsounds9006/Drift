//! Shared postconditions for paged reads of one folder's totals.
use crate::v1::{
    FolderSize, FolderSizePage, FolderSizeRequest, FolderSizeResult, FolderTotals, IndexOmission,
    IndexRevision, folder_size_result::Outcome,
};
use std::cmp::Reverse;

impl FolderSize {
    pub(crate) fn order_key(&self) -> (Reverse<u64>, u64) {
        (
            Reverse(self.subtree.map_or(0, |t| t.logical_bytes)),
            self.folder_id,
        )
    }

    fn observed(&self) -> Option<&FolderTotals> {
        match (self.folder_id, &self.name) {
            (0, None) => {}
            (0, Some(_)) | (_, None) => return None,
            (_, Some(name)) if !name.valid() => return None,
            _ => {}
        }
        self.coverage.as_ref()?;
        let direct = self.direct.as_ref()?;
        let total = self.subtree.as_ref()?;
        (direct.logical_bytes <= total.logical_bytes
            && direct.files <= total.files
            && direct.folders <= total.folders
            && (direct.folders != 0 || direct == total))
            .then_some(total)
    }

    /// A subtotal with omissions is still readable but cannot certify zero.
    pub fn confirmed_totals(&self) -> Option<&FolderTotals> {
        self.observed().filter(|_| {
            self.coverage
                .as_ref()
                .is_some_and(|c| c.is_complete_and_current())
        })
    }
}

/// A page proves a lower bound. Once every child is present, the same
/// calculation must account for the entire subtree, even on a partial scan.
#[derive(Clone, Copy, Default)]
pub(crate) struct ChildTotals {
    count: u64,
    folders: u64,
    files: u64,
    bytes: u128,
}

impl ChildTotals {
    pub(crate) fn include(&mut self, parent: &FolderSize, child: &FolderSize) -> bool {
        let (Some(total), Some(child_report), Some(report)) =
            (child.observed(), &child.coverage, &parent.coverage)
        else {
            return false;
        };
        if child_report
            .omissions
            .iter()
            .any(|reason| !report.omissions.contains(reason))
            || (report.is_complete_and_current() && !child_report.is_complete_and_current())
        {
            return false;
        }
        let (Some(folders), Some(files)) = (
            self.folders.checked_add(total.folders),
            self.files.checked_add(total.files),
        ) else {
            return false;
        };
        self.count += 1;
        self.files = files;
        self.folders = folders;
        self.bytes += u128::from(total.logical_bytes);
        true
    }

    pub(crate) fn matches(&self, parent: &FolderSize) -> bool {
        let (Some(direct), Some(total), Some(coverage)) =
            (&parent.direct, parent.observed(), &parent.coverage)
        else {
            return false;
        };
        let bytes = self.bytes + u128::from(direct.logical_bytes);
        if self.count > direct.folders
            || (bytes > u128::from(u64::MAX)
                && !coverage
                    .omissions
                    .contains(&(IndexOmission::Overflow as i32)))
        {
            return false;
        }
        let agrees = |sum: u64, reported| {
            if self.count == direct.folders {
                sum == reported
            } else {
                sum <= reported
            }
        };
        agrees(
            u64::try_from(bytes).unwrap_or(u64::MAX),
            total.logical_bytes,
        ) && direct
            .files
            .checked_add(self.files)
            .is_some_and(|n| agrees(n, total.files))
            && direct
                .folders
                .checked_add(self.folders)
                .is_some_and(|n| agrees(n, total.folders))
    }

    pub(crate) fn matches_all(&self, parent: &FolderSize) -> bool {
        parent.direct.is_some_and(|d| self.count == d.folders) && self.matches(parent)
    }
}

impl FolderSizePage {
    pub(crate) fn matches_window(&self, offset: u64, limit: u32) -> bool {
        let Some(root) = &self.folder else {
            return false;
        };
        let Some(remaining) = root.direct.and_then(|d| d.folders.checked_sub(offset)) else {
            return false;
        };
        let mut ids = std::collections::HashSet::new();
        let mut totals = ChildTotals::default();
        self.observed_unix_ms > 0
            && limit > 0
            && self.children.len() as u64 == remaining.min(u64::from(limit))
            && self.children.iter().all(|child| {
                child.folder_id != 0
                    && child.folder_id != root.folder_id
                    && ids.insert(child.folder_id)
                    && totals.include(root, child)
            })
            && totals.matches(root)
            && self.children.is_sorted_by_key(FolderSize::order_key)
    }
}

impl FolderSizeRequest {
    /// Checks correlation and page bounds, independently of completeness.
    pub fn matches_page(&self, reply: &FolderSizeResult) -> bool {
        let Some(Outcome::Page(page)) = &reply.outcome else {
            return false;
        };
        self.request_id != 0
            && self.request_id == reply.request_id
            && self.folder.as_ref().is_some_and(|path| path.valid())
            && self.revision.as_ref().is_some_and(IndexRevision::valid)
            && self.revision == reply.revision
            && self.offset == reply.offset
            && page.matches_window(self.offset, self.limit)
    }
}
