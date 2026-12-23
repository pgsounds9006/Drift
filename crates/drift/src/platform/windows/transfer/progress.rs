//! Record completed top-level destinations and recycled identities. The native progress UI owns conflict
//! choices and cancellation. Never requeue a skipped or failed item here.
use super::{path_key, placement, trash};
use drift_core::v1::{ActionError, ActionResult, FilePlacement};
use std::sync::{Arc, Mutex};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use windows::{
    Win32::UI::Shell::{
        COPYENGINE_E_CANCELLED, COPYENGINE_E_USER_CANCELLED, COPYENGINE_S_USER_IGNORED,
        IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    },
    core::{HRESULT, PCWSTR, Ref, Result, implement},
};

#[derive(Default)]
struct Batch {
    changed: bool,
    skipped: bool,
    cancelled: bool,
    error: Option<HRESULT>,
    recycled: Vec<Vec<u8>>,
    destination: Option<Vec<u8>>,
    occupied: HashSet<Vec<u8>>,
    outputs: HashMap<Vec<u8>, PathBuf>,
}

#[derive(Default, Clone)]
pub(super) struct Report(Arc<Mutex<Batch>>);

impl Report {
    // Do not offer to undo a merge/overwrite by deleting the destination.
    // Record only direct children of the destination, never nested progress.
    pub fn for_placement(sources: &[PathBuf], folder: &Path) -> Self {
        let occupied = sources
            .iter()
            .filter_map(|s| s.file_name())
            .map(|name| folder.join(name))
            .filter(|path| {
                !std::fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
            .map(|path| path_key(&path))
            .collect();
        Self(Arc::new(Mutex::new(Batch {
            destination: Some(path_key(folder)),
            occupied,
            ..Default::default()
        })))
    }
    fn placed(&self, from: Ref<IShellItem>, to: Ref<IShellItem>, status: HRESULT) {
        self.record(status, true);
        if status.is_err() || status == COPYENGINE_S_USER_IGNORED {
            return;
        }
        let (Some(from), Some(to)) = (
            from.as_ref().and_then(trash::physical),
            to.as_ref().and_then(trash::physical),
        ) else {
            return;
        };
        let mut batch = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if batch.destination.is_some()
            && batch.destination == to.parent().map(path_key)
            && !batch.occupied.contains(&path_key(&to))
        {
            batch.outputs.insert(path_key(&from), to);
        }
    }
    pub fn placements(
        &self,
        sources: &[PathBuf],
        moving: bool,
        result: &ActionResult,
    ) -> Vec<FilePlacement> {
        if *result != ActionResult::completed() {
            return Vec::new();
        }
        let mut outputs =
            std::mem::take(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()).outputs);
        sources
            .iter()
            .map(|source| {
                let destination = outputs.remove(&path_key(source))?;
                placement(&destination, moving.then_some(source.as_path()))
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default()
    }
    pub fn recycled(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()).recycled)
    }
    pub fn listener(&self) -> IFileOperationProgressSink {
        Listener(self.clone()).into()
    }

    fn record(&self, status: HRESULT, item: bool) {
        let mut batch = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match status {
            COPYENGINE_S_USER_IGNORED => batch.skipped = true,
            COPYENGINE_E_USER_CANCELLED | COPYENGINE_E_CANCELLED => batch.cancelled = true,
            status if status.is_err() => {
                batch.error.get_or_insert(status);
            }
            _ if item => batch.changed = true,
            _ => {}
        }
    }

    pub fn finish(&self, result: ActionResult) -> ActionResult {
        let batch = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if batch.changed
            && (batch.skipped
                || batch.cancelled
                || batch.error.is_some()
                || result != ActionResult::completed())
        {
            return ActionResult::failed(ActionError::Partial);
        }
        if let Some(error) = batch.error {
            return super::action_result(error.ok());
        }
        if batch.cancelled {
            return ActionResult::cancelled();
        }
        if batch.skipped && result.failure().is_none() {
            return ActionResult::failed(ActionError::Skipped);
        }
        result
    }
}

#[implement(IFileOperationProgressSink)]
struct Listener(Report);

impl IFileOperationProgressSink_Impl for Listener_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, status: HRESULT) -> Result<()> {
        self.0.record(status, false);
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        source: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        status: HRESULT,
        destination: Ref<IShellItem>,
    ) -> Result<()> {
        self.0.placed(source, destination, status);
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        source: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        status: HRESULT,
        destination: Ref<IShellItem>,
    ) -> Result<()> {
        self.0.placed(source, destination, status);
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        status: HRESULT,
        recycled: Ref<IShellItem>,
    ) -> Result<()> {
        self.0.record(status, true);
        if status.is_ok()
            && status != COPYENGINE_S_USER_IGNORED
            && let Some(path) = recycled.as_ref().and_then(trash::physical)
            && let Some(id) = super::identity::trash_id(&path)
        {
            self.0
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recycled
                .push(id);
        }
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn skipped_and_interrupted_batches_cannot_acknowledge_a_cut_as_complete() {
    use windows::Win32::Foundation::{E_ACCESSDENIED, S_OK};
    let report = Report::default();
    report.record(COPYENGINE_S_USER_IGNORED, true);
    assert_eq!(
        report.finish(ActionResult::completed()).failure(),
        Some(ActionError::Skipped)
    );
    report.record(S_OK, true);
    assert_eq!(
        report.finish(ActionResult::completed()).failure(),
        Some(ActionError::Partial)
    );
    for failure in [COPYENGINE_E_USER_CANCELLED, E_ACCESSDENIED] {
        let report = Report::default();
        report.record(S_OK, true);
        report.record(failure, true);
        assert_eq!(
            report.finish(ActionResult::cancelled()).failure(),
            Some(ActionError::Partial)
        );
    }
    let report = Report::default();
    report.record(E_ACCESSDENIED, true);
    assert_eq!(
        report.finish(ActionResult::cancelled()).failure(),
        Some(ActionError::AccessDenied)
    );
}
