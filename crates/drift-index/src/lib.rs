//! A single writer applies complete observations. Queries see only a pinned
//! revision. Opening a database is an explicit operation in `checkpoint`.
#![forbid(unsafe_code)]

pub mod checkpoint;
mod filter;
mod query;
mod store;
mod validate;
mod verification;

pub use filter::NameFilter;
pub use query::Search;
pub use store::{Sum, linked, traversable};

use drift_core::v1::{
    DirectoryError, Empty, IndexApplyResult, IndexBatch, IndexCoverage, IndexEntriesResult,
    IndexEvent, IndexFolderReport, IndexOmission, IndexRevision, IndexSeed, IndexSnapshot,
    IndexedEntry, PathValue, ReadIndexEntries,
    collect_index::Mode,
    index_apply_result::{Outcome, Rejection},
    index_coverage::Freshness,
    index_entries_result,
    index_event::Update,
    index_seed::Origin,
    read_index_entries::Selection,
};
use store::Store;
type Id = u64;

#[derive(PartialEq)]
enum Phase {
    // A restored generation predates this walk. It does not prove that
    // the collector has observed even the root of the current tree.
    AwaitingBatch,
    Scanning,
    Tracking,
    Complete,
    Aborted,
}

pub struct Engine {
    store: Store,
    verification: Option<Box<verification::Verification>>,
    mode: Mode,
    phase: Phase,
    revision: IndexRevision,
    next_id: Id,
    observed: i64,
    freshness: Freshness,
}

impl Engine {
    pub fn new(scope_id: Vec<u8>, mode: Mode) -> Result<Self, Rejection> {
        if scope_id.is_empty() || mode == Mode::Unspecified {
            return Err(Rejection::InvalidEvent);
        }
        let mut store = Store::default();
        store.folders.insert(0, Default::default());
        Ok(Self {
            store,
            verification: None,
            mode,
            phase: Phase::AwaitingBatch,
            revision: IndexRevision {
                scope_id,
                generation: 0,
            },
            next_id: 1,
            observed: 0,
            freshness: Freshness::Current,
        })
    }

    pub fn from_seed(seed: IndexSeed) -> Result<Self, Rejection> {
        let invalid = Rejection::InvalidTree;
        let mode = seed.mode();
        match seed.origin.ok_or(invalid)? {
            Origin::NewScopeId(id)
                if seed.next_entry_id == 1
                    && seed.entries.is_empty()
                    && seed.reports.is_empty() =>
            {
                Self::new(id, mode)
            }
            Origin::Restored(snapshot) if mode == Mode::Track => {
                let engine = Self::restore(
                    snapshot.revision.clone().ok_or(invalid)?,
                    snapshot.observed_unix_ms,
                    seed.next_entry_id,
                    seed.entries,
                    seed.reports,
                    false,
                )?;
                if engine.snapshot() != snapshot {
                    return Err(invalid);
                }
                Ok(engine)
            }
            _ => Err(invalid),
        }
    }

    // SQLite supplies the authoritative direct reports. Recompute aggregates
    // instead of trusting derived values or the order of rows on disk.
    fn restore(
        revision: IndexRevision,
        observed: i64,
        next_id: Id,
        entries: Vec<IndexedEntry>,
        reports: Vec<IndexFolderReport>,
        recheck: bool,
    ) -> Result<Self, Rejection> {
        let mut engine = Self::new(revision.scope_id.clone(), Mode::Track)?;
        if revision.generation == 0
            || observed <= 0
            || reports.len() != entries.iter().filter(|r| traversable(r)).count() + 1
        {
            return Err(Rejection::InvalidTree);
        }
        let mut batch = IndexBatch {
            upserts: entries,
            reports,
            removed_ids: vec![],
        };
        let required_next = engine.validate(&mut batch)?;
        let root = batch
            .reports
            .iter()
            .find(|r| r.folder_id == 0)
            .ok_or(Rejection::InvalidTree)?;
        let freshness = root.coverage.as_ref().unwrap().freshness();
        if required_next > next_id || freshness == Freshness::Recheck {
            return Err(Rejection::InvalidTree);
        }
        engine.next_id = next_id;
        if recheck {
            engine.verification = Some(Box::new(verification::Verification::new(batch)));
        } else {
            engine.freshness = freshness;
            engine.store.apply(batch);
            engine.phase = Phase::Tracking;
        }
        engine.revision = revision;
        engine.observed = observed;
        Ok(engine)
    }

    /// Export only when a caller actually needs a replayable full snapshot.
    pub fn seed(&self) -> Option<IndexSeed> {
        if self.phase != Phase::Tracking || self.freshness == Freshness::Recheck {
            return None;
        }
        let mut entries: Vec<_> = self.entries().cloned().collect();
        entries.sort_unstable_by_key(|row| row.id);
        let mut reports: Vec<_> = self
            .store
            .folders
            .keys()
            .map(|&id| self.report(id))
            .collect();
        reports.sort_unstable_by_key(|report| report.folder_id);
        Some(IndexSeed {
            origin: Some(Origin::Restored(self.snapshot())),
            next_entry_id: self.next_id,
            mode: self.mode.into(),
            entries,
            reports,
        })
    }

    pub fn apply(&mut self, event: IndexEvent) -> IndexApplyResult {
        let attempted = event.revision.clone();
        let outcome = self
            .accept(event)
            .unwrap_or_else(|code| Outcome::Rejected(code.into()));
        IndexApplyResult {
            attempted,
            outcome: Some(outcome),
        }
    }

    fn accept(&mut self, event: IndexEvent) -> Result<Outcome, Rejection> {
        use Rejection::*;
        if matches!(self.phase, Phase::Complete | Phase::Aborted) {
            return Err(Terminated);
        }
        if event.observed_unix_ms <= 0 || event.update.is_none() {
            return Err(InvalidEvent);
        }
        let revision = event.revision.as_ref().ok_or(InvalidEvent)?;
        if revision.scope_id != self.revision.scope_id {
            return Err(WrongScope);
        }
        if !event.follows(
            &self.revision.scope_id,
            (self.revision.generation != 0).then_some(&self.revision),
        ) {
            return Err(OutOfSequence);
        }
        let terminal = match event.update.unwrap() {
            Update::Batch(batch) => {
                self.batch(batch)?;
                if self.phase == Phase::AwaitingBatch {
                    self.phase = Phase::Scanning;
                }
                None
            }
            Update::ScanFinished(_) if self.phase == Phase::Scanning => {
                if let Some(previous) = self.verification.take() {
                    previous.finish(&mut self.store);
                }
                self.phase = if self.mode == Mode::Track {
                    Phase::Tracking
                } else {
                    Phase::Complete
                };
                None
            }
            Update::Failed(error)
                if DirectoryError::try_from(error)
                    .is_ok_and(|e| e != DirectoryError::Unspecified) =>
            {
                Some(Outcome::Failed(error))
            }
            Update::Cancelled(empty) => Some(Outcome::Cancelled(empty)),
            _ => return Err(InvalidEvent),
        };
        self.revision = event.revision.unwrap();
        self.observed = event.observed_unix_ms;
        if let Some(outcome) = terminal {
            self.phase = Phase::Aborted;
            self.freshness = Freshness::Recheck;
            self.store = Store::default();
            self.verification = None;
            return Ok(outcome);
        }
        Ok(Outcome::Published(self.snapshot()))
    }

    fn batch(&mut self, mut batch: IndexBatch) -> Result<(), Rejection> {
        self.next_id = self.validate(&mut batch)?;
        if let Some(root) = batch.reports.iter().find(|r| r.folder_id == 0) {
            let freshness = root.coverage.as_ref().unwrap().freshness();
            if self.freshness != freshness
                && let Some(dirty) = &mut self.store.dirty
            {
                dirty.insert(0);
            }
            self.freshness = freshness;
        }
        self.store.apply(batch);
        if let Some(previous) = &mut self.verification {
            previous.applied(&mut self.store);
        }
        Ok(())
    }

    pub fn snapshot(&self) -> IndexSnapshot {
        let mut coverage = self
            .store
            .folders
            .get(&0)
            .map(|f| f.coverage(self.freshness))
            .unwrap_or_else(|| IndexCoverage {
                freshness: Freshness::Recheck.into(),
                omissions: vec![IndexOmission::Unavailable.into()],
            });
        if self.scanning()
            && !coverage
                .omissions
                .contains(&(IndexOmission::Scanning as i32))
        {
            coverage.omissions.insert(0, IndexOmission::Scanning.into());
        }
        IndexSnapshot {
            revision: (self.phase != Phase::AwaitingBatch).then(|| self.revision.clone()),
            observed_unix_ms: self.observed,
            coverage: Some(coverage),
        }
    }

    fn readable(&self, revision: &IndexRevision) -> bool {
        self.phase != Phase::AwaitingBatch
            && self.freshness != Freshness::Recheck
            && revision == &self.revision
    }

    fn report(&self, id: Id) -> IndexFolderReport {
        IndexFolderReport {
            folder_id: id,
            coverage: Some(IndexCoverage {
                omissions: self
                    .store
                    .folders
                    .get(&id)
                    .map(|f| f.report.clone())
                    .unwrap_or_else(|| vec![IndexOmission::Unavailable.into()]),
                freshness: self.freshness.into(),
            }),
        }
    }

    pub fn root_report(&self, freshness: Freshness) -> IndexFolderReport {
        let mut report = self.report(0);
        report.coverage.as_mut().unwrap().freshness = freshness.into();
        report
    }

    pub fn read_entries(&self, input: &ReadIndexEntries) -> IndexEntriesResult {
        use index_entries_result::Outcome::*;
        let outcome = match (&input.revision, &input.selection) {
            (None, _) | (_, None) => Invalid(Empty {}),
            (Some(rev), _) if !self.readable(rev) => Expired(Empty {}),
            (_, Some(Selection::ParentId(id))) if self.store.folders.contains_key(id) => {
                let mut items: Vec<_> = self.members(*id).cloned().collect();
                items.sort_unstable_by_key(|e| e.id);
                Entries(index_entries_result::Entries { items })
            }
            (_, Some(Selection::ObjectId(key))) if !key.is_empty() => {
                let mut items: Vec<_> = self.aliases(key).cloned().collect();
                items.sort_unstable_by_key(|e| e.id);
                Entries(index_entries_result::Entries { items })
            }
            _ => Invalid(Empty {}),
        };
        IndexEntriesResult {
            revision: input.revision.clone(),
            outcome: Some(outcome),
        }
    }

    // The in-process collector borrows rows from one immutable revision.
    // No cloning of the whole directory or mutable store escapes the borrow.
    pub fn revision(&self) -> &IndexRevision {
        &self.revision
    }

    pub fn scanning(&self) -> bool {
        matches!(self.phase, Phase::AwaitingBatch | Phase::Scanning)
    }

    pub fn freshness(&self) -> Freshness {
        self.freshness
    }

    pub fn next_entry_id(&self) -> Id {
        self.next_id
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = &IndexedEntry> {
        self.store.entries.values()
    }

    pub fn entry(&self, id: Id) -> Option<&IndexedEntry> {
        self.store.entries.get(&id)
    }

    pub fn members(&self, id: Id) -> impl Iterator<Item = &IndexedEntry> {
        self.store
            .folders
            .get(&id)
            .into_iter()
            .flat_map(|f| f.members())
            .map(|id| &self.store.entries[&id])
    }

    pub fn aliases<'a>(&'a self, key: &'a [u8]) -> impl Iterator<Item = &'a IndexedEntry> {
        self.store.aliases(key)
    }

    pub fn child_folder(&self, parent: Id, name: &PathValue) -> Option<Id> {
        self.store.folders.get(&parent)?.children.get(name).copied()
    }

    pub fn child_folders(&self, id: Id) -> impl DoubleEndedIterator<Item = Id> {
        self.store
            .folders
            .get(&id)
            .into_iter()
            .flat_map(move |_| self.store.ordered(id).iter().copied())
    }

    pub fn folder_count(&self) -> usize {
        self.store.folders.len()
    }
}
