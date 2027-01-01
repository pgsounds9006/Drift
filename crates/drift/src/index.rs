//! An explicitly owned local scope. The caller runs collection and refresh on
//! a worker. Neither reading a page nor dropping a query starts filesystem work.
pub(crate) mod analysis;
use drift_index::{Engine, NameFilter, Search, checkpoint};
mod collect;
mod diagnostics;
pub(crate) mod manager;
mod query;
#[cfg(test)]
mod tests;

use crate::platform::{
    self,
    index::{Changes, Reader},
};
use drift_core::v1::{
    CollectIndex, CollectRegisteredIndex, DirectoryError, Empty, IndexBatch, IndexCoverage,
    IndexEvent, IndexFolderReport, IndexRevision, IndexSnapshot, IndexedEntry, PathValue,
    collect_index::Mode, index_apply_result::Outcome as ApplyOutcome, index_coverage::Freshness,
    index_event::Update, path_value::Representation,
};
use std::{
    borrow::Cow,
    collections::HashSet,
    ffi::OsStr,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::SystemTime,
};

type Id = u64;

fn name(entry: &IndexedEntry) -> Cow<'_, OsStr> {
    component(entry.name.as_ref().unwrap())
}

fn component(value: &PathValue) -> Cow<'_, OsStr> {
    match value.representation.as_ref().unwrap() {
        Representation::Text(text) => Cow::Borrowed(OsStr::new(text)),
        _ => Cow::Owned(platform::decode(value).unwrap()),
    }
}

// One canonical native filename. Keep the text fast path allocation-free
// when checking a large directory or a restored index.
fn valid_component(value: &PathValue) -> bool {
    value.valid() && native_component(value)
}

// The common contract has already checked the PathValue encoding.
fn native_component(value: &PathValue) -> bool {
    let name = match value.representation.as_ref() {
        Some(Representation::Text(text)) => Cow::Borrowed(OsStr::new(text)),
        _ => {
            let Some(native) = platform::decode(value) else {
                return false;
            };
            if platform::encode(&native) != *value {
                return false;
            }
            Cow::Owned(native)
        }
    };
    matches!(Path::new(&name).components().next(), Some(Component::Normal(part)) if part == name)
}

fn absolute(value: &PathValue) -> Option<PathBuf> {
    let path = PathBuf::from(platform::decode(value)?);
    (path.is_absolute() && !path.components().any(|p| p == Component::ParentDir)).then_some(path)
}

#[derive(Default)]
pub(super) struct Progress {
    pub cancelled: AtomicBool,
    pub seen: AtomicUsize,
    diagnostics: diagnostics::Diagnostics,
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
    recursive: bool,
    filters: Vec<NameFilter>,
    reader: Reader,
    changes: Option<Changes>,
    engine: Engine,
    query: Search,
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
        Self::prepare(request, None)
    }

    fn registered(mut policy: CollectRegisteredIndex) -> Result<Self, DirectoryError> {
        let request = policy
            .scope
            .take()
            .filter(|r| r.mode() == Mode::Track)
            .ok_or(DirectoryError::UnsupportedLocation)?;
        Self::prepare(request, Some(policy))
    }

    fn prepare(
        request: CollectIndex,
        policy: Option<CollectRegisteredIndex>,
    ) -> Result<Self, DirectoryError> {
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
        let mut reader = Reader::default();
        let mut filters = Vec::new();
        let mut recursive = true;
        let changes = if let Some(policy) = policy {
            if policy.root_identity.is_empty() {
                return Err(invalid);
            }
            reader.expect_root(&policy.root_identity);
            recursive = policy.recursive;
            for rules in [policy.common, policy.location].into_iter().flatten() {
                filters.push(NameFilter::new(&rules, policy.case_sensitive).map_err(|_| invalid)?);
            }
            if policy.watch_changes {
                Changes::subscribe(&root, &excluded, recursive).ok()
            } else {
                None
            }
        } else {
            platform::index::check_root(&root)?;
            Some(Changes::start(&root, &excluded)?)
        };
        let engine = Engine::new(request.scope_id.clone(), request.mode()).map_err(|_| invalid)?;
        Ok(Self {
            progress: None,
            engine,
            request,
            root,
            excluded,
            changes,
            reader,
            recursive,
            filters,
            query: Search::default(),
        })
    }

    fn folder_id(&self, relative: &Path) -> Option<Id> {
        relative.iter().try_fold(0, |parent, part| {
            self.engine.child_folder(parent, &platform::encode(part))
        })
    }

    fn path(&self, mut id: Id) -> PathBuf {
        let mut parts = Vec::new();
        while id != 0 {
            let row = self.engine.entry(id).unwrap();
            parts.push(name(row));
            id = row.parent_id;
        }
        let mut path = self.root.clone();
        path.extend(parts.into_iter().rev());
        path
    }

    // A valid graph does not imply that its components are safe native names.
    fn restore(
        &mut self,
        db: &checkpoint::Checkpoint,
        identity: &[u8],
        recheck: bool,
    ) -> Result<Option<i64>, checkpoint::Error> {
        let cancel = self.progress.as_ref().map(|p| &p.cancelled);
        let saved = if recheck {
            db.recheck(&self.request, identity, cancel, valid_component)?
        } else {
            db.restore(&self.request, identity, cancel)?
        };
        let Some((engine, last)) = saved else {
            return Ok(None);
        };
        if engine.revision().scope_id.len() != 16
            || (!recheck
                && engine
                    .entries()
                    .any(|row| !row.name.as_ref().is_some_and(valid_component)))
        {
            return Err(checkpoint::Error::Corrupt);
        }
        self.request.scope_id = engine.revision().scope_id.clone();
        self.engine = engine;
        Ok(last)
    }

    fn save(
        &mut self,
        db: &mut checkpoint::Checkpoint,
        identity: &[u8],
        last: Option<i64>,
    ) -> Result<(), checkpoint::Error> {
        db.save(
            &mut self.engine,
            &self.request,
            identity,
            last,
            self.progress.as_ref().map(|p| &p.cancelled),
        )
    }

    // A watcher cannot cover time spent offline. Revisit verified children
    // from the root down before publishing a restored generation.
    fn scan(&mut self) -> Result<(), DirectoryError> {
        self.walk(HashSet::from([self.root.clone()]), true)?;
        self.finish_scan()
    }

    fn finish_scan(&mut self) -> Result<(), DirectoryError> {
        // Drain changes already received during traversal. Never spin waiting
        // for a quiet filesystem. Later notifications leave the view pending.
        if self.refresh()?.coverage.unwrap().freshness() == Freshness::Recheck {
            return Err(DirectoryError::Io);
        }
        if self.engine.scanning() {
            self.publish(Update::ScanFinished(Empty {}))?;
        }
        if self.request.mode() == Mode::Once {
            self.changes = None;
        }
        Ok(())
    }

    fn publish(&mut self, update: Update) -> Result<(), DirectoryError> {
        let previous = self.engine.revision();
        let event = IndexEvent {
            revision: Some(IndexRevision {
                scope_id: previous.scope_id.clone(),
                generation: previous
                    .generation
                    .checked_add(1)
                    .ok_or(DirectoryError::Io)?,
            }),
            observed_unix_ms: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(|_| DirectoryError::Io)?
                .as_millis() as i64,
            update: Some(update),
        };
        match self.engine.apply(event).outcome {
            Some(
                ApplyOutcome::Published(_) | ApplyOutcome::Failed(_) | ApplyOutcome::Cancelled(_),
            ) => {
                self.query = Search::default();
                Ok(())
            }
            _ => Err(DirectoryError::Io),
        }
    }

    fn report(id: Id, omissions: Vec<i32>) -> IndexFolderReport {
        IndexFolderReport {
            folder_id: id,
            coverage: Some(IndexCoverage {
                omissions,
                freshness: Freshness::Current.into(),
            }),
        }
    }

    fn invalidate(&mut self) {
        self.changes = None;
        let _ = self.publish(Update::Failed(DirectoryError::Io.into()));
    }

    fn poll(&mut self) {
        let Some(changes) = &self.changes else { return };
        let Some(pending) = changes.pending() else {
            self.invalidate();
            return;
        };
        if !pending || self.engine.freshness() != Freshness::Current {
            return;
        }
        let batch = IndexBatch {
            reports: vec![self.engine.root_report(Freshness::Pending)],
            ..Default::default()
        };
        if self.publish(Update::Batch(batch)).is_err() {
            self.invalidate();
        }
    }

    pub fn snapshot(&self) -> IndexSnapshot {
        self.engine.snapshot()
    }

    /// Drain one burst. Arrivals during refresh belong to the next burst.
    /// A lost watch or inaccessible root requires collection with a new ID.
    pub fn refresh(&mut self) -> Result<IndexSnapshot, DirectoryError> {
        if self.engine.freshness() == Freshness::Recheck {
            return Err(DirectoryError::Io);
        }
        if let Some(changes) = &self.changes {
            let Some(dirs) = changes.take() else {
                self.invalidate();
                return Err(DirectoryError::Io);
            };
            if !dirs.is_empty()
                && let Err(error) = self.reconcile(dirs)
            {
                self.invalidate();
                return Err(error);
            }
        }
        self.poll();
        Ok(self.snapshot())
    }
}
