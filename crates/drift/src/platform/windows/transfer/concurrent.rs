use super::{
    ActionError, ItemTarget, Path, PathBuf, Transfer, TransferControl, mutable_path, path_key,
    progress, sta,
};
use drift_core::v1::TransferProgress;
use std::{
    cell::OnceCell,
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

type Paths = BTreeSet<Vec<u8>>;
type Active = Arc<Mutex<Vec<Arc<Paths>>>>;

#[derive(Default)]
pub(super) struct Workers {
    transfers: OnceCell<sta::Pool>,
    deletes: OnceCell<sta::Pool>,
    active: Active,
}

impl Workers {
    pub fn worker(&self, request: &Transfer) -> &sta::Pool {
        if matches!(request, Transfer::Delete(_)) {
            self.deletes
                .get_or_init(|| sta::Pool::new("drift-delete", 1))
        } else {
            self.transfers
                .get_or_init(|| sta::Pool::new("drift-transfer", 1))
        }
    }

    pub fn work(
        &self,
        sender: async_channel::Sender<TransferProgress>,
        control: TransferControl,
    ) -> Work {
        Work {
            active: self.active.clone(),
            updates: progress::Updates { sender, control },
        }
    }
}

pub(super) struct Work {
    active: Active,
    pub updates: progress::Updates,
}

impl Work {
    pub fn reserve_delete(&self, items: &[ItemTarget]) -> Result<Reservation, ActionError> {
        let paths = items
            .iter()
            .map(|item| {
                mutable_path(item)
                    .map(|path| path_key(&path))
                    .ok_or(ActionError::InvalidInput)
            })
            .collect::<Result<Paths, _>>()?;
        self.reserve(paths)
    }

    pub fn reserve_transfer(
        &self,
        sources: &[PathBuf],
        folder: &Path,
    ) -> Result<Reservation, ActionError> {
        let mut paths = Paths::new();
        for source in sources {
            paths.insert(path_key(source));
            paths.insert(path_key(
                &folder.join(source.file_name().ok_or(ActionError::InvalidInput)?),
            ));
        }
        self.reserve(paths)
    }

    // Key components end in NUL. Check ancestors and the first possible
    // descendant without comparing every selected item against every other one.
    fn reserve(&self, paths: Paths) -> Result<Reservation, ActionError> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        for other in active.iter() {
            let (small, large) = if paths.len() <= other.len() {
                (&paths, other.as_ref())
            } else {
                (other.as_ref(), &paths)
            };
            if small.iter().any(|key| {
                key.iter()
                    .enumerate()
                    .any(|(i, &byte)| byte == 0 && large.contains(&key[..=i]))
                    || large
                        .range::<Vec<u8>, _>(key..)
                        .next()
                        .is_some_and(|p| p.starts_with(key))
            }) {
                return Err(ActionError::Busy);
            }
        }
        let paths = Arc::new(paths);
        active.push(paths.clone());
        Ok(Reservation {
            active: self.active.clone(),
            paths,
        })
    }
}

// No lock is held during Shell calls or while a confirmation dialog is open.
pub(super) struct Reservation {
    active: Active,
    paths: Arc<Paths>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.retain(|batch| !Arc::ptr_eq(batch, &self.paths));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::item_target;
    use std::{path::Path, sync::mpsc, time::Duration};

    #[test]
    #[ignore = "uses Windows progress UI and a disposable Recycle Bin item"]
    fn shell_interactive_copy_allows_delete_and_cancel() {
        use super::super::*;
        use drift_core::v1::{CopyInto, DeleteItems};
        use std::{fs, time::Instant};
        use windows::{
            Win32::UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
            core::w,
        };
        let _sta = sta::Apartment::new().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        let unrelated = target.join("drift-parallel-test.txt");
        fs::write(&unrelated, b"unrelated").unwrap();
        for i in 0..2048 {
            fs::write(source.join(format!("{i}.bin")), [45; 4096]).unwrap();
        }
        let ui = sta::Pool::new("drift-test-owner", 1);
        let (ready, window) = mpsc::channel();
        let (_close, closing) = async_channel::bounded::<()>(1);
        ui.submit(move || async move {
            // SAFETY: hidden test owner with its own message pump, destroyed on its STA.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("Drift test"),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            ready.send(hwnd.0 as isize).unwrap();
            let _ = closing.recv().await;
            unsafe { DestroyWindow(hwnd).unwrap() };
        })
        .unwrap();
        let owner = window.recv_timeout(Duration::from_secs(5)).unwrap();
        let workers = Workers::default();
        let submit = |request: Transfer| {
            let (sender, progress) = async_channel::bounded(1);
            let cancel = TransferControl::default();
            let work = workers.work(sender, cancel.clone());
            let (tx, result) = mpsc::channel();
            workers
                .worker(&request)
                .submit(move || async move {
                    let reply = transfer(
                        request,
                        None,
                        Some(HWND(owner as _)),
                        FOF_ALLOWUNDO | FOF_NO_CONNECTED_ELEMENTS,
                        Some(work),
                    );
                    let _ = tx.send(reply);
                })
                .unwrap();
            (progress, cancel, result)
        };
        let start = Instant::now();
        let (progress, cancel, copied) = submit(Transfer::Drop(CopyInto {
            sources: vec![encode(source.as_os_str())],
            destination: Some(encode(target.as_os_str())),
        }));
        let mut disabled = false;
        loop {
            // SAFETY: the UI thread keeps the owner alive until _close is dropped.
            disabled |= !unsafe { IsWindowEnabled(HWND(owner as _)) }.as_bool();
            if let Ok(p) = progress.try_recv()
                && p.completed > 0
                && p.completed < p.total
                && target
                    .join("source")
                    .read_dir()
                    .is_ok_and(|mut files| files.next().is_some())
            {
                break;
            }
            if progress.is_closed() || start.elapsed() > Duration::from_secs(15) {
                cancel.request();
                let _ = copied.recv_timeout(Duration::from_secs(10));
                panic!("no intermediate Windows progress");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (_, deletion, deleted) = submit(Transfer::Delete(DeleteItems {
            items: vec![item_target(&unrelated, false)],
            mode: Mode::ConfirmIfPermanent.into(),
        }));
        let early = deleted.recv_timeout(Duration::from_secs(3));
        let concurrent = early.is_ok() && !progress.is_closed() && !unrelated.exists();
        cancel.request();
        let copy = copied.recv_timeout(Duration::from_secs(10));
        let reply = early
            .or_else(|_| deleted.recv_timeout(Duration::from_secs(10)))
            .unwrap()
            .unwrap();
        let Some(Receipt::Recycled(group)) = reply.receipt else {
            panic!("no recycle receipt")
        };
        assert_eq!(
            trash::restore(group.ids).unwrap().result,
            Some(ActionResult::completed())
        );
        assert_eq!(fs::read(unrelated).unwrap(), b"unrelated");
        assert!(!disabled);
        assert!(concurrent);
        assert!(deletion.trace.shell.get().is_some());
        assert!(cancel.trace.worker.get().is_some());
        assert!(cancel.trace.shell.get().is_some());
        assert!(cancel.trace.progress.get().is_some());
        assert!(cancel.trace.cancel_observed.get() >= cancel.trace.cancel_requested.get());
        assert!(target.join("source").read_dir().unwrap().count() < 2048);
        assert_eq!(source.read_dir().unwrap().count(), 2048);
        let status = copy.unwrap().unwrap().result.unwrap();
        assert!(
            status == ActionResult::cancelled() || status.failure() == Some(ActionError::Partial)
        );
    }

    #[test]
    fn deletion_runs_on_a_separate_sta_and_cannot_overlap_the_copy() {
        use super::super::{Deletion, delete};
        use drift_core::v1::ActionResult;
        use windows::Win32::UI::Shell::{FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT};
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("unrelated.txt");
        std::fs::write(&other, b"temporary").unwrap();
        let remove = item_target(&other, false);
        let workers = Workers::default();
        let work = || workers.work(async_channel::bounded(1).0, TransferControl::default());
        let copy = work();
        let (started, ready) = mpsc::channel();
        let (release, stall) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        let sources = [PathBuf::from(r"C:\in\folder")];
        let target = Path::new(r"D:\out");
        let guard = copy.reserve_transfer(&sources, target).unwrap();
        workers
            .worker(&Transfer::PasteInto(Default::default()))
            .submit(move || async move {
                started.send(()).unwrap();
                let _ = stall.recv();
                drop(guard);
                done.send(()).unwrap();
            })
            .unwrap();
        ready.recv_timeout(timeout).unwrap();
        let deletion = work();
        let item = |path: &str| item_target(Path::new(path), true);
        for path in [
            r"C:\in",
            r"C:\IN\folder",
            r"C:\in\folder\a",
            r"D:\out",
            r"D:\out\folder\a",
        ] {
            assert!(matches!(
                deletion.reserve_delete(&[item(r"D:\out\folder2"), item(path)]),
                Err(ActionError::Busy)
            ));
        }
        let (sent, received) = mpsc::channel();
        workers
            .worker(&Transfer::Delete(Default::default()))
            .submit(move || async move {
                let _guard = deletion
                    .reserve_delete(&[item(r"D:\out\folder2"), remove.clone()])
                    .unwrap();
                let flags = FOF_SILENT | FOF_NOERRORUI | FOF_NOCONFIRMATION;
                let reply = delete(vec![remove], None, Deletion::Shell(flags), None).unwrap();
                sent.send(reply.result).unwrap();
            })
            .unwrap();
        assert_eq!(
            received.recv_timeout(timeout).unwrap(),
            Some(ActionResult::completed())
        );
        assert!(!other.exists());
        release.send(()).unwrap();
        finished.recv_timeout(timeout).unwrap();
        let _now_free = work().reserve_delete(&[item(r"C:\in")]).unwrap();
        assert!(matches!(
            copy.reserve_transfer(&sources, target),
            Err(ActionError::Busy)
        ));
    }
}
