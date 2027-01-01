//! The application owns registered locations. Windows, tabs and searches
//! never start a collector merely by visiting a folder.
mod catalog;
pub(crate) mod command;
pub(crate) use command::Request;
pub(crate) use drift_core::v1::{IndexCommand as Command, index_command::Action as Edit};
mod configuration;
mod dispatch;
mod scan;
mod schedule;
mod search;
mod service;
#[cfg(test)]
mod tests;
use super::{
    LocalIndex, Progress, absolute,
    analysis::usage::Source,
    checkpoint::{Checkpoint, Error},
};
use crate::platform;
use catalog::{Catalog, contains, encode, id, path, root};
pub(crate) use drift_core::v1::index_refresh_policy::Schedule;
use drift_core::v1::{
    CollectIndex, CollectRegisteredIndex, DirectoryError, IndexConfiguration, IndexOmission,
    IndexRefreshPolicy, IndexRules, IndexStatus,
    collect_index::Mode,
    index_configuration::Registration as Location,
    index_coverage::Freshness,
    index_status::{
        Location as Scope,
        location::{Availability, Blocked},
    },
};
use prost::Message;
pub(crate) use service::Service;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, Weak, atomic::Ordering},
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Problem {
    Folder(DirectoryError),
    Storage,
    Busy,
    StaleRevision,
    Invalid,
    Overlap,
    Changed,
    Cancelled,
}

impl From<DirectoryError> for Problem {
    fn from(error: DirectoryError) -> Self {
        Self::Folder(error)
    }
}
impl From<std::io::Error> for Problem {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}
impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        if e == Error::Cancelled {
            Self::Cancelled
        } else {
            Self::Storage
        }
    }
}

#[derive(Default, Clone)]
struct Observation {
    count: Option<usize>,
    success: Option<i64>,
    problem: Option<Problem>,
    snapshot: Option<drift_core::v1::IndexSnapshot>,
    watching: bool,
    detachable: bool,
    index: Weak<Mutex<LocalIndex>>,
}

impl Observation {
    fn stop(&mut self) {
        *self = Self {
            success: self.success,
            ..Default::default()
        };
    }
}

// Private to one publication. The slot belongs to the report with this ID,
// independent of the order in which the configuration lists registrations.
#[derive(Clone)]
struct NativeLocation {
    slot: usize,
    root: PathBuf,
    problem: Option<Problem>,
}

#[derive(Clone, Copy)]
pub(crate) struct Status<'a> {
    pub id: Uuid,
    pub root: &'a std::path::Path,
    pub config: &'a Location,
    pub report: &'a Scope,
    pub problem: Option<Problem>,
}

impl Status<'_> {
    pub fn refresh(self) -> IndexRefreshPolicy {
        self.config.refresh.expect("validated registration")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorageProblem {
    Unavailable,
    Cleanup,
}

#[derive(Default, Clone)]
pub(crate) struct State {
    native: HashMap<Uuid, NativeLocation>,
    pub loaded: bool,
    pub search_revision: u64,
    pub retired_through: u64,
    pub fixed_roots: Vec<PathBuf>,
    pub configuration: IndexConfiguration,
    pub status: IndexStatus,
    pub storage: PathBuf,
    pub disk_bytes: u64,
    pub unavailable: Option<Problem>,
    pub storage_problem: Option<StorageProblem>,
}

impl State {
    pub fn collecting(&self) -> bool {
        self.status
            .locations
            .iter()
            .any(|scope| !scope.refreshing && (scope.queued || scope.reading))
    }

    fn push_report(&mut self, loc: &Location, report: Scope, problem: Option<Problem>) {
        debug_assert_eq!(loc.id, report.registration_id);
        self.native.insert(
            id(loc),
            NativeLocation {
                slot: self.status.locations.len(),
                root: root(loc),
                problem,
            },
        );
        self.status.locations.push(report);
    }

    pub fn locations(&self) -> impl Iterator<Item = Status<'_>> {
        self.configuration
            .registrations
            .iter()
            .filter_map(|config| {
                let id = id(config);
                let native = self.native.get(&id)?;
                let report = self.status.locations.get(native.slot)?;
                (self.status.configuration_revision == self.configuration.revision
                    && report.registration_id == config.id)
                    .then_some(Status {
                        id,
                        root: &native.root,
                        config,
                        report,
                        problem: native.problem,
                    })
            })
    }

    #[cfg(test)]
    pub fn set_omissions(&mut self, at: usize, reasons: Vec<IndexOmission>) {
        let mut snapshot = drift_core::v1::IndexSnapshot::default();
        snapshot.coverage.get_or_insert_default().omissions =
            reasons.into_iter().map(i32::from).collect();
        self.status.locations[at].availability = Some(Availability::Readable(snapshot));
    }

    #[cfg(test)]
    pub fn omissions(&self, at: usize) -> Vec<IndexOmission> {
        let Some(Availability::Readable(snapshot)) = &self.status.locations[at].availability else {
            panic!("expected a readable scope")
        };
        snapshot.coverage.as_ref().unwrap().omissions().collect()
    }
}

// Deliver data and its matching live bindings atomically. Only the service
// and its providers see the bindings. Windows borrow State alone.
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct Publication {
    state: State,
    indexes: HashMap<Uuid, Weak<Mutex<LocalIndex>>>,
    reading: HashMap<Uuid, Arc<Progress>>,
}

impl std::ops::Deref for Publication {
    type Target = State;
    fn deref(&self) -> &State {
        &self.state
    }
}

#[cfg(test)]
impl std::ops::DerefMut for Publication {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.state
    }
}

impl From<State> for Publication {
    fn from(state: State) -> Self {
        Self {
            state,
            ..Default::default()
        }
    }
}

pub(crate) enum Usage {
    Refreshing,
    Ready(Source),
}

impl Publication {
    #[cfg(test)]
    pub fn usage_source(&self, path: &std::path::Path) -> Option<Source> {
        match self.usage(path, None)? {
            Usage::Ready(source) => Some(source),
            Usage::Refreshing => None,
        }
    }

    fn usage(&self, path: &std::path::Path, previous: Option<&Source>) -> Option<Usage> {
        if !self.loaded || self.configuration.paused || self.unavailable.is_some() {
            return None;
        }
        let location = self.locations().find(|loc| path.starts_with(loc.root))?;
        if !location.config.enabled || !location.report.watching || location.problem.is_some() {
            return None;
        }
        let Some(Availability::Readable(snapshot)) = &location.report.availability else {
            return None;
        };
        let index = self.indexes.get(&location.id)?;
        let freshness = snapshot.coverage.as_ref()?.freshness();
        let busy = location.report.queued || self.reading.contains_key(&location.id);
        // Only an incremental watch refresh preserves the same live tree.
        // A second burst can already be pending when the first one finishes.
        if (busy && !location.report.refreshing)
            || !matches!(freshness, Freshness::Current | Freshness::Pending)
        {
            return None;
        }
        if location.report.refreshing || freshness == Freshness::Pending {
            return previous
                .filter(|old| old.index.ptr_eq(index))
                .map(|_| Usage::Refreshing);
        }
        Some(Usage::Ready(Source {
            index: index.clone(),
            root: location.root.to_owned(),
            revision: snapshot.revision.clone()?,
        }))
    }

    fn progress(&self, id: Uuid) -> Option<usize> {
        self.reading
            .get(&id)
            .filter(|p| !p.cancelled.load(Ordering::Relaxed))
            .map(|p| p.seen.load(Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Work {
    Refresh,
    Verify,
    Rebuild,
}

struct Reading {
    drive: platform::IndexDrive,
    progress: Arc<Progress>,
    work: Work,
    refresh: IndexRefreshPolicy,
    revoked: Option<Problem>,
}

struct Manager {
    catalog: Catalog,
    observations: HashMap<Uuid, Observation>,
    live: HashMap<Uuid, Arc<Mutex<LocalIndex>>>,
    queue: VecDeque<(Uuid, Work)>,
    reading: HashMap<Uuid, Reading>,
    deadlines: HashMap<Uuid, i64>,
    anchors: HashMap<Uuid, i64>,
    // Invalidated databases in the current store, including removed registrations.
    pending_cleanup: HashSet<Uuid>,
}

fn duration_until(deadline: i64, now: i64) -> Duration {
    Duration::from_millis(deadline.saturating_sub(now).max(0) as u64)
}

// The legacy tree and an unrestricted recursive registration have the same
// meaning. Never restore a tree collected under different restrictions.
fn binding(config: &IndexConfiguration, loc: &Location) -> Vec<u8> {
    let common = config.common.as_ref().and_then(|r| r.collection.clone());
    let location = loc.rules.as_ref().and_then(|r| r.collection.clone());
    if loc.recursive && common.is_none() && location.is_none() {
        return loc.root_identity.clone();
    }
    let policy = CollectRegisteredIndex {
        root_identity: loc.root_identity.clone(),
        recursive: loc.recursive,
        common,
        location,
        ..Default::default()
    };
    policy.encode_to_vec()
}

enum Change {
    Applied,
    WaitingForReaders,
}

impl Manager {
    fn open(base: PathBuf) -> Result<Self, Problem> {
        let catalog = Catalog::open(base)?;
        let mut manager = Self {
            catalog,
            observations: HashMap::new(),
            live: HashMap::new(),
            queue: VecDeque::new(),
            reading: HashMap::new(),
            deadlines: HashMap::new(),
            anchors: HashMap::new(),
            pending_cleanup: HashSet::new(),
        };
        if platform::index::check_root(&manager.catalog.data).is_ok() {
            for loc in &manager.catalog.profile.registrations {
                let key = id(loc);
                let success = Checkpoint::last_success(
                    &manager.catalog.file(key),
                    &binding(&manager.catalog.profile, loc),
                );
                if success.is_some() {
                    manager.observations.insert(
                        key,
                        Observation {
                            success,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        manager.resume();
        Ok(manager)
    }

    fn state(&self) -> Publication {
        let mut indexes = HashMap::new();
        let mut state = State {
            loaded: true,
            configuration: self.catalog.profile.clone(),
            status: IndexStatus {
                busy: !self.reading.is_empty(),
                configuration_revision: self.catalog.profile.revision,
                locations: vec![],
            },
            storage: self.catalog.data.clone(),
            ..Default::default()
        };
        let storage_ready = self.catalog.data_exists().unwrap_or(false);
        state.storage_problem = if !storage_ready {
            Some(StorageProblem::Unavailable)
        } else if !self.pending_cleanup.is_empty() {
            Some(StorageProblem::Cleanup)
        } else {
            None
        };
        for loc in &self.catalog.profile.registrations {
            let id = id(loc);
            if storage_ready {
                state.disk_bytes += self
                    .catalog
                    .file(id)
                    .symlink_metadata()
                    .map_or(0, |m| m.len());
            }
            let empty = Observation::default();
            let observation = self.observations.get(&id).unwrap_or(&empty);
            let availability = if state.configuration.paused {
                Availability::Blocked(Blocked::Paused.into())
            } else if !loc.enabled {
                Availability::Blocked(Blocked::Disabled.into())
            } else if let Some(snapshot) = &observation.snapshot {
                Availability::Readable(snapshot.clone())
            } else {
                let reason = match observation.problem {
                    Some(Problem::Changed) => Blocked::RootChanged,
                    Some(Problem::Folder(
                        DirectoryError::Disconnected
                        | DirectoryError::NotFound
                        | DirectoryError::TimedOut,
                    )) => Blocked::Disconnected,
                    Some(Problem::Folder(DirectoryError::AccessDenied)) => Blocked::AccessDenied,
                    Some(Problem::Cancelled) => Blocked::Recheck,
                    Some(_) => Blocked::Failed,
                    None => Blocked::NotReady,
                };
                Availability::Blocked(reason.into())
            };
            let next_scan = self.deadlines.get(&id).copied();
            let queued = self
                .queue
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, work)| *work);
            let running = self.reading.get(&id).map(|job| job.work);
            if matches!(availability, Availability::Readable(_)) {
                indexes.insert(id, observation.index.clone());
            }
            let report = Scope {
                registration_id: loc.id.clone(),
                availability: Some(availability),
                watching: observation.watching,
                last_success_unix_ms: observation.success,
                next_scan_unix_ms: next_scan,
                verified_count: observation.count.map(|n| n as u64),
                queued: queued.is_some(),
                reading: self
                    .reading
                    .get(&id)
                    .is_some_and(|job| !job.progress.cancelled.load(Ordering::Relaxed)),
                refreshing: running.max(queued) == Some(Work::Refresh),
                detachable: observation.detachable,
            };
            state.push_report(loc, report, observation.problem);
        }
        Publication {
            state,
            indexes,
            reading: self
                .reading
                .iter()
                .map(|(&key, job)| (key, job.progress.clone()))
                .collect(),
        }
    }

    fn next_wakeup(&self) -> Option<Duration> {
        let now = chrono::Utc::now().timestamp_millis();
        let after = self
            .deadlines
            .iter()
            .filter(|(key, _)| {
                !self.reading.contains_key(*key) && !self.queue.iter().any(|(k, _)| k == *key)
            })
            .map(|(_, deadline)| deadline)
            .min()
            .map(|deadline| duration_until(*deadline, now).min(Duration::from_secs(60)));
        if self
            .observations
            .iter()
            .any(|(key, o)| o.watching && self.live.contains_key(key))
        {
            Some(after.unwrap_or(Duration::MAX).min(Duration::from_secs(2)))
        } else {
            after
        }
    }

    fn enqueue(&mut self, key: Uuid, requested: Work, front: bool) {
        let mut work = requested;
        if let Some(at) = self.queue.iter().position(|(id, _)| *id == key) {
            work = work.max(self.queue.remove(at).unwrap().1);
        }
        if front {
            self.queue.push_front((key, work));
        } else {
            self.queue.push_back((key, work));
        }
    }

    fn stop(&mut self, key: Uuid) {
        self.queue.retain(|(id, _)| *id != key);
        self.live.remove(&key);
        self.deadlines.remove(&key);
        self.anchors.remove(&key);
        if let Some(previous) = self.observations.get_mut(&key) {
            previous.stop();
        }
    }

    fn stop_all(&mut self) {
        self.queue.clear();
        self.live.clear();
        for previous in self.observations.values_mut() {
            previous.stop();
        }
        self.deadlines.clear();
        self.anchors.clear();
    }

    fn resume(&mut self) {
        if self.catalog.profile.paused {
            return;
        }
        for loc in &self.catalog.profile.registrations {
            let key = id(loc);
            if loc.enabled
                && schedule::automatic(loc)
                && !self.live.contains_key(&key)
                && !self.reading.contains_key(&key)
                && !self.deadlines.contains_key(&key)
                && !self.queue.iter().any(|(k, _)| *k == key)
            {
                self.queue.push_back((key, Work::Verify));
            }
        }
    }

    fn current_revision(&self, key: Uuid) -> Option<&drift_core::v1::IndexRevision> {
        self.observations
            .get(&key)?
            .snapshot
            .as_ref()?
            .revision
            .as_ref()
    }

    fn published_instance(
        &self,
        key: Uuid,
        index: &Weak<Mutex<LocalIndex>>,
        revision: &drift_core::v1::IndexRevision,
    ) -> bool {
        self.current_revision(key) == Some(revision) && self.observations[&key].index.ptr_eq(index)
    }

    fn revoke(
        &mut self,
        key: Uuid,
        index: &Weak<Mutex<LocalIndex>>,
        revision: &drift_core::v1::IndexRevision,
        reason: Problem,
    ) {
        if !self.published_instance(key, index, revision) {
            return;
        }
        if let Some(job) = self.reading.get_mut(&key) {
            job.progress.cancelled.store(true, Ordering::Relaxed);
            let previous = self.observations.get_mut(&key).unwrap();
            previous.stop();
            previous.problem = Some(reason);
            job.revoked = Some(reason);
            return;
        }
        let Some(loc) = self
            .catalog
            .profile
            .registrations
            .iter()
            .find(|l| id(l) == key)
            .cloned()
        else {
            return;
        };
        let previous = self.observations[&key].success;
        self.stop(key);
        let state = self.failure(&loc, reason, previous);
        self.observations.insert(key, state);
        self.resume();
    }

    fn apply(&mut self, command: Command) -> Result<u64, Problem> {
        self.try_apply(&command).expect("idle manager")
    }

    // While a reader still owns its SQLite connection, dispatch retains the
    // request and retries it after completion. No other edit can overtake it.
    fn try_apply(&mut self, command: &Command) -> Option<Result<u64, Problem>> {
        let result = self.change(command);
        if matches!(result, Ok(Change::WaitingForReaders)) {
            return None;
        }
        // A failed move or policy edit must not strand a stopped scope.
        self.resume();
        Some(result.map(|_| self.catalog.profile.revision))
    }

    fn interrupt_readers(
        &mut self,
        profile: &IndexConfiguration,
        affects: impl Fn(Uuid) -> bool,
    ) -> Result<bool, Problem> {
        if !self.reading.keys().copied().any(&affects) {
            return Ok(false);
        }
        // Catalog::save checks the final profile again after the wait.
        configuration::validate(profile, &self.catalog.base)?;
        for (&key, job) in &self.reading {
            if !affects(key) {
                continue;
            }
            job.progress.cancelled.store(true, Ordering::Relaxed);
            if let Some(last) = self.observations.get_mut(&key) {
                last.stop();
            }
        }
        Ok(true)
    }

    fn change(&mut self, command: &Command) -> Result<Change, Problem> {
        let scope = command::scope(command, &self.catalog.profile)?;
        let mut profile = self.catalog.profile.clone();
        let action = command.action.as_ref().ok_or(Problem::Invalid)?;
        match action {
            Edit::Retry(_) => {}
            Edit::Add(folder) => self.catalog.register(vec![path(folder)?], false)?,
            Edit::Introduce(input) => {
                let folders = input
                    .folders
                    .iter()
                    .map(path)
                    .collect::<Result<Vec<_>, _>>()?;
                if !folders.is_empty() {
                    let available = platform::index::fixed_roots();
                    if folders.iter().any(|folder| !available.contains(folder)) {
                        return Err(Problem::Invalid);
                    }
                }
                self.catalog.register(folders, true)?;
            }
            Edit::Rules(rules) => {
                let rules = (*rules != IndexRules::default()).then(|| rules.clone());
                if let Some(key) = scope {
                    profile
                        .registrations
                        .iter_mut()
                        .find(|l| id(l) == key)
                        .ok_or(Problem::Invalid)?
                        .rules = rules;
                } else {
                    profile.common = rules;
                }
                let changed: Vec<_> = profile
                    .registrations
                    .iter()
                    .zip(&self.catalog.profile.registrations)
                    .filter(|(a, b)| binding(&profile, a) != binding(&self.catalog.profile, b))
                    .map(|(l, _)| id(l))
                    .collect();
                if self.interrupt_readers(&profile, |key| changed.contains(&key))? {
                    return Ok(Change::WaitingForReaders);
                }
                self.catalog.save(profile)?;
                self.discard(&changed);
            }
            Edit::Pause(paused) => {
                profile.paused = *paused;
                if *paused && self.interrupt_readers(&profile, |_| true)? {
                    return Ok(Change::WaitingForReaders);
                }
                self.catalog.save(profile)?;
                if *paused {
                    self.stop_all();
                }
            }
            Edit::Clear(_) => {
                profile.paused = true;
                if self.interrupt_readers(&profile, |_| true)? {
                    return Ok(Change::WaitingForReaders);
                }
                self.catalog.save(profile)?;
                self.stop_all();
                let mut keys = self.pending_cleanup.clone();
                keys.extend(self.catalog.profile.registrations.iter().map(id));
                for key in keys {
                    if self.remove_data(key).is_ok() {
                        self.observations.remove(&key);
                    }
                }
                // Here deletion itself is the requested operation.
                if !self.pending_cleanup.is_empty() {
                    return Err(Problem::Storage);
                }
            }
            Edit::MoveStorage(storage) => {
                let parent = storage.parent.as_ref().map(path).transpose()?;
                let target = self.catalog.storage_target(parent)?;
                if target == self.catalog.data {
                    return Ok(Change::Applied);
                }
                if self.interrupt_readers(&profile, |_| true)? {
                    return Ok(Change::WaitingForReaders);
                }
                self.stop_all();
                // Never copy an invalidated database into the new store.
                for key in self.pending_cleanup.clone() {
                    self.remove_data(key)?;
                }
                self.catalog.move_data(target)?;
            }
            Edit::Sync(_) | Edit::Rebuild(_) => {
                let key = scope.ok_or(Problem::Invalid)?;
                if profile.paused
                    || !profile
                        .registrations
                        .iter()
                        .any(|l| id(l) == key && l.enabled)
                {
                    return Err(Problem::Invalid);
                }
                let work = if matches!(action, Edit::Rebuild(_)) {
                    Work::Rebuild
                } else {
                    Work::Verify
                };
                self.enqueue(key, work, true);
            }
            Edit::Remove(_) => {
                let key = scope.ok_or(Problem::Invalid)?;
                let at = profile
                    .registrations
                    .iter()
                    .position(|l| id(l) == key)
                    .ok_or(Problem::Invalid)?;
                profile.registrations.remove(at);
                if self.interrupt_readers(&profile, |reader| reader == key)? {
                    return Ok(Change::WaitingForReaders);
                }
                self.catalog.save(profile)?;
                self.discard(&[key]);
            }
            Edit::Enable(_)
            | Edit::Refresh(_)
            | Edit::Retain(_)
            | Edit::Hide(_)
            | Edit::Show(_)
            | Edit::Exclude(_)
            | Edit::Include(_) => {
                let key = scope.ok_or(Problem::Invalid)?;
                let loc = profile
                    .registrations
                    .iter_mut()
                    .find(|l| id(l) == key)
                    .ok_or(Problem::Invalid)?;
                let hide = matches!(action, Edit::Hide(_) | Edit::Show(_));
                let invalidate = matches!(action, Edit::Exclude(_) | Edit::Include(_));
                let restart = matches!(action, Edit::Enable(_));
                let was_watching = matches!(action, Edit::Refresh(_))
                    .then(|| loc.refresh.as_ref().unwrap().watch_changes);
                match action {
                    Edit::Enable(value) => loc.enabled = *value,
                    Edit::Refresh(refresh) => loc.refresh = Some(*refresh),
                    Edit::Retain(value) => loc.retain_when_disconnected = *value,
                    Edit::Hide(folder) | Edit::Exclude(folder) => {
                        let folder = path(folder)?;
                        if !contains(&root(loc), &folder) || contains(&folder, &root(loc)) {
                            return Err(Problem::Invalid);
                        }
                        platform::index::check_directory(&folder)?;
                        let items = if hide {
                            &mut loc.hidden
                        } else {
                            &mut loc.excluded
                        };
                        items.push(encode(&folder));
                    }
                    Edit::Show(folder) | Edit::Include(folder) => {
                        let folder = path(folder)?;
                        let items = if hide {
                            &mut loc.hidden
                        } else {
                            &mut loc.excluded
                        };
                        let at = items
                            .iter()
                            .position(|p| *p == encode(&folder))
                            .ok_or(Problem::Invalid)?;
                        items.remove(at);
                    }
                    _ => unreachable!(),
                }
                let disable = restart && !loc.enabled;
                if profile == self.catalog.profile {
                    return Ok(Change::Applied);
                }
                if (invalidate || disable)
                    && self.interrupt_readers(&profile, |reader| reader == key)?
                {
                    return Ok(Change::WaitingForReaders);
                }
                self.catalog.save(profile)?;
                if invalidate {
                    self.discard(&[key]);
                } else if restart {
                    self.stop(key);
                } else if let Some(was_watching) = was_watching {
                    self.replan(key, was_watching);
                }
            }
        }
        Ok(Change::Applied)
    }

    // Scheduling and watching affect future observations. A timer change
    // alone never invalidates data, releases a watch or opens the source.
    fn replan(&mut self, key: Uuid, was_watching: bool) {
        // A running reader owns its watch until it returns. Apply the
        // latest schedule when publishing its result.
        if self.reading.contains_key(&key) {
            return;
        }
        let Some(live) = self.live.get(&key) else {
            // resume() will requeue only enabled automatic registrations.
            self.stop(key);
            return;
        };
        let loc = self
            .catalog
            .profile
            .registrations
            .iter()
            .find(|l| id(l) == key)
            .unwrap();
        let watch = loc.refresh.as_ref().unwrap().watch_changes;
        self.anchors.remove(&key);
        self.deadlines.remove(&key);
        let now = chrono::Utc::now().timestamp_millis();
        if let Some(next) = schedule::next(loc, now) {
            self.anchors.insert(key, now);
            self.deadlines.insert(key, next);
        }
        if was_watching && !watch {
            live.lock().unwrap().changes = None;
            self.observations.get_mut(&key).unwrap().watching = false;
            self.queue
                .retain(|(id, work)| *id != key || *work != Work::Refresh);
        } else if !was_watching && watch {
            // The unwatched interval has no continuity guarantee.
            self.enqueue(key, Work::Verify, false);
        }
    }

    // The configuration is already durable. Publish a cleanup failure in
    // storage status without rejecting the revision the editor just saved.
    fn discard(&mut self, keys: &[Uuid]) {
        for &key in keys {
            self.stop(key);
            self.observations.remove(&key);
            let _ = self.remove_data(key);
        }
    }

    fn remove_data(&mut self, key: Uuid) -> Result<(), Problem> {
        let result = self.catalog.remove_data(key);
        if result.is_ok() {
            self.pending_cleanup.remove(&key);
        } else {
            self.pending_cleanup.insert(key);
        }
        result
    }

    fn tick(&mut self) -> bool {
        let now = chrono::Utc::now().timestamp_millis();
        for loc in &self.catalog.profile.registrations {
            let key = id(loc);
            if let Some(&anchor) = self.anchors.get(&key)
                && let Some(next) = schedule::next(loc, anchor)
            {
                self.deadlines.insert(key, next);
            }
        }
        let keys: Vec<_> = self.catalog.profile.registrations.iter().map(id).collect();
        let mut queued = false;
        for key in keys {
            if self.reading.contains_key(&key) || self.queue.iter().any(|(k, _)| *k == key) {
                continue;
            }
            let mut work = self
                .deadlines
                .get(&key)
                .filter(|&&t| now >= t)
                .map(|_| Work::Verify);
            if let Some(live) = self.live.get(&key)
                && let Ok(mut index) = live.try_lock()
            {
                index.poll();
                match index.engine.freshness() {
                    Freshness::Recheck => work = Some(Work::Rebuild),
                    Freshness::Pending if work.is_none() => work = Some(Work::Refresh),
                    _ => {}
                }
            }
            if let Some(work) = work {
                self.enqueue(key, work, false);
                queued = true;
            }
        }
        queued
    }

    fn begin(
        &mut self,
        key: Uuid,
        work: Work,
        drive: platform::IndexDrive,
        progress: Arc<Progress>,
    ) -> Result<scan::Scan, Problem> {
        let loc = self
            .catalog
            .profile
            .registrations
            .iter()
            .find(|l| id(l) == key)
            .expect("only registered locations can be queued")
            .clone();
        debug_assert!(
            loc.enabled && !self.catalog.profile.paused && !self.reading.contains_key(&key)
        );
        // A verification replaces the tree. Withdraw its old generation before
        // exposing the first observation from the replacement.
        if work != Work::Refresh
            && let Some(last) = self.observations.get_mut(&key)
        {
            last.stop();
        }
        self.reading.insert(
            key,
            Reading {
                drive,
                work,
                progress: progress.clone(),
                refresh: loc.refresh.unwrap(),
                revoked: None,
            },
        );
        self.prepare(key, &loc, work, progress)
    }

    fn complete(&mut self, key: Uuid, result: Result<scan::Completed, Problem>) {
        let Reading {
            progress,
            work,
            refresh: original_refresh,
            revoked,
            ..
        } = self
            .reading
            .remove(&key)
            .expect("one completion per reader");
        let previous = self.observations.get(&key).and_then(|o| o.success);
        let loc = self
            .catalog
            .profile
            .registrations
            .iter()
            .find(|l| id(l) == key)
            .expect("a registration cannot be removed while its reader is active")
            .clone();
        let result = if progress.cancelled.load(Ordering::Relaxed) {
            Err(revoked.unwrap_or(Problem::Cancelled))
        } else {
            result
        };
        let reschedule = work != Work::Refresh || result.is_err();
        let now = chrono::Utc::now().timestamp_millis();
        if reschedule {
            self.deadlines.remove(&key);
            self.anchors.remove(&key);
        }
        let state = match result {
            Ok(scan::Completed { index, observation }) => {
                self.live.insert(key, index);
                if reschedule && let Some(next) = schedule::next(&loc, now) {
                    self.deadlines.insert(key, next);
                    self.anchors.insert(key, now);
                }
                observation
            }
            Err(error) => {
                self.live.remove(&key);
                self.failure(&loc, error, previous)
            }
        };
        progress.log_scan(
            &self.catalog.base,
            key,
            match work {
                Work::Rebuild => "rebuild",
                Work::Verify => "verify",
                Work::Refresh => "refresh",
            },
            match state.problem {
                None => "ok",
                Some(Problem::Cancelled) => "cancelled",
                Some(Problem::Folder(error)) => error.as_str_name(),
                Some(Problem::Storage) => "storage",
                Some(Problem::Busy) => "busy",
                Some(Problem::StaleRevision) => "stale_revision",
                Some(Problem::Invalid) => "invalid",
                Some(Problem::Overlap) => "overlap",
                Some(Problem::Changed) => "changed",
            },
            state.count,
            state.snapshot.as_ref().and_then(|s| s.coverage.as_ref()),
        );
        self.observations.insert(key, state);
        if self.live.contains_key(&key) && loc.refresh != Some(original_refresh) {
            self.replan(key, original_refresh.watch_changes);
        }
    }

    fn failure(
        &mut self,
        loc: &Location,
        problem: Problem,
        mut previous: Option<i64>,
    ) -> Observation {
        let key = id(loc);
        if matches!(
            problem,
            Problem::Folder(DirectoryError::AccessDenied) | Problem::Changed
        ) || (!loc.retain_when_disconnected
            && matches!(
                problem,
                Problem::Folder(DirectoryError::Disconnected | DirectoryError::NotFound)
            ))
        {
            let _ = self.remove_data(key);
            previous = None;
        }
        if problem != Problem::Cancelled && schedule::automatic(loc) {
            self.deadlines
                .insert(key, chrono::Utc::now().timestamp_millis() + 60_000);
        }
        Observation {
            success: previous,
            problem: Some(problem),
            ..Default::default()
        }
    }
}
