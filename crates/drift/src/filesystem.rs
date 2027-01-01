mod navigation;
pub(crate) use navigation::ChildLocation;

use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use async_channel::{Receiver, Sender};
use drift_core::v1::{
    ActionError, ActionResult, ChildProbeResult, DirectoryBatch, DirectoryEntry, DirectoryError,
    ItemCommand, ItemKind, ItemTarget, ListDirectory, Location, MenuRequest, PathValue,
    TransferProgress, TransferResult, child_probe_result::Outcome,
};

use crate::{localization::Locale, menu::MenuContent, platform};

pub type Batch = Result<DirectoryBatch, DirectoryError>;
pub type ChildProbe = std::rc::Rc<
    dyn Fn(Location) -> futures_util::future::LocalBoxFuture<'static, ChildProbeResult>,
>;
// Readiness belongs to the worker, never to the serialized request.
type Scan = dyn Fn(ListDirectory, Option<Receiver<()>>) -> Result<Receiver<Batch>, DirectoryError>;

pub type OpenReply = Receiver<ActionResult>;
pub use drift_core::v1::file_transfer::Source as Transfer;

pub fn is_file_transfer(request: &Transfer) -> bool {
    matches!(
        request,
        Transfer::Drop(_) | Transfer::InternalDrop(_) | Transfer::PasteInto(_)
    )
}

#[derive(Clone, Default)]
pub struct TransferControl {
    cancelled: Arc<AtomicBool>,
    pub trace: Arc<TransferTrace>,
}

// Logs can observe milestones without retaining a cancellation handle,
// request, channel, receipt or clipboard object.
#[derive(Default)]
pub struct TransferTrace {
    pub worker: OnceLock<Instant>,
    pub effect: OnceLock<drift_core::v1::drop_items::Effect>,
    pub shell: OnceLock<Instant>,
    pub progress: OnceLock<Instant>,
    pub cancel_requested: OnceLock<Instant>,
    pub cancel_observed: OnceLock<Instant>,
}

impl TransferControl {
    pub fn request(&self) {
        self.trace.cancel_requested.get_or_init(Instant::now);
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn requested(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    // A UI redraw is not acknowledgement from the worker.
    pub fn observe_cancel(&self) -> bool {
        if !self.requested() {
            return false;
        }
        self.trace.cancel_observed.get_or_init(Instant::now);
        true
    }
}

// Progress is replaceable. Keep the terminal reply independent so a full
// progress channel can never delay or displace the result or its receipt.
pub struct TransferReply {
    pub result: Receiver<TransferResult>,
    pub progress: Option<Receiver<TransferProgress>>,
    pub control: TransferControl,
}

impl TransferReply {
    pub async fn wait(self, mut update: impl FnMut(TransferProgress)) -> TransferResult {
        use futures_util::FutureExt;
        if let Some(progress) = self.progress {
            loop {
                futures_util::select_biased! {
                    result = self.result.recv().fuse() => return result.unwrap_or_default(),
                    snapshot = progress.recv().fuse() => match snapshot {
                        Ok(value) => update(value),
                        Err(_) => break,
                    },
                }
            }
        }
        self.result.recv().await.unwrap_or_default()
    }
}

pub type ClipboardReply = Receiver<drift_core::v1::ClipboardWrite>;
type ShowMenu = dyn Fn(MenuRequest, Locale) -> Result<MenuContent, ActionError>;
type HostTask<T> = futures_util::future::LocalBoxFuture<'static, Result<T, ActionError>>;

/// Text-only clipboard requests. Native paths can contain non-Unicode names.
pub enum ClipboardText<'a> {
    Text(&'a str),
    Paths(&'a drift_core::v1::CopyPaths),
}

/// Keep OS effects outside the GPUI view. Tests can delay a reply without a
/// network connection and observe copy requests without opening the clipboard.
pub struct Host {
    pub analyze: Box<crate::index::analysis::Analyze>,
    pub analysis_files: Box<crate::index::analysis::files::Read>,
    pub size_cache: Option<crate::listing::SizeCache>,
    pub watches: Option<crate::changes::Watches>,
    pub icons: Option<std::rc::Rc<crate::icons::SystemIcons>>,
    pub places: crate::places::Places,
    pub shortcuts: Option<crate::shortcuts::Store>,
    #[cfg(feature = "onboarding")]
    pub favorites: fn() -> HostTask<drift_core::v1::Shortcuts>,
    pub pin_favorite: Box<dyn Fn(PathValue) -> HostTask<()>>,
    pub trash: fn() -> HostTask<drift_core::v1::TrashSnapshot>,
    pub scan: std::rc::Rc<Scan>,
    pub child_probe: ChildProbe,
    pub address_file: std::rc::Rc<dyn Fn(PathBuf) -> Receiver<bool>>,
    pub server_hints: fn(Vec<String>) -> Option<Receiver<drift_core::v1::ServerAddresses>>,
    pub search: Option<std::rc::Rc<crate::search::Provider>>,
    pub copy: Box<dyn Fn(ClipboardText<'_>) -> ActionResult>,
    pub can_paste: fn() -> bool,
    pub transfer: Box<dyn Fn(Transfer) -> Result<TransferReply, ActionError>>,
    pub item_command: Box<dyn Fn(ItemCommand) -> Result<ClipboardReply, ActionError>>,
    pub open: Box<dyn Fn(PathValue) -> Result<OpenReply, ActionError>>,
    pub terminal: Box<dyn Fn(drift_core::v1::OpenTerminal) -> Result<OpenReply, ActionError>>,
    pub menu: Box<ShowMenu>,
}

impl Host {
    pub fn system(
        window: &gpui_kit::Window,
        cx: &mut gpui_kit::Context<crate::explorer::Explorer>,
    ) -> Self {
        platform::watch_cut_items(cx);
        Self {
            analyze: crate::index::manager::Service::analyzer(cx),
            analysis_files: crate::index::manager::Service::analysis_files(cx),
            size_cache: crate::listing::SizeCache::system(),
            watches: Some(crate::changes::Watches::new(cx)),
            icons: crate::icons::SystemIcons::start(cx).map(std::rc::Rc::new),
            places: crate::places::Places::system(window, cx),
            shortcuts: crate::shortcuts::Store::for_user(),
            #[cfg(feature = "onboarding")]
            favorites: || Box::pin(platform::quick_access::folders()),
            pin_favorite: Box::new(|folder| Box::pin(platform::quick_access::pin(folder))),
            trash: || Box::pin(platform::trash::snapshot()),
            scan: std::rc::Rc::new(scan),
            child_probe: child_probes(),
            address_file: std::rc::Rc::new(address_file),
            server_hints: navigation::server_hints,
            search: crate::index::manager::Service::provider(cx),
            copy: Box::new(platform::copy_text),
            can_paste: platform::can_paste,
            transfer: Box::new(platform::transfers(window, cx)),
            item_command: Box::new(platform::item_commands(window)),
            open: Box::new(platform::open),
            terminal: Box::new(platform::open_terminal),
            menu: Box::new(platform::menu_provider(window)),
        }
    }

    pub fn list_items(&self, request: ListDirectory) -> Result<Receiver<Batch>, DirectoryError> {
        let ready = self.watches.as_ref().and_then(|w| w.subscribe(&request));
        (self.scan)(request, ready)
    }
}

pub fn item_target(path: &Path, directory: bool) -> ItemTarget {
    ItemTarget {
        path: Some(platform::encode(path.as_os_str())),
        expected_identity: None,
        kind: if directory {
            ItemKind::Folder
        } else {
            ItemKind::File
        }
        .into(),
    }
}

pub fn location(path: &Path) -> Location {
    platform::encode(path.as_os_str()).into()
}

pub fn path(location: &Location) -> Option<PathBuf> {
    platform::decode(location.path_value()?.as_ref()).map(PathBuf::from)
}

pub const PROBE_WORKERS: usize = 2;

// Speculation has its own bounded workers. An explicit open or expansion
// never waits behind them, even if a remote read is stuck inside the OS.
fn child_probes() -> ChildProbe {
    let (send, jobs) =
        async_channel::bounded::<(Location, Sender<ChildProbeResult>)>(PROBE_WORKERS);
    for n in 0..PROBE_WORKERS {
        let jobs = jobs.clone();
        let _ = thread::Builder::new()
            .name(format!("tree-probe-{n}"))
            .spawn(move || {
                platform::background_worker();
                while let Ok((path, reply)) = jobs.recv_blocking() {
                    if !reply.is_closed() {
                        let outcome = has_children(&path, || reply.is_closed())
                            .unwrap_or_else(|error| Outcome::Failed(error.into()));
                        let result = ChildProbeResult {
                            outcome: Some(outcome),
                        };
                        let _ = reply.try_send(result);
                    }
                }
            });
    }
    std::rc::Rc::new(move |folder| {
        let send = send.clone();
        Box::pin(async move {
            let (reply, result) = async_channel::bounded(1);
            let _ = send.send((folder, reply)).await;
            result.recv().await.unwrap_or(ChildProbeResult {
                outcome: Some(Outcome::Failed(DirectoryError::Io.into())),
            })
        })
    })
}

fn has_children(
    folder: &Location,
    cancelled: impl Fn() -> bool,
) -> Result<Outcome, DirectoryError> {
    let path = path(folder).ok_or(DirectoryError::UnsupportedLocation)?;
    if let Some(server) = platform::server(&path) {
        let found = platform::has_shares(server, &cancelled)?;
        return Ok(if cancelled() {
            Outcome::Cancelled(Default::default())
        } else {
            Outcome::HasChildren(found)
        });
    }
    if !path.is_absolute() {
        return Err(DirectoryError::UnsupportedLocation);
    }
    for entry in fs::read_dir(path).map_err(classify)? {
        if cancelled() {
            return Ok(Outcome::Cancelled(Default::default()));
        }
        let metadata = entry.map_err(classify)?.metadata().map_err(classify)?;
        let row = platform::entry_metadata(&metadata);
        if row.directory && row.visible_in_folder() {
            return Ok(Outcome::HasChildren(true));
        }
    }
    Ok(Outcome::HasChildren(false))
}

#[test]
fn child_probe_stops_at_the_first_folder_and_distinguishes_failed_reads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let first = root.join("첫 폴더");
    assert_eq!(
        has_children(&location(&first), || false),
        Err(DirectoryError::NotFound)
    );
    fs::create_dir(&first).unwrap();
    fs::create_dir(root.join("두 번째")).unwrap();
    fs::write(first.join("file"), []).unwrap();
    assert_eq!(
        has_children(&location(&first), || false),
        Ok(Outcome::HasChildren(false))
    );
    assert!(matches!(
        has_children(&location(root), || true),
        Ok(Outcome::Cancelled(_))
    ));
    // Every entry in root is a directory. A second visit is unnecessary.
    let visited = std::cell::Cell::new(false);
    assert_eq!(
        has_children(&location(root), || visited.replace(true)),
        Ok(Outcome::HasChildren(true))
    );
}

#[cfg(test)]
pub fn populated_folders() -> ChildProbe {
    std::rc::Rc::new(|_| {
        Box::pin(async {
            ChildProbeResult {
                outcome: Some(Outcome::HasChildren(true)),
            }
        })
    })
}

pub(crate) const DIRECTORY_LIMIT: usize = 4;

// Only a confirmed file should be launched. Let normal navigation report
// missing or inaccessible destinations. Share the directory I/O budget.
pub(crate) fn address_file(path: PathBuf) -> Receiver<bool> {
    let (tx, rx) = async_channel::bounded(1);
    directory_worker("address-file".into(), path, tx, None, |path, tx, _slot| {
        let _ = tx.try_send(path.is_file());
    });
    rx
}

/// Waiting for a watch or a free slot takes no native worker. A blocked
/// OS call keeps its slot until it actually returns, even after cancellation.
pub(crate) fn directory_worker<T: Send + 'static>(
    name: String,
    folder: PathBuf,
    output: Sender<T>,
    ready: Option<Receiver<()>>,
    run: impl FnOnce(PathBuf, Sender<T>, smol::lock::SemaphoreGuard<'static>) + Send + 'static,
) {
    let slots = platform::directory_slots(&folder);
    bounded_worker(name, slots, output, ready, move |tx, slot| {
        run(folder, tx, slot)
    });
}

pub(crate) fn bounded_worker<T: Send + 'static>(
    name: String,
    slots: &'static smol::lock::Semaphore,
    output: Sender<T>,
    ready: Option<Receiver<()>>,
    run: impl FnOnce(Sender<T>, smol::lock::SemaphoreGuard<'static>) + Send + 'static,
) {
    let start = move |output: Sender<T>, slot| {
        // Spawn failure drops the sender (read error) or the watch gate
        // (continue without a watch), just like an early worker exit.
        let _ = thread::Builder::new().name(name).spawn(move || {
            if !output.is_closed() {
                run(output, slot);
            }
        });
    };
    if ready.as_ref().is_none_or(Receiver::is_closed)
        && let Some(slot) = slots.try_acquire()
    {
        return start(output, slot);
    }
    smol::spawn(async move {
        let cancelled = async {
            output.closed().await;
            None
        };
        let available = async {
            // Never hold the slot needed by the registration we depend on.
            if let Some(ready) = ready {
                let _ = ready.recv().await;
            }
            Some(slots.acquire().await)
        };
        if let Some(slot) = smol::future::or(cancelled, available).await {
            start(output, slot);
        }
    })
    .detach();
}

pub fn scan(
    request: ListDirectory,
    ready: Option<Receiver<()>>,
) -> Result<Receiver<Batch>, DirectoryError> {
    scan_with(request, ready, enumerate)
}

pub(crate) fn scan_with(
    request: ListDirectory,
    ready: Option<Receiver<()>>,
    read: impl FnOnce(&Path, u64, &Sender<Batch>) -> Result<(), DirectoryError> + Send + 'static,
) -> Result<Receiver<Batch>, DirectoryError> {
    let folder = request
        .location
        .as_ref()
        .and_then(path)
        .ok_or(DirectoryError::UnsupportedLocation)?;
    let id = request.request_id;
    let (tx, rx) = async_channel::bounded(2);
    directory_worker(
        format!("directory-{id}"),
        folder,
        tx,
        ready,
        move |folder, tx, _slot| {
            if let Err(error) = read(&folder, id, &tx) {
                let _ = tx.send_blocking(Err(error));
            }
        },
    );
    Ok(rx)
}

#[test]
fn cancelled_reads_leave_the_watch_and_worker_queues_without_starting_io() {
    use std::sync::mpsc::{self, RecvTimeoutError::Disconnected};
    let (release, blocked) = async_channel::bounded::<()>(1);
    let read = |path: &str, ready| {
        let (started, state) = mpsc::channel();
        let blocked = blocked.clone();
        let request = ListDirectory {
            request_id: 1,
            location: Some(location(Path::new(path))),
        };
        let result = scan_with(request, ready, move |_, _, _| {
            let _ = started.send(());
            let _ = blocked.recv_blocking();
            Ok(())
        })
        .unwrap();
        (result, state)
    };
    // Disconnection proves the callback was discarded while its gate was
    // still shut. The timeout only guards against a deadlock.
    let limit = Duration::from_secs(3);
    let (_armed, ready) = async_channel::bounded(1);
    let (pending, state) = read(r"Q:\waiting", Some(ready));
    drop(pending);
    assert_eq!(state.recv_timeout(limit), Err(Disconnected));

    for _ in 0..DIRECTORY_LIMIT {
        let (pending, state) = read(r"Q:\blocked", None);
        state.recv_timeout(limit).unwrap();
        drop(pending); // Already inside a synchronous OS call.
    }
    let (queued, state) = read(r"\\?\q:\queued", None);
    let (_local, other_drive) = read(r"R:\local", None);
    other_drive.recv_timeout(limit).unwrap();
    drop(queued);
    assert_eq!(state.recv_timeout(limit), Err(Disconnected));

    let (_retry, started) = read(r"Q:\retry", None);
    drop(release);
    started.recv_timeout(limit).unwrap();
}

fn enumerate(folder: &Path, request_id: u64, tx: &Sender<Batch>) -> Result<(), DirectoryError> {
    if let Some(server) = platform::server(folder) {
        return platform::shares(server, request_id, tx);
    }
    if !folder.is_absolute() {
        return Err(DirectoryError::UnsupportedLocation);
    }
    let mut entries = Vec::new();
    let mut limit = 64;
    let mut since = Instant::now();
    let items: Box<dyn Iterator<Item = io::Result<DirectoryEntry>>> =
        if let Some(items) = platform::entries(folder, || tx.is_closed()) {
            Box::new(items)
        } else if tx.is_closed() {
            return Ok(());
        } else {
            Box::new(
                fs::read_dir(folder)
                    .map_err(classify)?
                    .map(|item| item.map(record)),
            )
        };
    for (index, item) in items.enumerate() {
        if tx.is_closed() {
            return Ok(());
        }
        let mut item = item.map_err(classify)?;
        item.ordinal = index as u64;
        entries.push(item);

        if entries.len() < limit && since.elapsed() < Duration::from_millis(80) {
            continue;
        }
        let batch = DirectoryBatch {
            request_id,
            entries: std::mem::take(&mut entries),
            complete: false,
        };
        if tx.send_blocking(Ok(batch)).is_err() {
            return Ok(());
        }
        limit = (limit * 2).min(16384);
        since = Instant::now();
    }
    let _ = tx.send_blocking(Ok(DirectoryBatch {
        request_id,
        entries,
        complete: true,
    }));
    Ok(())
}

fn record(entry: DirEntry) -> DirectoryEntry {
    record_name(&entry.file_name(), entry.metadata().ok())
}

pub(crate) fn record_name(
    name: &std::ffi::OsStr,
    metadata: Option<fs::Metadata>,
) -> DirectoryEntry {
    let attributes = metadata
        .as_ref()
        .map(platform::entry_metadata)
        .unwrap_or_else(|| DirectoryEntry {
            may_be_placeholder: true,
            ..Default::default()
        });
    let modified_unix_ms = metadata
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|span| span.as_millis() as i64);
    DirectoryEntry {
        name: Some(platform::encode(name)),
        size_bytes: metadata.filter(|_| !attributes.directory).map(|m| m.len()),
        modified_unix_ms,
        ..attributes
    }
}

pub(crate) fn classify(error: io::Error) -> DirectoryError {
    if let Some(specific) = error.raw_os_error().and_then(platform::native_error) {
        return specific;
    }
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => DirectoryError::NotFound,
        io::ErrorKind::PermissionDenied => DirectoryError::AccessDenied,
        io::ErrorKind::TimedOut => DirectoryError::TimedOut,
        io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::NotConnected => DirectoryError::Disconnected,
        _ => DirectoryError::Io,
    }
}
