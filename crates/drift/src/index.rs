//! An explicitly owned local scope. The caller runs collection and refresh on
//! a worker. Neither reading a page nor dropping a query starts filesystem work.
pub(crate) mod analysis;
mod checkpoint;
mod collect;
pub(crate) mod manager;
mod query;
mod store;
#[cfg(test)]
mod tests;

use crate::platform::{
    self,
    index::{Changes, Reader},
};
use drift_core::v1::{
    CollectIndex, DirectoryError, Empty, IndexBatch, IndexCoverage, IndexEvent, IndexFolderReport,
    IndexRevision, IndexSnapshot, IndexedEntry, PathValue, collect_index::Mode,
    index_coverage::Freshness, index_event::Update, path_value::Representation,
};
use std::{
    borrow::Cow,
    collections::HashSet,
    ffi::OsStr,
    path::{Component, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::SystemTime,
};

type Id = u64;

fn name(entry: &IndexedEntry) -> Cow<'_, OsStr> {
    let value = entry.name.as_ref().unwrap();
    match value.representation.as_ref().unwrap() {
        Representation::Text(text) => Cow::Borrowed(OsStr::new(text)),
        _ => Cow::Owned(platform::decode(value).unwrap()),
    }
}

fn absolute(value: &PathValue) -> Option<PathBuf> {
    let path = PathBuf::from(platform::decode(value)?);
    (path.is_absolute() && !path.components().any(|p| p == Component::ParentDir)).then_some(path)
}

#[derive(Default)]
pub(super) struct Progress {
    pub cancelled: AtomicBool,
    pub seen: AtomicUsize,
}

impl Progress {
    fn check(&self) -> Result<(), DirectoryError> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err(DirectoryError::Io)
        } else {
            Ok(())
        }
    }
}

pub struct LocalIndex {
    progress: Option<Arc<Progress>>,
    request: CollectIndex,
    root: PathBuf,
    excluded: HashSet<Vec<u8>>,
    reader: Reader,
    changes: Option<Changes>,
    store: store::Store,
    next_id: Id,
    revision: IndexRevision,
    observed: i64,
    freshness: Freshness,
    query: Option<query::Matches>,
}

impl LocalIndex {
    /// Register before enumeration so a change during the walk cannot certify
    /// an incomplete total. ONCE drops the subscription after the initial pass.
    pub fn collect(request: CollectIndex) -> Result<Self, DirectoryError> {
        let mut index = Self::open(request)?;
        index.scan()?;
        Ok(index)
    }

    fn open(request: CollectIndex) -> Result<Self, DirectoryError> {
        let invalid = DirectoryError::UnsupportedLocation;
        if request.scope_id.is_empty() || request.mode() == Mode::Unspecified {
            return Err(invalid);
        }
        let root = request.root.as_ref().and_then(absolute).ok_or(invalid)?;
        let key = platform::path_key(&root);
        let mut excluded = HashSet::new();
        for path in &request.excluded {
            let sub = platform::path_key(&absolute(path).ok_or(invalid)?);
            if sub == key || !sub.starts_with(&key) {
                return Err(invalid);
            }
            excluded.insert(sub);
        }
        platform::index::check_root(&root)?;
        let changes = Some(Changes::start(&root, &excluded)?);
        let mut index = Self {
            progress: None,
            revision: IndexRevision {
                scope_id: request.scope_id.clone(),
                generation: 0,
            },
            request,
            root,
            excluded,
            changes,
            reader: Reader::default(),
            store: store::Store::default(),
            next_id: 1,
            observed: 0,
            freshness: Freshness::Current,
            query: None,
        };
        index.store.folders.insert(0, store::Folder::default());
        Ok(index)
    }

    // A watcher cannot cover time spent offline. Revisit verified children
    // from the root down before publishing a restored generation.
    fn scan(&mut self) -> Result<(), DirectoryError> {
        self.walk(HashSet::from([self.root.clone()]), true)?;
        // Drain changes already received during traversal. Never spin waiting
        // for a quiet filesystem. Later notifications leave the view pending.
        if self.refresh()?.coverage.unwrap().freshness() == Freshness::Recheck {
            return Err(DirectoryError::Io);
        }
        self.publish(Update::ScanFinished(Empty {}));
        if self.request.mode() == Mode::Once {
            self.changes = None;
        }
        Ok(())
    }

    fn publish(&mut self, update: Update) {
        let event = IndexEvent {
            revision: Some(IndexRevision {
                scope_id: self.revision.scope_id.clone(),
                generation: self
                    .revision
                    .generation
                    .checked_add(1)
                    .expect("index generation"),
            }),
            observed_unix_ms: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64,
            update: Some(update),
        };
        debug_assert!(self.request.in_sequence(
            (self.revision.generation != 0).then_some(&self.revision),
            &event
        ));
        self.revision = event.revision.unwrap();
        self.observed = event.observed_unix_ms;
        self.query = None;
        if let Some(Update::Batch(batch)) = event.update {
            self.store.apply(batch, |store, row| {
                let path = store.path(&self.root, row.parent_id).join(name(row));
                (row.logical_bytes, row.modified_unix_ms) =
                    platform::index::file_metadata(&path, &row.object_id).unzip();
            });
        }
    }

    fn report(&self, id: Id, omissions: Vec<i32>) -> IndexFolderReport {
        IndexFolderReport {
            folder_id: id,
            coverage: Some(IndexCoverage {
                omissions,
                freshness: self.freshness.into(),
            }),
        }
    }

    fn invalidate(&mut self) {
        self.changes = None;
        self.freshness = Freshness::Recheck;
        self.store = store::Store::default();
        self.store.folders.insert(0, store::Folder::default());
        self.publish(Update::Failed(DirectoryError::Io.into()));
    }

    fn poll(&mut self) {
        let Some(changes) = &self.changes else { return };
        match changes.pending() {
            None => self.invalidate(),
            Some(true) if self.freshness == Freshness::Current => {
                self.freshness = Freshness::Pending;
                self.publish(Update::Batch(IndexBatch {
                    reports: vec![self.report(0, self.store.folders[&0].report.clone())],
                    ..Default::default()
                }));
            }
            _ => {}
        }
    }

    pub fn snapshot(&mut self) -> IndexSnapshot {
        self.poll();
        IndexSnapshot {
            revision: Some(self.revision.clone()),
            observed_unix_ms: self.observed,
            coverage: Some(self.store.folders[&0].coverage(self.freshness)),
        }
    }

    /// Drain one burst. Arrivals during refresh belong to the next burst.
    /// A lost watch or inaccessible root requires collection with a new ID.
    pub fn refresh(&mut self) -> Result<IndexSnapshot, DirectoryError> {
        if self.freshness == Freshness::Recheck {
            return Err(DirectoryError::Io);
        }
        if let Some(changes) = &self.changes {
            let Some(dirs) = changes.take() else {
                self.invalidate();
                return Err(DirectoryError::Io);
            };
            if !dirs.is_empty() {
                self.freshness = Freshness::Current;
                if let Err(error) = self.reconcile(dirs) {
                    self.invalidate();
                    return Err(error);
                }
            }
        }
        Ok(self.snapshot())
    }
}
