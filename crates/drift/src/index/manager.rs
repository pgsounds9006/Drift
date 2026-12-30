//! The application owns registered locations. Windows, tabs and searches
//! never start a collector merely by visiting a folder.
mod catalog;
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
    collections::{HashMap, VecDeque},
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

#[derive(Clone)]
pub(crate) enum Command {
    Add(PathBuf),
    #[cfg(any(feature = "onboarding", test))]
    Introduce(Vec<PathBuf>),
    At(u64, Box<Command>),
    Pause(bool),
    Enable(Uuid, bool),
    Refresh(Uuid, IndexRefreshPolicy),
    Retain(Uuid, bool),
    Rules(Option<Uuid>, Box<IndexRules>),
    Hide(Uuid, PathBuf, bool),
    Exclude(Uuid, PathBuf),
    Include(Uuid, PathBuf),
    Remove(Uuid),
    Sync(Uuid),
    Rebuild(Uuid),
    Move(Option<PathBuf>),
    Retry,
    Clear,
    // A cancelled recheck can restart from the same saved generation.
    // A late access check must match both the instance and the revision.
    Revoke(
        Uuid,
        Weak<Mutex<LocalIndex>>,
        drift_core::v1::IndexRevision,
        Problem,
    ),
}

impl Command {
    // Only commands which change the active collector or its storage
    // need to wait for it. Search-only policy never touches that tree.
    fn interrupts(&self, key: Uuid, profile: &IndexConfiguration) -> bool {
        match self {
            Self::At(revision, command) if *revision == profile.revision => {
                command.interrupts(key, profile)
            }
            Self::Pause(true) | Self::Clear | Self::Move(_) => true,
            Self::Rules(scope, rules) if scope.is_none_or(|id| id == key) => {
                let old = match scope {
                    None => profile.common.as_ref(),
                    Some(_) => profile
                        .registrations
                        .iter()
                        .find(|l| id(l) == key)
                        .and_then(|l| l.rules.as_ref()),
                };
                rules.collection.as_ref() != old.and_then(|r| r.collection.as_ref())
            }
            Self::Enable(id, false)
            | Self::Remove(id)
            | Self::Exclude(id, _)
            | Self::Include(id, _)
                if *id == key =>
            {
                true
            }
            _ => false,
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

#[derive(Clone)]
pub(crate) struct Status {
    pub id: Uuid,
    pub root: PathBuf,
    pub excluded: Vec<PathBuf>,
    pub enabled: bool,
    pub refresh: IndexRefreshPolicy,
    pub retain: bool,
    pub hidden: Vec<PathBuf>,
    pub watching: bool,
    pub next_scan: Option<i64>,
    pub queued: bool,
    // Applying watch events keeps the published snapshot available. A queued
    // full verification takes precedence even while a refresh is finishing.
    pub refreshing: bool,
    observation: Observation,
}

impl Status {
    #[cfg(test)]
    pub fn set_omissions(&mut self, reasons: Vec<IndexOmission>) {
        let snapshot = self.observation.snapshot.get_or_insert_default();
        snapshot.coverage.get_or_insert_default().omissions =
            reasons.into_iter().map(i32::from).collect();
    }
    pub fn count(&self) -> usize {
        self.observation.count.unwrap_or_default()
    }
    pub fn verified(&self) -> bool {
        self.observation.count.is_some()
    }
    pub fn success(&self) -> Option<i64> {
        self.observation.success
    }
    #[cfg(test)]
    pub fn omissions(&self) -> Vec<IndexOmission> {
        self.observation
            .snapshot
            .as_ref()
            .unwrap()
            .coverage
            .as_ref()
            .unwrap()
            .omissions()
            .collect()
    }
    pub fn problem(&self) -> Option<Problem> {
        self.observation.problem
    }
}

#[derive(Default, Clone)]
pub(crate) struct State {
    pub locations: Vec<Status>,
    pub paused: bool,
    pub loaded: bool,
    pub search_revision: u64,
    pub retired_through: u64,
    pub fixed_roots: Vec<PathBuf>,
    pub configuration: IndexConfiguration,
    pub status: IndexStatus,
    pub storage: PathBuf,
    pub disk_bytes: u64,
    pub unavailable: Option<Problem>,
    pub custom_storage: bool,
    pub problem: Option<Problem>,
    reading: HashMap<Uuid, Arc<Progress>>,
}

impl State {
    pub fn usage_source(&self, path: &std::path::Path) -> Option<super::analysis::usage::Source> {
        if !self.loaded || self.paused || self.unavailable.is_some() {
            return None;
        }
        let location = self
            .locations
            .iter()
            .find(|loc| path.starts_with(&loc.root))?;
        if !location.enabled
            || !location.watching
            || location.queued
            || self.reading.contains_key(&location.id)
            || location.problem().is_some()
        {
            return None;
        }
        let snapshot = location.observation.snapshot.as_ref()?;
        if snapshot.coverage.as_ref()?.freshness() != Freshness::Current {
            return None;
        }
        Some(super::analysis::usage::Source {
            index: location.observation.index.clone(),
            root: location.root.clone(),
            revision: snapshot.revision.clone()?,
        })
    }

    pub fn busy(&self) -> bool {
        !self.reading.is_empty()
    }
    pub fn collecting(&self) -> bool {
        self.locations
            .iter()
            .any(|loc| !loc.refreshing && (loc.queued || self.progress(loc.id).is_some()))
    }
    pub fn progress(&self, id: Uuid) -> Option<usize> {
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
    problem: Option<Problem>,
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
            problem: None,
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

    fn state(&self) -> State {
        let mut state = State {
            loaded: true,
            configuration: self.catalog.profile.clone(),
            reading: self
                .reading
                .iter()
                .map(|(&key, job)| (key, job.progress.clone()))
                .collect(),
            status: IndexStatus {
                configuration_revision: self.catalog.profile.revision,
                locations: vec![],
            },
            paused: self.catalog.profile.paused,
            storage: self.catalog.data.clone(),
            custom_storage: self.catalog.profile.storage.is_some(),
            problem: self.problem,
            ..Default::default()
        };
        let storage_ready = self.catalog.data_exists().unwrap_or(false);
        if !storage_ready && state.problem.is_none() {
            state.problem = Some(Problem::Storage);
        }
        for loc in &self.catalog.profile.registrations {
            let id = id(loc);
            if storage_ready {
                state.disk_bytes += self
                    .catalog
                    .file(id)
                    .symlink_metadata()
                    .map_or(0, |m| m.len());
            }
            let observation = self.observations.get(&id).cloned().unwrap_or_default();
            let availability = if state.paused {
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
            state.status.locations.push(Scope {
                registration_id: loc.id.clone(),
                availability: Some(availability),
                watching: observation.watching,
                last_success_unix_ms: observation.success,
                next_scan_unix_ms: next_scan,
            });
            let queued = self
                .queue
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, work)| *work);
            let running = self.reading.get(&id).map(|job| job.work);
            state.locations.push(Status {
                id,
                root: root(loc),
                excluded: loc.excluded.iter().filter_map(|p| path(p).ok()).collect(),
                enabled: loc.enabled,
                refresh: loc.refresh.unwrap(),
                retain: loc.retain_when_disconnected,
                hidden: loc.hidden.iter().filter_map(|p| path(p).ok()).collect(),
                watching: observation.watching,
                next_scan,
                queued: queued.is_some(),
                refreshing: running.max(queued) == Some(Work::Refresh),
                observation,
            });
        }
        state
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

    fn apply(&mut self, command: Command) -> Result<(), Problem> {
        let result = self.change(command);
        // A failed move or policy edit must not strand a stopped scope.
        self.resume();
        result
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

    fn change(&mut self, command: Command) -> Result<(), Problem> {
        let mut profile = self.catalog.profile.clone();
        match command {
            Command::Retry => {}
            Command::Revoke(key, index, revision, reason) => {
                if !self.published_instance(key, &index, &revision) {
                    return Ok(());
                }
                let loc = profile
                    .registrations
                    .iter()
                    .find(|l| id(l) == key)
                    .ok_or(Problem::Invalid)?;
                let previous = self.observations[&key].success;
                self.stop(key);
                let state = self.failure(loc, reason, previous);
                self.observations.insert(key, state);
            }
            Command::At(revision, cmd) => {
                if profile.revision != revision {
                    return Err(Problem::StaleRevision);
                }
                return self.change(*cmd);
            }
            Command::Add(folder) => self.catalog.register(vec![folder], false)?,
            #[cfg(any(feature = "onboarding", test))]
            Command::Introduce(folders) => {
                if !folders.is_empty() {
                    let available = platform::index::fixed_roots();
                    if folders.iter().any(|folder| !available.contains(folder)) {
                        return Err(Problem::Invalid);
                    }
                }
                self.catalog.register(folders, true)?;
            }
            Command::Rules(scope, rules) => {
                let rules = (*rules != IndexRules::default()).then_some(*rules);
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
                self.catalog.save(profile)?;
                self.discard(&changed)?;
            }
            Command::Pause(paused) => {
                profile.paused = paused;
                self.catalog.save(profile)?;
                if paused {
                    self.stop_all();
                }
            }
            Command::Clear => {
                profile.paused = true;
                self.catalog.save(profile)?;
                self.stop_all();
                let mut result = Ok(());
                for loc in &self.catalog.profile.registrations {
                    let key = id(loc);
                    match self.catalog.remove_data(key) {
                        Ok(()) => {
                            self.observations.remove(&key);
                        }
                        Err(error) => result = Err(error),
                    }
                }
                result?;
            }
            Command::Move(parent) => {
                self.stop_all();
                self.catalog.move_data(parent)?;
            }
            Command::Sync(key) | Command::Rebuild(key) => {
                if profile.paused
                    || !profile
                        .registrations
                        .iter()
                        .any(|l| id(l) == key && l.enabled)
                {
                    return Err(Problem::Invalid);
                }
                let work = if matches!(command, Command::Rebuild(_)) {
                    Work::Rebuild
                } else {
                    Work::Verify
                };
                self.enqueue(key, work, true);
            }
            Command::Remove(key) => {
                let at = profile
                    .registrations
                    .iter()
                    .position(|l| id(l) == key)
                    .ok_or(Problem::Invalid)?;
                profile.registrations.remove(at);
                self.catalog.save(profile)?;
                self.discard(&[key])?;
            }
            Command::Enable(key, _)
            | Command::Refresh(key, _)
            | Command::Retain(key, _)
            | Command::Hide(key, _, _)
            | Command::Exclude(key, _)
            | Command::Include(key, _) => {
                let loc = profile
                    .registrations
                    .iter_mut()
                    .find(|l| id(l) == key)
                    .ok_or(Problem::Invalid)?;
                let hide = matches!(command, Command::Hide(..));
                let invalidate = matches!(command, Command::Exclude(..) | Command::Include(..));
                let restart = matches!(command, Command::Enable(..));
                let was_watching = matches!(command, Command::Refresh(..))
                    .then(|| loc.refresh.as_ref().unwrap().watch_changes);
                match command {
                    Command::Enable(_, value) => loc.enabled = value,
                    Command::Refresh(_, refresh) => loc.refresh = Some(refresh),
                    Command::Retain(_, value) => loc.retain_when_disconnected = value,
                    Command::Hide(_, folder, true) | Command::Exclude(_, folder) => {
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
                    Command::Hide(_, folder, false) | Command::Include(_, folder) => {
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
                if profile == self.catalog.profile {
                    return Ok(());
                }
                self.catalog.save(profile)?;
                if invalidate {
                    self.discard(&[key])?;
                } else if restart {
                    self.stop(key);
                } else if let Some(was_watching) = was_watching {
                    self.replan(key, was_watching);
                }
            }
        }
        Ok(())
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

    fn discard(&mut self, keys: &[Uuid]) -> Result<(), Problem> {
        let mut result = Ok(());
        for &key in keys {
            self.stop(key);
            self.observations.remove(&key);
            if let Err(problem) = self.catalog.remove_data(key) {
                result = Err(problem);
            }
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
            if self.catalog.remove_data(key).is_err() {
                self.problem = Some(Problem::Storage);
            }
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
