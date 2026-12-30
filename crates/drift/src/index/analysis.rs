//! One explicit analysis. Read each directory once, then fold the verified
//! directory totals back into their parents. Never retain individual files.
pub(crate) mod files;
pub(crate) mod usage;

use super::{LocalIndex, absolute};
use crate::{
    filesystem,
    platform::{
        self,
        index::{self, Changes, Reader, SizeEntry},
    },
};
use async_channel::{Receiver, Sender};
use drift_core::v1::{
    AnalysisBranch, AnalysisNode, AnalysisPreview, AnalysisProgress, AnalysisRoot, AnalyzeFolders,
    DirectoryError, Empty, EntryIdentity, FolderAnalysisEvent, FolderMeasurement, FolderSize,
    FolderTotals, IndexOmission, ItemKind, ItemTarget, folder_analysis_event::Update,
    index_coverage::Freshness,
};
use drift_index::Sum;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant, SystemTime},
};

type Reply = Receiver<FolderAnalysisEvent>;
pub(crate) type Analyze = dyn Fn(AnalyzeFolders) -> Result<Reply, DirectoryError>;

pub(crate) fn start(request: AnalyzeFolders) -> Result<Reply, DirectoryError> {
    start_with_index(request, None)
}

// The scope owner can supply an already tracked index. A manual command never
// starts indexing, waits for an index writer, or changes the indexed scope.
pub(super) fn start_with_index(
    request: AnalyzeFolders,
    source: Option<Arc<Mutex<LocalIndex>>>,
) -> Result<Reply, DirectoryError> {
    if !request.valid() {
        return Err(DirectoryError::UnsupportedLocation);
    }
    let (tx, rx) = async_channel::bounded(4);
    Scan {
        request,
        next: 0,
        source,
    }
    .schedule(tx);
    Ok(rx)
}

struct Scan {
    request: AnalyzeFolders,
    next: usize,
    source: Option<Arc<Mutex<LocalIndex>>>,
}

impl Scan {
    // Continue in selection order. A request spanning drives never waits for
    // a different drive while holding the previous drive's permits.
    fn schedule(mut self, tx: Sender<FolderAnalysisEvent>) {
        const NAME: &str = "drift-folder-analysis";
        let root = self.request.folders[self.next]
            .path
            .as_ref()
            .and_then(absolute);
        let drive = platform::AnalysisDrive::of(root.as_deref());
        filesystem::bounded_worker(NAME.into(), drive.slot(), tx, None, move |tx, volume| {
            let limits = drive.limits();
            let run = move |tx: Sender<FolderAnalysisEvent>, slot| {
                self.run(drive, limits.readers, &tx);
                drop((slot, volume));
                if self.next < self.request.folders.len() && !tx.is_closed() {
                    self.schedule(tx);
                }
            };
            // Reuse the probe thread in the common case. A queued analysis
            // keeps only its drive permit until a worker can actually start.
            if let Some(slot) = limits.slot.try_acquire() {
                run(tx, slot);
            } else {
                filesystem::bounded_worker(NAME.into(), &limits.slot, tx, None, run);
            }
        });
    }

    fn run(
        &mut self,
        drive: platform::AnalysisDrive,
        readers: usize,
        tx: &Sender<FolderAnalysisEvent>,
    ) {
        if tx.is_closed() {
            return;
        }
        // Only the entire request can use one index revision. Once we fall
        // back to manual reads, never retry the index for a later drive.
        if !self.request.force_rescan
            && let Some(source) = self.source.take()
            && let Some(events) = source
                .try_lock()
                .ok()
                .and_then(|mut index| index.capture(&self.request, tx))
        {
            for event in events {
                if tx.send_blocking(event).is_err() {
                    break;
                }
            }
            self.next = self.request.folders.len();
            return;
        }

        let mut pool = None;
        while let Some(target) = self.request.folders.get(self.next) {
            if tx.is_closed() {
                break;
            }
            let root = target.path.as_ref().and_then(absolute);
            if platform::AnalysisDrive::of(root.as_deref()) != drive {
                break;
            }
            let progress = Progress {
                request: self.request.request_id,
                index: self.next as u32,
                tx,
                start: Instant::now(),
                visited: AtomicU64::new(0),
                interval: AtomicU64::new(0),
            };
            let result = root
                .ok_or(DirectoryError::UnsupportedLocation)
                .and_then(|root| measure(target, root, &progress, &mut pool, readers));
            let update = match result {
                Ok(Some(tree)) => Update::Tree(tree),
                Ok(None) => Update::Cancelled(Empty {}),
                Err(error) => Update::Failed(error.into()),
            };
            if tx.send_blocking(progress.event(update)).is_err() {
                break;
            }
            self.next += 1;
        }
    }
}

struct Progress<'a> {
    request: u64,
    index: u32,
    tx: &'a Sender<FolderAnalysisEvent>,
    start: Instant,
    visited: AtomicU64,
    interval: AtomicU64,
}

impl Progress<'_> {
    fn event(&self, update: Update) -> FolderAnalysisEvent {
        FolderAnalysisEvent {
            request_id: self.request,
            target_index: self.index,
            update: Some(update),
        }
    }

    fn measured(
        &self,
        measurements: Vec<FolderMeasurement>,
        preview: Option<AnalysisPreview>,
    ) -> bool {
        (measurements.is_empty() && preview.is_none())
            || self
                .tx
                .send_blocking(self.event(Update::Progress(AnalysisProgress {
                    visited: self.visited.load(Ordering::Relaxed),
                    measurements,
                    preview,
                })))
                .is_ok()
    }

    fn add(&self, count: u64) {
        let total = self.visited.fetch_add(count, Ordering::Relaxed) + count;
        let interval = (self.start.elapsed().as_millis() / BATCH_INTERVAL.as_millis()) as u64;
        if interval > self.interval.load(Ordering::Relaxed)
            && self.interval.fetch_max(interval, Ordering::Relaxed) < interval
        {
            let _ = self
                .tx
                .try_send(self.event(Update::Progress(AnalysisProgress {
                    visited: total,
                    measurements: vec![],
                    preview: None,
                })));
        }
    }
}

#[derive(Default)]
struct Folder {
    id: usize,
    parent: usize,
    path: PathBuf,
    expected: Option<Vec<u8>>,
    identity: Option<EntryIdentity>,
    direct: FolderTotals,
    sum: Sum,
}

impl Folder {
    fn read(
        &mut self,
        reader: &mut Reader,
        progress: &Progress<'_>,
    ) -> Result<Vec<Folder>, DirectoryError> {
        let mut children = Vec::new();
        let cancelled = || progress.tx.is_closed();
        if cancelled() {
            return Ok(children);
        }
        let mut count = 0;
        let read = (|| -> std::io::Result<()> {
            for row in reader.sizes(&self.path, self.expected.as_deref(), cancelled)? {
                match row? {
                    SizeEntry::Link => {}
                    SizeEntry::Unavailable => self.sum.omit(IndexOmission::Unavailable),
                    SizeEntry::File(size) => self.sum.count_file(size),
                    SizeEntry::Folder {
                        name,
                        object,
                        identity,
                    } => {
                        self.sum.folder();
                        children.push(Folder {
                            parent: self.id,
                            path: self.path.join(name),
                            expected: Some(object),
                            identity: Some(identity),
                            ..Default::default()
                        });
                    }
                }
                count += 1;
                if count == 128 {
                    progress.add(count);
                    count = 0;
                    if cancelled() {
                        break;
                    }
                }
            }
            Ok(())
        })();
        progress.add(count);
        if let Err(error) = read {
            if self.id == 0 {
                return Err(filesystem::classify(error));
            }
            self.sum.omit(super::collect::omission(&error));
        }
        self.direct = self.sum.totals();
        if self.direct.files == 0 {
            self.expected = None;
        } else if self.id == 0 {
            self.expected = reader.root_object_id().map(<[u8]>::to_vec);
        }
        Ok(children)
    }

    fn result(&self, freshness: Freshness) -> FolderSize {
        FolderSize {
            folder_id: self.id as u64,
            name: if self.id == 0 {
                None
            } else {
                self.path.file_name().map(platform::encode)
            },
            direct: Some(self.direct),
            subtree: Some(self.sum.totals()),
            coverage: Some(self.sum.coverage(freshness)),
        }
    }
}

const BATCH_INTERVAL: Duration = Duration::from_millis(120);
// Bound the amount of work passed to one UI update even on fast disks.
const MAX_BATCH: usize = 4096;

// Only open folders need an accumulator between batches. Fold each batch
// from children to parents once. Never send files or re-add closed subtrees.
#[derive(Default)]
struct Preview {
    direct: FolderTotals,
    total: FolderTotals,
    open: HashMap<usize, AnalysisBranch>,
    pending: BTreeMap<usize, FolderTotals>,
    changed: bool,
}

fn add_totals(sum: &mut FolderTotals, delta: FolderTotals) {
    sum.logical_bytes = sum.logical_bytes.saturating_add(delta.logical_bytes);
    sum.files = sum.files.saturating_add(delta.files);
    sum.folders = sum.folders.saturating_add(delta.folders);
}

impl Preview {
    fn observe(&mut self, folder: &Folder, children: &[Folder]) {
        self.changed = true;
        add_totals(&mut self.total, folder.direct);
        if folder.id == 0 {
            self.direct = folder.direct;
        } else {
            self.open.get_mut(&folder.id).unwrap().direct = Some(folder.direct);
            add_totals(self.pending.entry(folder.id).or_default(), folder.direct);
        }
        for child in children {
            self.pending.entry(child.id).or_default();
            self.open.insert(
                child.id,
                AnalysisBranch {
                    folder_id: child.id as u64,
                    parent_id: folder.id as u64,
                    name: child.path.file_name().map(platform::encode),
                    ..Default::default()
                },
            );
        }
    }

    fn take(&mut self) -> Option<AnalysisPreview> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let mut branches = Vec::with_capacity(self.pending.len());
        while let Some((id, delta)) = self.pending.pop_last() {
            let row = self.open.get_mut(&id).unwrap();
            add_totals(row.observed.get_or_insert_default(), delta);
            if row.parent_id != 0 {
                add_totals(
                    self.pending.entry(row.parent_id as usize).or_default(),
                    delta,
                );
            }
            if row.coverage.is_some() {
                branches.push(self.open.remove(&id).unwrap());
            } else {
                branches.push(AnalysisBranch {
                    name: row.name.take(),
                    ..row.clone()
                });
            }
        }
        branches.reverse();
        Some(AnalysisPreview {
            direct: Some(self.direct),
            observed: Some(self.total),
            branches,
        })
    }
}

struct Analysis<'a> {
    root: &'a Path,
    progress: &'a Progress<'a>,
    watch: Option<Changes>,
    changed: HashSet<PathBuf>,
    next_id: usize,
    // Only directories with outstanding children need an accumulator.
    waiting: HashMap<usize, (Folder, usize)>,
    ready: Vec<Folder>,
    tree: AnalysisRoot,
    last_batch: Instant,
    preview: Preview,
}

impl Analysis<'_> {
    fn accept(&mut self, mut folder: Folder, children: &mut [Folder]) {
        for child in children.iter_mut() {
            self.next_id += 1;
            child.id = self.next_id;
        }
        self.preview.observe(&folder, children);
        if !children.is_empty() {
            self.waiting.insert(folder.id, (folder, children.len()));
            return;
        }
        // The last child closes its parent. Walk up without recursing, even
        // for a long chain. Siblings elsewhere in the tree never block this.
        loop {
            let parent_id = folder.parent;
            let root = folder.id == 0;
            if !root {
                let (parent, remaining) = self.waiting.get_mut(&parent_id).unwrap();
                parent.sum.include(&folder.sum);
                *remaining -= 1;
            }
            self.ready.push(folder);
            if root || self.waiting[&parent_id].1 != 0 {
                break;
            }
            folder = self.waiting.remove(&parent_id).unwrap().0;
        }
    }

    fn observe_changes(&mut self) {
        let Some(paths) = self.watch.as_ref().and_then(Changes::take) else {
            self.watch = None;
            return;
        };
        // A descendant may have been published before its parent changed.
        // Remember affected ancestors for later batches and the final page.
        for path in paths {
            for parent in path.ancestors().take_while(|p| p.starts_with(self.root)) {
                if !self.changed.insert(parent.to_owned()) {
                    break;
                }
            }
        }
    }

    fn freshness(&self, path: &Path) -> Freshness {
        if self.watch.is_none() {
            Freshness::Recheck
        } else if self.changed.contains(path) {
            Freshness::Pending
        } else {
            Freshness::Current
        }
    }

    fn flush(&mut self) -> bool {
        self.observe_changes();
        let observed = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let mut samples = Vec::with_capacity(self.ready.len());
        while let Some(mut folder) = self.ready.pop() {
            let freshness = self.freshness(&folder.path);
            if self.tree.nodes.len() <= folder.id {
                self.tree
                    .nodes
                    .resize_with(folder.id + 1, AnalysisNode::default);
            }
            self.tree.nodes[folder.id] = AnalysisNode {
                parent_id: folder.parent as u64,
                size: Some(folder.result(freshness)),
                directory_object_id: folder.expected.take().unwrap_or_default(),
            };
            if folder.id != 0 {
                self.preview.open.get_mut(&folder.id).unwrap().coverage =
                    Some(folder.sum.coverage(freshness));
                self.preview.pending.entry(folder.id).or_default();
                self.preview.changed = true;
            }
            if let (Some(identity), Some(parent)) = (folder.identity.take(), folder.path.parent()) {
                samples.push(FolderMeasurement {
                    parent: Some(platform::encode(parent.as_os_str())),
                    identity: Some(identity),
                    logical_bytes: folder.sum.totals().logical_bytes,
                    observed_unix_ms: observed,
                    coverage: Some(folder.sum.coverage(freshness)),
                });
            }
            self.tree.observed_unix_ms = observed;
        }
        self.last_batch = Instant::now();
        self.progress.measured(samples, self.preview.take())
    }

    fn parallel(
        &mut self,
        pool: &rayon::ThreadPool,
        reader: &Reader,
        pending: Vec<Folder>,
    ) -> Result<(), DirectoryError> {
        let progress = self.progress;
        pool.in_place_scope(|scope| {
            let (jobs, inputs) = async_channel::unbounded::<Folder>();
            let (done, results) = mpsc::sync_channel(pool.current_num_threads() * 2);
            for _ in 0..pool.current_num_threads() {
                let inputs = inputs.clone();
                let done = done.clone();
                scope.spawn(move |_| {
                    let mut reader = Reader::default();
                    while let Ok(mut folder) = inputs.recv_blocking() {
                        if progress.tx.is_closed() {
                            break;
                        }
                        let children = folder.read(&mut reader, progress);
                        if done.send((folder, children)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop((inputs, done));
            let enqueue = |folders: Vec<Folder>| {
                for folder in folders {
                    jobs.try_send(folder).map_err(|_| DirectoryError::Io)?;
                }
                Ok::<_, DirectoryError>(())
            };
            enqueue(pending)?;
            while !self.waiting.is_empty() && !progress.tx.is_closed() {
                let remaining = BATCH_INTERVAL.saturating_sub(self.last_batch.elapsed());
                if self.preview.changed && (remaining.is_zero() || self.ready.len() >= MAX_BATCH) {
                    if !reader.same_root(self.root) {
                        return Err(DirectoryError::NotFound);
                    }
                    if !self.flush() {
                        break;
                    }
                    continue;
                }
                // Flush completed siblings even if all remaining reads stall.
                let (folder, children) = if !self.preview.changed {
                    results.recv().map_err(|_| DirectoryError::Io)?
                } else {
                    match results.recv_timeout(remaining) {
                        Ok(result) => result,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => return Err(DirectoryError::Io),
                    }
                };
                let mut children = children?;
                self.accept(folder, &mut children);
                enqueue(children)?;
            }
            Ok(())
        })
    }
}

fn measure(
    target: &ItemTarget,
    root: PathBuf,
    progress: &Progress<'_>,
    pool: &mut Option<rayon::ThreadPool>,
    readers: usize,
) -> Result<Option<AnalysisRoot>, DirectoryError> {
    index::check_target(&root, target)?;
    if progress.tx.is_closed() {
        return Ok(None);
    }
    let mut scan = Analysis {
        root: &root,
        progress,
        watch: Changes::start(&root, &HashSet::new()).ok(),
        changed: HashSet::new(),
        next_id: 0,
        waiting: HashMap::new(),
        ready: Vec::new(),
        tree: AnalysisRoot {
            target: Some(target.clone()),
            ..Default::default()
        },
        last_batch: progress.start,
        preview: Preview::default(),
    };
    let mut reader = Reader::default();
    let mut pending = vec![Folder {
        path: root.clone(),
        identity: target
            .expected_identity
            .as_deref()
            .cloned()
            .or_else(|| index::folder_identity(&root)),
        ..Default::default()
    }];
    // A chain of single folders never starts a pool.
    while pending.len() == 1 {
        if progress.tx.is_closed() {
            return Ok(None);
        }
        let mut folder = pending.pop().unwrap();
        pending = folder.read(&mut reader, progress)?;
        let first = folder.id == 0;
        scan.accept(folder, &mut pending);
        if !pending.is_empty() && (first || scan.last_batch.elapsed() >= BATCH_INTERVAL) {
            if !reader.same_root(&root) {
                return Err(DirectoryError::NotFound);
            }
            if !first {
                scan.last_batch = Instant::now();
            }
            if !progress.measured(vec![], scan.preview.take()) {
                return Ok(None);
            }
        }
    }
    if !pending.is_empty() {
        if pool.is_none() {
            *pool = Some(
                rayon::ThreadPoolBuilder::new()
                    .num_threads(readers)
                    .thread_name(|i| format!("drift-usage-{i}"))
                    .build()
                    .map_err(|_| DirectoryError::Io)?,
            );
        }
        scan.parallel(pool.as_ref().unwrap(), &reader, pending)?;
    }
    if progress.tx.is_closed() {
        return Ok(None);
    }
    index::check_target(&root, target)?;
    if !reader.same_root(&root) {
        return Err(DirectoryError::NotFound);
    }
    if !scan.flush() {
        return Ok(None);
    }
    if scan.watch.is_none() {
        for node in &mut scan.tree.nodes {
            node.size
                .as_mut()
                .unwrap()
                .coverage
                .as_mut()
                .unwrap()
                .freshness = Freshness::Recheck.into();
        }
    } else if !scan.changed.is_empty() {
        // The set includes ancestors, so unchanged branches need no paths.
        let mut paths = HashMap::new();
        for (id, node) in scan.tree.nodes.iter_mut().enumerate() {
            let size = node.size.as_mut().unwrap();
            let path = if id == 0 {
                root.clone()
            } else if let Some(parent) = paths.get(&node.parent_id) {
                Path::new(parent).join(platform::decode(size.name.as_ref().unwrap()).unwrap())
            } else {
                continue;
            };
            if scan.changed.contains(&path) {
                paths.insert(id as u64, path);
                size.coverage.as_mut().unwrap().freshness = Freshness::Pending.into();
            }
        }
    }
    Ok(Some(scan.tree))
}

fn root_measurement(root: &AnalysisRoot) -> Option<FolderMeasurement> {
    let target = root.target.as_ref()?;
    let path = target.path.as_ref().and_then(absolute)?;
    let node = root.nodes.first()?;
    let size = node.size.as_ref()?;
    Some(FolderMeasurement {
        identity: Some(
            target
                .expected_identity
                .as_deref()
                .cloned()
                .or_else(|| index::folder_identity(&path))?,
        ),
        parent: Some(platform::encode(path.parent()?.as_os_str())),
        logical_bytes: size.subtree?.logical_bytes,
        observed_unix_ms: root.observed_unix_ms,
        coverage: size.coverage.clone(),
    })
}

impl LocalIndex {
    // All targets use one observed revision, or all are read directly. Never
    // turn an ONCE snapshot or a scope with intentional holes into a live one.
    fn capture(
        &mut self,
        request: &AnalyzeFolders,
        tx: &Sender<FolderAnalysisEvent>,
    ) -> Option<Vec<FolderAnalysisEvent>> {
        let snapshot = self.snapshot();
        if !self.ready_for_analysis() {
            return None;
        }
        let mut events = Vec::new();
        for (i, target) in request.folders.iter().enumerate() {
            let path = target.path.as_ref().and_then(absolute)?;
            let id = self.folder_id(path.strip_prefix(&self.root).ok()?)?;
            if target.kind() != ItemKind::Folder
                || tx.is_closed()
                || !self.engine.size(id)?.coverage?.is_complete_and_current()
            {
                return None;
            }
            index::check_target(&path, target).ok()?;
            let root = self.analysis_root(id, target, &snapshot, || tx.is_closed())?;
            let event = |update| FolderAnalysisEvent {
                request_id: request.request_id,
                target_index: i as u32,
                update: Some(update),
            };
            if let Some(measurement) = root_measurement(&root) {
                events.push(event(Update::Progress(AnalysisProgress {
                    visited: 0,
                    measurements: vec![measurement],
                    preview: None,
                })));
            }
            events.push(event(Update::Tree(root)));
        }
        self.ready_for_analysis().then_some(events)
    }

    fn analysis_root(
        &self,
        id: super::Id,
        target: &ItemTarget,
        snapshot: &drift_core::v1::IndexSnapshot,
        cancelled: impl Fn() -> bool,
    ) -> Option<AnalysisRoot> {
        let mut nodes = Vec::new();
        let mut pending = vec![(id, 0)];
        while let Some((source, parent_id)) = pending.pop() {
            if cancelled() {
                return None;
            }
            let mut size = self.engine.size(source)?;
            let local_id = nodes.len() as u64;
            size.folder_id = local_id;
            if local_id == 0 {
                size.name = None;
            }
            nodes.push(AnalysisNode {
                parent_id,
                directory_object_id: if size.direct?.files == 0 {
                    vec![]
                } else {
                    self.folder_object(source)?.to_vec()
                },
                size: Some(size),
            });
            pending.extend(
                self.engine
                    .child_folders(source)
                    .map(|child| (child, local_id)),
            );
        }
        Some(AnalysisRoot {
            target: Some(target.clone()),
            observed_unix_ms: snapshot.observed_unix_ms,
            revision: snapshot.revision.clone(),
            nodes,
        })
    }

    fn ready_for_analysis(&self) -> bool {
        self.current_for_usage() && self.reader.same_root(&self.root)
    }

    fn current_for_usage(&self) -> bool {
        self.recursive
            && self.filters.is_empty()
            && !self.engine.scanning()
            && self.engine.freshness() == Freshness::Current
            && self.changes.as_ref().and_then(Changes::pending) == Some(false)
    }
}

#[test]
fn stalled_share_in_a_mixed_request_releases_the_local_analysis_slot() {
    let dir = tempfile::tempdir().unwrap();
    let local = filesystem::item_target(dir.path(), true);
    // A bare server is rejected without contacting a network. Pause the
    // consumer with more replies than the bounded channel can hold, keeping
    // the share worker occupied until the other tab has finished.
    let server = filesystem::item_target(Path::new(r"\\offline"), true);
    let mut folders = vec![local.clone()];
    folders.extend(std::iter::repeat_n(server, 8));
    folders.push(local.clone());
    let request = |request_id, folders| {
        start(AnalyzeFolders {
            request_id,
            folders,
            force_rescan: true,
        })
        .unwrap()
    };
    let next = |rx: &Reply| {
        smol::block_on(smol::future::or(
            async {
                loop {
                    let event = rx.recv().await.unwrap();
                    if !matches!(event.update, Some(Update::Progress(_))) {
                        return event;
                    }
                }
            },
            async {
                smol::Timer::after(Duration::from_secs(5)).await;
                panic!("a different volume blocked the analysis");
            },
        ))
    };
    let comparison = request(1, folders);
    assert!(matches!(next(&comparison).update, Some(Update::Tree(_))));
    let failed = next(&comparison);
    assert_eq!(failed.target_index, 1);
    assert_eq!(
        failed.update,
        Some(Update::Failed(DirectoryError::UnsupportedLocation.into()))
    );

    let independent = request(2, vec![local]);
    let ready = next(&independent);
    assert_eq!((ready.request_id, ready.target_index), (2, 0));
    assert!(matches!(ready.update, Some(Update::Tree(_))));

    for index in 2..=8 {
        assert_eq!(next(&comparison).target_index, index);
    }
    let last = next(&comparison);
    assert_eq!((last.request_id, last.target_index), (1, 9));
    assert!(matches!(last.update, Some(Update::Tree(_))));
}

#[test]
fn live_tree_propagates_each_new_direct_count_once_through_open_ancestors() {
    let mut preview = Preview::default();
    let folder = |id, parent, name: &str| Folder {
        id,
        parent,
        path: PathBuf::from(name),
        direct: FolderTotals {
            logical_bytes: 7,
            files: 1,
            folders: 1,
        },
        ..Default::default()
    };
    let [root, child, leaf] = [
        folder(0, 0, "root"),
        folder(1, 0, "child"),
        folder(2, 1, "leaf"),
    ];
    preview.observe(&root, std::slice::from_ref(&child));
    preview.observe(&child, std::slice::from_ref(&leaf));
    let first = preview.take().unwrap();
    assert_eq!(first.branches[1].parent_id, 1);
    assert_eq!(first.branches[0].observed.unwrap().logical_bytes, 7);
    preview.observe(&leaf, &[]);
    let second = preview.take().unwrap();
    assert_eq!(second.observed.unwrap().logical_bytes, 21);
    assert_eq!(second.branches[0].observed.unwrap().logical_bytes, 14);
    assert_eq!(second.branches[1].observed.unwrap().logical_bytes, 7);
    assert!(second.branches.iter().all(|b| b.name.is_none()));
    assert!(preview.take().is_none());
}

#[test]
fn manual_analysis_publishes_a_closed_branch_once_before_the_root() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        let path = dir.path().join(name);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("item"), [1; 7]).unwrap();
    }
    let (tx, rx) = async_channel::unbounded();
    let progress = Progress {
        request: 1,
        index: 0,
        tx: &tx,
        // Make the first child due immediately, without a wall-clock sleep.
        start: Instant::now() - BATCH_INTERVAL,
        visited: AtomicU64::new(0),
        interval: AtomicU64::new(0),
    };
    let tree = measure(
        &filesystem::item_target(dir.path(), true),
        dir.path().to_owned(),
        &progress,
        &mut None,
        platform::AnalysisDrive::of(Some(dir.path()))
            .limits()
            .readers,
    )
    .unwrap()
    .unwrap();
    let mut previews = Vec::new();
    let mut batches = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|event| {
        let Update::Progress(batch) = event.update.unwrap() else {
            panic!()
        };
        if let Some(preview) = batch.preview {
            previews.push(preview);
        }
        (!batch.measurements.is_empty()).then_some(batch.measurements)
    });
    let mut prior = batches.next().unwrap();
    assert_eq!(prior.len(), 1);
    assert_eq!(prior[0].logical_bytes, 7);
    assert_eq!(
        prior[0].parent,
        Some(platform::encode(dir.path().as_os_str()))
    );
    prior.extend(batches.flatten());
    let discovered = &previews[0].branches;
    assert_eq!(discovered.len(), 2);
    assert!(
        discovered
            .iter()
            .all(|row| row.name.is_some() && row.coverage.is_none())
    );
    let first = &previews[1];
    assert_eq!(first.observed.unwrap().logical_bytes, 7);
    assert_eq!(first.branches.len(), 1);
    let done = &first.branches[0];
    assert!(done.name.is_none() && done.coverage.is_some());
    assert_eq!(done.observed.unwrap().logical_bytes, 7);
    assert_eq!(previews.last().unwrap().observed.unwrap().logical_bytes, 14);
    assert_eq!(prior.len(), 3);
    assert_eq!(prior.iter().filter(|s| s.logical_bytes == 14).count(), 1);
    assert_eq!(
        prior
            .iter()
            .filter_map(|s| s.identity.as_ref())
            .collect::<HashSet<_>>()
            .len(),
        3
    );
    assert!(tree.valid_tree());
    assert_eq!(tree.nodes.len(), 3);
    assert_eq!(
        tree.nodes[0]
            .size
            .as_ref()
            .unwrap()
            .subtree
            .unwrap()
            .logical_bytes,
        14
    );
}
