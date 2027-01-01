//! Record completed top-level destinations and recycled identities. Windows
//! owns conflict choices and acknowledges both native and in-window cancellation.
use super::{path_key, placement, trash};
use drift_core::v1::{ActionError, ActionResult, FilePlacement, TransferProgress};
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

#[derive(Clone)]
pub(super) struct Updates {
    pub sender: async_channel::Sender<TransferProgress>,
    pub control: super::TransferControl,
}

#[derive(Default, Clone)]
pub(super) struct Report {
    batch: Arc<Mutex<Batch>>,
    updates: Option<Updates>,
}

impl Report {
    pub fn for_deletion(updates: Option<Updates>) -> Self {
        Self {
            updates,
            ..Default::default()
        }
    }

    pub fn start_shell(&self) {
        if let Some(updates) = &self.updates {
            updates
                .control
                .trace
                .shell
                .get_or_init(std::time::Instant::now);
        }
    }

    pub fn check_cancel(&self) -> Result<()> {
        if self
            .updates
            .as_ref()
            .is_some_and(|u| u.control.observe_cancel())
        {
            return COPYENGINE_E_USER_CANCELLED.ok();
        }
        Ok(())
    }

    // Do not offer to undo a merge/overwrite by deleting the destination.
    // Record only direct children of the destination, never nested progress.
    pub fn for_placement(sources: &[PathBuf], folder: &Path, updates: Option<Updates>) -> Self {
        let occupied = sources
            .iter()
            // On a share each metadata call can block. The same sticky flag
            // also prevents run_operation from using an incomplete snapshot.
            .take_while(|_| !updates.as_ref().is_some_and(|u| u.control.observe_cancel()))
            .filter_map(|s| s.file_name())
            .map(|name| folder.join(name))
            .filter(|path| {
                !std::fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            })
            .map(|path| path_key(&path))
            .collect();
        Self {
            batch: Arc::new(Mutex::new(Batch {
                destination: Some(path_key(folder)),
                occupied,
                ..Default::default()
            })),
            updates,
        }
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
        let mut batch = self.batch.lock().unwrap_or_else(|e| e.into_inner());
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
            std::mem::take(&mut self.batch.lock().unwrap_or_else(|e| e.into_inner()).outputs);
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
        std::mem::take(
            &mut self
                .batch
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recycled,
        )
    }
    pub fn listener(&self) -> IFileOperationProgressSink {
        Listener(self.clone()).into()
    }

    fn record(&self, status: HRESULT, item: bool) {
        let mut batch = self.batch.lock().unwrap_or_else(|e| e.into_inner());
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
        let batch = self.batch.lock().unwrap_or_else(|e| e.into_inner());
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
        self.0.check_cancel()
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
        self.0.check_cancel()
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
        self.0.check_cancel()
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
                .batch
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
    fn UpdateProgress(&self, total: u32, completed: u32) -> Result<()> {
        self.0.check_cancel()?;
        if let Some(updates) = &self.0.updates {
            updates
                .control
                .trace
                .progress
                .get_or_init(std::time::Instant::now);
            // Shell callbacks must never wait for a frame or abort a copy
            // because its originating window is gone.
            let _ = updates
                .sender
                .force_send(TransferProgress { completed, total });
        }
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
fn shell_progress_is_replaceable_and_does_not_own_the_result() {
    let (send, updates) = async_channel::bounded(1);
    let cancel = super::TransferControl::default();
    let report = Report {
        updates: Some(Updates {
            sender: send,
            control: cancel.clone(),
        }),
        ..Default::default()
    };
    let listener = report.listener();
    // SAFETY: the progress sink is owned here. No filesystem operation runs.
    unsafe {
        listener.UpdateProgress(0, 0).unwrap();
        listener.UpdateProgress(500, 5).unwrap();
        listener.UpdateProgress(500, 253).unwrap();
        assert_eq!(
            updates.try_recv().unwrap(),
            TransferProgress {
                completed: 253,
                total: 500
            }
        );
        assert!(updates.is_empty());
        drop(updates);
        listener.UpdateProgress(500, 500).unwrap();
        cancel.request();
        assert_eq!(
            listener.UpdateProgress(500, 500).unwrap_err().code(),
            COPYENGINE_E_USER_CANCELLED
        );
        assert_eq!(
            listener.StartOperations().unwrap_err().code(),
            COPYENGINE_E_USER_CANCELLED
        );
    }
    // A late click cannot rewrite the terminal result.
    assert_eq!(
        report.finish(ActionResult::completed()),
        ActionResult::completed()
    );
    assert_eq!(
        report.finish(ActionResult::cancelled()),
        ActionResult::cancelled()
    );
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
