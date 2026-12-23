//! The cache only provides display hints. Read the window's initial snapshot
//! off the UI thread. Only a manual analysis starts the coalescing writer.
use super::{FolderSizes, MeasuredSize, SizeStatus};
use crate::storage;
use drift_core::v1::{FolderSizeCache, folder_size_cache::Entry, index_coverage::Freshness};
use prost::Message;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};

// Keep memory and disk use bounded even after repeated whole-drive scans.
const MAX_ENTRIES: usize = 500_000;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) struct SizeCache {
    path: PathBuf,
    writer: Option<(mpsc::Sender<FolderSizes>, storage::CacheWorker)>,
}

impl SizeCache {
    pub(crate) fn system() -> Option<Self> {
        storage::cache_dir().map(|dir| Self::new(dir.join("folder-sizes-v1.pb")))
    }

    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path, writer: None }
    }

    pub(crate) fn load(&self) -> impl Future<Output = FolderSizes> + Send + 'static + use<> {
        let path = self.path.clone();
        let previous = storage::cache_writes(Some(&path));
        async move {
            previous.await;
            unpack(read(&path))
        }
    }

    pub(crate) fn save(&mut self, sizes: &FolderSizes) {
        if sizes.0.is_empty() {
            return;
        }
        if self.writer.is_none() {
            let (send, updates) = mpsc::channel();
            let Ok(worker) =
                storage::CacheWorker::spawn("drift-folder-sizes", &self.path, move |path| {
                    write_batches(path, updates)
                })
            else {
                return;
            };
            self.writer = Some((send, worker));
        }
        if let Some((send, _)) = &self.writer {
            let _ = send.send(sizes.clone());
        }
    }
}

fn write_batches(path: &Path, updates: mpsc::Receiver<FolderSizes>) {
    while let Ok(mut pending) = updates.recv() {
        // A stream sends many small batches. Write once after it goes quiet.
        // Disconnect also wakes us immediately when the window closes.
        while let Ok(batch) = updates.recv_timeout(Duration::from_millis(500)) {
            pending.merge(batch);
        }
        let _ = storage::update_cache(path, read, |cache| {
            let mut sizes = unpack(std::mem::take(cache));
            sizes.merge(pending);
            *cache = pack(sizes);
            true
        });
    }
}

fn read(path: &Path) -> FolderSizeCache {
    fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() <= MAX_BYTES)
        .and_then(|_| fs::read(path).ok())
        .and_then(|bytes| FolderSizeCache::decode(bytes.as_slice()).ok())
        .filter(|cache| cache.entries.len() <= MAX_ENTRIES)
        .unwrap_or_default()
}

fn unpack(cache: FolderSizeCache) -> FolderSizes {
    let mut result = FolderSizes::default();
    for entry in cache.entries {
        let (Ok(parent), Ok(id), Ok(freshness)) = (
            entry.parent_digest.try_into(),
            entry.identity_digest.try_into(),
            Freshness::try_from(entry.freshness),
        ) else {
            continue;
        };
        if entry.observed_unix_ms <= 0
            || freshness == Freshness::Unspecified
            || (entry.access_denied && !entry.unread)
        {
            continue;
        }
        let value = MeasuredSize {
            bytes: entry.logical_bytes,
            observed_ms: entry.observed_unix_ms,
            status: SizeStatus {
                freshness,
                unread: entry.unread,
                denied: entry.access_denied,
            },
        };
        Arc::make_mut(result.0.entry(parent).or_default()).insert(id, value);
    }
    result
}

fn pack(sizes: FolderSizes) -> FolderSizeCache {
    let mut records = Vec::new();
    for (parent, entries) in sizes.0 {
        for (id, value) in Arc::unwrap_or_clone(entries) {
            records.push((parent, id, value));
        }
    }
    if records.len() > MAX_ENTRIES {
        records.select_nth_unstable_by_key(MAX_ENTRIES, |(_, _, value)| {
            std::cmp::Reverse(value.observed_ms)
        });
        records.truncate(MAX_ENTRIES);
    }
    FolderSizeCache {
        entries: records
            .into_iter()
            .map(|(parent, id, value)| Entry {
                parent_digest: parent.to_vec(),
                identity_digest: id.to_vec(),
                logical_bytes: value.bytes,
                observed_unix_ms: value.observed_ms,
                freshness: value.status.freshness.into(),
                unread: value.status.unread,
                access_denied: value.status.denied,
            })
            .collect(),
    }
}

#[test]
fn analysis_cache_recovers_from_damage_and_preserves_other_writers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.pb");
    fs::write(&path, [0xff, 0xff]).unwrap();
    assert!(unpack(read(&path)).0.is_empty());
    let batch = |id, bytes, time, freshness| {
        let measurement = MeasuredSize {
            bytes,
            observed_ms: time,
            status: SizeStatus {
                unread: false,
                denied: false,
                freshness,
            },
        };
        FolderSizes([([1; 32], Arc::new([([id; 32], measurement)].into()))].into())
    };
    let mut a = SizeCache::new(path.clone());
    let mut b = SizeCache::new(path.clone());
    // Model a different process holding the cache lock. Closing must return
    // before it releases the file, but a fresh reader should see both batches.
    let lock = fs::File::create(path.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    let (release, gate) = mpsc::channel();
    let blocker = std::thread::spawn(move || {
        let result = gate.recv_timeout(Duration::from_secs(5));
        drop(lock);
        result.unwrap();
    });
    a.save(&batch(2, 103, 30, Freshness::Current));
    b.save(&batch(3, 0, 20, Freshness::Current));
    drop(a);
    drop(b);
    let mut reopen = Box::pin(SizeCache::new(path.clone()).load());
    assert!(smol::block_on(smol::future::poll_once(&mut reopen)).is_none());
    let other = SizeCache::new(dir.path().join("other.pb")).load();
    assert!(smol::block_on(smol::future::poll_once(other)).is_some());
    release.send(()).unwrap();
    blocker.join().unwrap();
    assert_eq!(smol::block_on(reopen).0[&[1; 32]].len(), 2);
    let mut late = SizeCache::new(path.clone());
    late.save(&batch(2, 8, 40, Freshness::Pending));
    late.save(&batch(3, 9, 10, Freshness::Current));
    drop(late);
    let snapshot = smol::block_on(SizeCache::new(path).load());
    let values = &snapshot.0[&[1; 32]];
    assert_eq!(values[&[2; 32]].amount(), Some(103));
    assert_eq!(values[&[3; 32]].amount(), Some(0));
}
