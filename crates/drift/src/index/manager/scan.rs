//! One collection owns its database connection and observed tree. Only
//! the manager can change registrations or publish what was observed.
use super::*;
use drift_core::v1::index_root_result::root::Kind;

fn folder_readers(kind: Kind, parallel_disk: bool) -> usize {
    match kind {
        // Overlap round trips only once the worker has confirmed the share,
        // including for mapped drives. Single chains still use one reader.
        Kind::Network => 4,
        Kind::Fixed if parallel_disk => std::thread::available_parallelism()
            .map_or(2, usize::from)
            .min(6),
        _ => 1,
    }
}

pub(super) struct Scan {
    db: Checkpoint,
    binding: Vec<u8>,
    policy: CollectRegisteredIndex,
    work: Work,
    live: Option<Arc<Mutex<LocalIndex>>>,
    progress: Arc<Progress>,
    success: Option<i64>,
    parallel_disk: bool,
}

pub(super) struct Completed {
    pub index: Arc<Mutex<LocalIndex>>,
    pub observation: Observation,
}

impl Manager {
    pub(super) fn prepare(
        &mut self,
        key: Uuid,
        loc: &Location,
        work: Work,
        progress: Arc<Progress>,
    ) -> Result<Scan, Problem> {
        progress.check()?;
        let folder = root(loc);
        let binding = binding(&self.catalog.profile, loc);
        self.catalog.ensure_data()?;
        if self.pending_cleanup.contains(&key) {
            self.remove_data(key)?;
        }
        let file = self.catalog.file(key);
        let db = match Checkpoint::open(&file) {
            Err(Error::Corrupt) => {
                self.remove_data(key)?;
                Checkpoint::open(&file)?
            }
            other => other?,
        };

        let live = self.live.remove(&key).filter(|_| work == Work::Refresh);
        let mut request = CollectIndex {
            root: loc.root.clone(),
            scope_id: Uuid::new_v4().as_bytes().to_vec(),
            excluded: loc.excluded.clone(),
            mode: Mode::Track.into(),
        };
        for dir in [&self.catalog.base, &self.catalog.data] {
            if contains(&folder, dir) && !request.excluded.contains(&encode(dir)) {
                request.excluded.push(encode(dir));
            }
        }
        let policy = CollectRegisteredIndex {
            scope: Some(request),
            root_identity: loc.root_identity.clone(),
            recursive: loc.recursive,
            common: self
                .catalog
                .profile
                .common
                .as_ref()
                .and_then(|r| r.collection.clone()),
            location: loc.rules.as_ref().and_then(|r| r.collection.clone()),
            watch_changes: loc.refresh.as_ref().unwrap().watch_changes,
            case_sensitive: None,
        };

        Ok(Scan {
            db,
            binding,
            policy,
            work,
            live,
            progress,
            success: self.observations.get(&key).and_then(|o| o.success),
            parallel_disk: matches!(
                self.reading[&key].drive,
                platform::IndexDrive::Disk { parallel: true, .. }
            ),
        })
    }
}

impl Scan {
    pub(super) fn run(
        self,
        mut publish: impl FnMut(Observation) -> bool,
    ) -> Result<Completed, Problem> {
        let Self {
            mut db,
            binding,
            mut policy,
            work,
            live,
            progress,
            mut success,
            parallel_disk,
        } = self;
        progress.check()?;
        let folder = absolute(policy.scope.as_ref().unwrap().root.as_ref().unwrap())
            .ok_or(Problem::Invalid)?;
        let probe = platform::index::probe(&folder)?;
        let kind = probe.kind();
        let detachable = kind != Kind::Fixed;
        let identity = probe.identity;
        if identity != policy.root_identity {
            return Err(Problem::Changed);
        }
        policy.case_sensitive = probe.case_sensitive;
        policy.watch_changes &= probe.can_watch;
        let index = if let Some(live) = live {
            let mut index = live.lock().unwrap();
            index.progress = Some(progress.clone());
            index.refresh()?;
            drop(index);
            live
        } else {
            let mut index = LocalIndex::registered(policy)?;
            index.progress = Some(progress.clone());

            if work != Work::Rebuild {
                match index.restore(&db, &binding, index.recursive) {
                    Ok(last) => success = last.or(success),
                    // No rows or IDs have been published on a failed restore.
                    Err(Error::Corrupt) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            index.scan_registered(32_768, folder_readers(kind, parallel_disk), |scope| {
                progress.check()?;
                if platform::index::root_token(&folder)? != identity {
                    return Err(DirectoryError::AccessDenied);
                }
                let current = scope.lock().unwrap();
                if current
                    .changes
                    .as_ref()
                    .is_some_and(|c| c.pending().is_none())
                {
                    return Err(DirectoryError::Io);
                }
                let observation = Observation {
                    count: Some(current.engine.entries().len()),
                    success,
                    problem: None,
                    snapshot: Some(current.snapshot()),
                    watching: current.changes.is_some(),
                    detachable,
                    index: Arc::downgrade(scope),
                };
                drop(current);
                if !publish(observation) {
                    return Err(DirectoryError::Io);
                }
                Ok(())
            })?
        };
        let mut current = index.lock().unwrap();
        progress.check()?;
        if platform::index::root_token(&folder)? != identity {
            return Err(Problem::Changed);
        }
        current.poll();
        let snapshot = current.snapshot();
        let coverage = snapshot.coverage.as_ref().unwrap();
        if coverage.freshness() == Freshness::Recheck {
            return Err(DirectoryError::Io.into());
        }
        let complete = coverage.freshness() == Freshness::Current
            && coverage.omissions().all(|o| o == IndexOmission::Excluded);
        let last = if complete {
            Some(chrono::Utc::now().timestamp_millis())
        } else {
            success
        };
        if work != Work::Refresh {
            current.engine.prepare_search(|| progress.check().is_ok());
        }
        current.save(&mut db, &binding, last)?;
        current.progress = None;
        let count = current.engine.entries().len();
        let watching = current.changes.is_some();
        drop(current);
        let observation = Observation {
            count: Some(count),
            success: last,
            problem: None,
            snapshot: Some(snapshot),
            watching,
            detachable,
            index: Arc::downgrade(&index),
        };
        Ok(Completed { index, observation })
    }
}

#[test]
fn share_reads_overlap_without_enabling_parallel_reads_on_slow_disks() {
    assert_eq!(folder_readers(Kind::Network, false), 4);
    assert_eq!(folder_readers(Kind::Fixed, false), 1);
    assert_eq!(folder_readers(Kind::Removable, false), 1);
}
