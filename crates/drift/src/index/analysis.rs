//! One explicit analysis. Read each directory once, then fold the verified
//! directory totals back into their parents. Never retain individual files.
use super::{LocalIndex, absolute, store::Sum};
use crate::{
    filesystem,
    platform::{
        self,
        index::{self, Changes, Reader, SizeEntry},
    },
};
use async_channel::{Receiver, Sender};
use drift_core::v1::{
    AnalysisNode, AnalysisProgress, AnalysisRoot, AnalyzeFolders, DirectoryError, Empty,
    EntryIdentity, FolderAnalysisEvent, FolderMeasurement, FolderSize, FolderTotals, IndexOmission,
    ItemKind, ItemTarget, folder_analysis_event::Update, index_coverage::Freshness,
};
use std::{
    collections::{HashMap, HashSet},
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
    // A cancelled network read may still be inside the OS. Keep it off the
    // listing slots and wait asynchronously before starting its replacement.
    static SLOT: smol::lock::Semaphore = smol::lock::Semaphore::new(1);
    let (tx, rx) = async_channel::bounded(4);
    filesystem::bounded_worker(
        "drift-folder-analysis".into(),
        &SLOT,
        tx,
        None,
        move |tx, _slot| {
            if !request.force_rescan
                && let Some(source) = source
                && let Some(events) = source
                    .try_lock()
                    .ok()
                    .and_then(|mut index| index.capture(&request, &tx))
            {
                for event in events {
                    if tx.send_blocking(event).is_err() {
                        break;
                    }
                }
                return;
            }
            run(request, &tx);
        },
    );
    Ok(rx)
}

fn run(request: AnalyzeFolders, tx: &Sender<FolderAnalysisEvent>) {
    let mut pool = None;
    for (i, target) in request.folders.iter().enumerate() {
        if tx.is_closed() {
            break;
        }
        let progress = Progress {
            request: request.request_id,
            index: i as u32,
            tx,
            start: Instant::now(),
            visited: AtomicU64::new(0),
            interval: AtomicU64::new(0),
        };
        let update = match measure(target, &progress, &mut pool) {
            Ok(Some(tree)) => Update::Tree(tree),
            Ok(None) => Update::Cancelled(Empty {}),
            Err(error) => Update::Failed(error.into()),
        };
        if tx.send_blocking(progress.event(update)).is_err() {
            break;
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

    fn measured(&self, measurements: Vec<FolderMeasurement>) -> bool {
        measurements.is_empty()
            || self
                .tx
                .send_blocking(self.event(Update::Progress(AnalysisProgress {
                    visited: self.visited.load(Ordering::Relaxed),
                    measurements,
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
                    SizeEntry::Unavailable => self.sum.reason(IndexOmission::Unavailable.into(), 1),
                    SizeEntry::File(size) => self.sum.file_size(size, 1),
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
        self.expected = None;
        progress.add(count);
        if let Err(error) = read {
            if self.id == 0 {
                return Err(filesystem::classify(error));
            }
            self.sum.reason(super::collect::omission(&error).into(), 1);
        }
        self.direct = self.sum.totals();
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
}

impl Analysis<'_> {
    fn accept(&mut self, mut folder: Folder, children: &mut [Folder]) {
        if !children.is_empty() {
            for child in children.iter_mut() {
                self.next_id += 1;
                child.id = self.next_id;
            }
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
                parent.sum.add(&folder.sum, 1);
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

    fn collect(&mut self) -> Vec<FolderMeasurement> {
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
            };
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
        samples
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
                if !self.ready.is_empty() && (remaining.is_zero() || self.ready.len() >= MAX_BATCH)
                {
                    if !reader.same_root(self.root) {
                        return Err(DirectoryError::NotFound);
                    }
                    let samples = self.collect();
                    if !progress.measured(samples) {
                        break;
                    }
                    continue;
                }
                // Flush completed siblings even if all remaining reads stall.
                let (folder, children) = if self.ready.is_empty() {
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
    progress: &Progress<'_>,
    pool: &mut Option<rayon::ThreadPool>,
) -> Result<Option<AnalysisRoot>, DirectoryError> {
    let invalid = DirectoryError::UnsupportedLocation;
    if target.kind() != ItemKind::Folder {
        return Err(invalid);
    }
    let root = target.path.as_ref().and_then(absolute).ok_or(invalid)?;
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
        scan.accept(folder, &mut pending);
    }
    if !pending.is_empty() {
        let concurrency = index::analysis_parallelism(&root);
        if pool
            .as_ref()
            .is_none_or(|p| p.current_num_threads() != concurrency)
        {
            *pool = Some(
                rayon::ThreadPoolBuilder::new()
                    .num_threads(concurrency)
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
    if !progress.measured(scan.collect()) {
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
        self.poll();
        if self.changes.is_none()
            || !self.excluded.is_empty()
            || self.freshness != Freshness::Current
            || !self.reader.same_root(&self.root)
        {
            return None;
        }
        let mut events = Vec::new();
        for (i, target) in request.folders.iter().enumerate() {
            let path = target.path.as_ref().and_then(absolute)?;
            let id = self.store.folder_id(path.strip_prefix(&self.root).ok()?)?;
            if target.kind() != ItemKind::Folder
                || tx.is_closed()
                || !self
                    .store
                    .folders
                    .get(&id)?
                    .coverage(self.freshness)
                    .is_complete_and_current()
            {
                return None;
            }
            index::check_target(&path, target).ok()?;
            let mut nodes = Vec::new();
            let mut pending = vec![(id, 0)];
            while let Some((source, parent_id)) = pending.pop() {
                if tx.is_closed() {
                    return None;
                }
                let mut size = self.store.size(source, self.freshness);
                let local_id = nodes.len() as u64;
                size.folder_id = local_id;
                if local_id == 0 {
                    size.name = None;
                }
                nodes.push(AnalysisNode {
                    parent_id,
                    size: Some(size),
                });
                pending.extend(
                    self.store.folders[&source]
                        .children
                        .values()
                        .map(|&child| (child, local_id)),
                );
            }
            let root = AnalysisRoot {
                target: Some(target.clone()),
                observed_unix_ms: self.observed,
                revision: Some(self.revision.clone()),
                nodes,
            };
            let event = |update| FolderAnalysisEvent {
                request_id: request.request_id,
                target_index: i as u32,
                update: Some(update),
            };
            if let Some(measurement) = root_measurement(&root) {
                events.push(event(Update::Progress(AnalysisProgress {
                    visited: 0,
                    measurements: vec![measurement],
                })));
            }
            events.push(event(Update::Tree(root)));
        }
        self.poll();
        (self.freshness == Freshness::Current && self.reader.same_root(&self.root))
            .then_some(events)
    }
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
        &progress,
        &mut None,
    )
    .unwrap()
    .unwrap();
    let mut batches = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|event| {
        let Update::Progress(batch) = event.update.unwrap() else {
            panic!()
        };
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
