//! The application owns registered locations. Windows, tabs and searches
//! never start a collector merely by visiting a folder.
mod catalog;
mod service;
#[cfg(test)]
mod tests;
use super::{
    LocalIndex, Progress, absolute,
    checkpoint::{Checkpoint, Error},
};
use crate::platform;
use catalog::{Catalog, contains, encode, id, path, root};
pub(crate) use drift_core::v1::index_profile::location::Schedule;
use drift_core::v1::{
    CollectIndex, DirectoryError, IndexOmission, collect_index::Mode, index_coverage::Freshness,
    index_profile::Location,
};
pub(crate) use service::Service;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, Weak, atomic::Ordering},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Problem {
    Folder(DirectoryError),
    Storage,
    Busy,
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
    Pause(bool),
    Enable(Uuid, bool),
    Schedule(Uuid, Schedule),
    Exclude(Uuid, PathBuf),
    Include(Uuid, PathBuf),
    Remove(Uuid),
    Sync(Uuid),
    Rebuild(Uuid),
    Move(Option<PathBuf>),
    Retry,
    Clear,
}

impl Command {
    fn interrupts(&self, key: Uuid) -> bool {
        match self {
            Self::Pause(true) | Self::Clear => true,
            Self::Enable(id, false)
            | Self::Remove(id)
            | Self::Exclude(id, _)
            | Self::Include(id, _) => *id == key,
            _ => false,
        }
    }
}

#[derive(Default, Clone)]
struct Observation {
    count: Option<usize>,
    success: Option<i64>,
    pending: bool,
    omissions: Vec<IndexOmission>,
    problem: Option<Problem>,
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
    pub schedule: Schedule,
    pub queued: bool,
    observation: Observation,
}

impl Status {
    pub fn count(&self) -> usize {
        self.observation.count.unwrap_or_default()
    }
    pub fn verified(&self) -> bool {
        self.observation.count.is_some()
    }
    pub fn success(&self) -> Option<i64> {
        self.observation.success
    }
    pub fn pending(&self) -> bool {
        self.observation.pending
    }
    pub fn omissions(&self) -> &[IndexOmission] {
        &self.observation.omissions
    }
    pub fn problem(&self) -> Option<Problem> {
        self.observation.problem
    }
}

#[derive(Default, Clone)]
pub(crate) struct State {
    pub locations: Vec<Status>,
    pub paused: bool,
    pub storage: PathBuf,
    pub disk_bytes: u64,
    pub unavailable: Option<Problem>,
    pub custom_storage: bool,
    pub problem: Option<Problem>,
    reading: Option<(Uuid, Arc<Progress>)>,
}

impl State {
    pub fn busy(&self) -> bool {
        self.reading.is_some()
    }
    pub fn progress(&self, id: Uuid) -> Option<usize> {
        self.reading
            .as_ref()
            .filter(|(current, _)| *current == id)
            .map(|(_, p)| p.seen.load(Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Work {
    Refresh,
    Verify,
    Rebuild,
}

struct Manager {
    catalog: Catalog,
    observations: HashMap<Uuid, Observation>,
    live: HashMap<Uuid, Arc<Mutex<LocalIndex>>>,
    queue: VecDeque<(Uuid, Work)>,
    deadlines: HashMap<Uuid, Instant>,
    problem: Option<Problem>,
}

impl Manager {
    fn open(base: PathBuf) -> Result<Self, Problem> {
        let catalog = Catalog::open(base)?;
        let mut manager = Self {
            catalog,
            observations: HashMap::new(),
            live: HashMap::new(),
            queue: VecDeque::new(),
            deadlines: HashMap::new(),
            problem: None,
        };
        if platform::index::check_root(&manager.catalog.data).is_ok() {
            for loc in &manager.catalog.profile.locations {
                let key = id(loc);
                let success =
                    Checkpoint::last_success(&manager.catalog.file(key), &loc.root_identity);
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
        for loc in &self.catalog.profile.locations {
            let id = id(loc);
            if storage_ready {
                state.disk_bytes += self
                    .catalog
                    .file(id)
                    .symlink_metadata()
                    .map_or(0, |m| m.len());
            }
            state.locations.push(Status {
                id,
                root: root(loc),
                excluded: loc.excluded.iter().filter_map(|p| path(p).ok()).collect(),
                enabled: !loc.disabled,
                schedule: loc.schedule(),
                queued: self.queue.iter().any(|(key, _)| *key == id),
                observation: self.observations.get(&id).cloned().unwrap_or_default(),
            });
        }
        state
    }

    fn next_wakeup(&self) -> Option<Duration> {
        let deadline = self
            .deadlines
            .values()
            .min()?
            .saturating_duration_since(Instant::now());
        Some(if self.live.is_empty() {
            deadline
        } else {
            deadline.min(Duration::from_secs(2))
        })
    }

    fn stop(&mut self, key: Uuid) {
        self.queue.retain(|(id, _)| *id != key);
        self.live.remove(&key);
        self.deadlines.remove(&key);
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
    }

    fn resume(&mut self) {
        if self.catalog.profile.paused {
            return;
        }
        for loc in &self.catalog.profile.locations {
            let key = id(loc);
            if !loc.disabled
                && loc.schedule() != Schedule::Manual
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

    fn change(&mut self, command: Command) -> Result<(), Problem> {
        let mut profile = self.catalog.profile.clone();
        match command {
            Command::Retry => {}
            Command::Add(folder) => self.catalog.register(folder)?,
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
                for loc in &self.catalog.profile.locations {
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
                        .locations
                        .iter()
                        .any(|l| id(l) == key && !l.disabled)
                {
                    return Err(Problem::Invalid);
                }
                self.queue.retain(|(k, _)| *k != key);
                let work = if matches!(command, Command::Rebuild(_)) {
                    Work::Rebuild
                } else {
                    Work::Verify
                };
                self.queue.push_front((key, work));
            }
            Command::Remove(key) => {
                let at = profile
                    .locations
                    .iter()
                    .position(|l| id(l) == key)
                    .ok_or(Problem::Invalid)?;
                self.stop(key);
                self.catalog.remove_data(key)?;
                self.observations.remove(&key);
                profile.locations.remove(at);
                self.catalog.save(profile)?;
            }
            Command::Enable(key, _)
            | Command::Schedule(key, _)
            | Command::Exclude(key, _)
            | Command::Include(key, _) => {
                let loc = profile
                    .locations
                    .iter_mut()
                    .find(|l| id(l) == key)
                    .ok_or(Problem::Invalid)?;
                let policy_change = matches!(command, Command::Exclude(..) | Command::Include(..));
                match command {
                    Command::Enable(_, enabled) => loc.disabled = !enabled,
                    Command::Schedule(_, schedule) => {
                        if schedule == loc.schedule() {
                            return Ok(());
                        }
                        loc.schedule = schedule.into();
                    }
                    Command::Exclude(_, folder) => {
                        let parent = root(loc);
                        if !contains(&parent, &folder) || contains(&folder, &parent) {
                            return Err(Problem::Invalid);
                        }
                        platform::index::check_root(&folder)?;
                        for other in &loc.excluded {
                            let sub = path(other)?;
                            if contains(&sub, &folder) || contains(&folder, &sub) {
                                return Err(Problem::Overlap);
                            }
                        }
                        loc.excluded.push(encode(&folder));
                    }
                    Command::Include(_, folder) => {
                        let at = loc
                            .excluded
                            .iter()
                            .position(|p| *p == encode(&folder))
                            .ok_or(Problem::Invalid)?;
                        loc.excluded.remove(at);
                    }
                    _ => unreachable!(),
                }
                if policy_change {
                    self.stop(key);
                    self.catalog.remove_data(key)?;
                    self.observations.remove(&key);
                }
                self.catalog.save(profile)?;
                if !policy_change {
                    self.stop(key);
                }
            }
        }
        Ok(())
    }

    fn tick(&mut self) -> bool {
        let now = Instant::now();
        let mut queued = false;
        for (&key, &deadline) in &self.deadlines {
            let mut work = (now >= deadline).then_some(Work::Verify);
            if let Some(live) = self.live.get(&key)
                && let Ok(mut index) = live.try_lock()
            {
                index.poll();
                match index.freshness {
                    Freshness::Recheck => work = Some(Work::Rebuild),
                    Freshness::Pending if work.is_none() => work = Some(Work::Refresh),
                    _ => {}
                }
            }
            if let Some(work) = work {
                self.queue.push_back((key, work));
                queued = true;
            }
        }
        queued
    }

    fn process(&mut self, key: Uuid, work: Work, progress: Arc<Progress>) {
        let Some(loc) = self
            .catalog
            .profile
            .locations
            .iter()
            .find(|l| id(l) == key)
            .cloned()
        else {
            return;
        };
        if loc.disabled || self.catalog.profile.paused {
            return;
        }
        let schedule = loc.schedule();
        let mut previous = self.observations.get(&key).and_then(|o| o.success);
        let result = self.sync(&loc, work, &mut previous, progress.clone());
        let reschedule = work != Work::Refresh || result.is_err();
        let mut next = match schedule {
            Schedule::Automatic => Duration::from_secs(86400),
            Schedule::Hourly => Duration::from_secs(3600),
            Schedule::Manual => Duration::ZERO,
        };
        let state = match result {
            Ok(observation) => observation,
            Err(error) => {
                self.live.remove(&key);
                let problem = if progress.cancelled.load(Ordering::Relaxed) {
                    Problem::Cancelled
                } else {
                    error
                };
                if matches!(
                    problem,
                    Problem::Folder(DirectoryError::AccessDenied) | Problem::Changed
                ) {
                    if self.catalog.remove_data(key).is_err() {
                        self.problem = Some(Problem::Storage);
                    }
                    previous = None;
                }
                next = Duration::from_secs(60);
                Observation {
                    success: previous,
                    problem: Some(problem),
                    ..Default::default()
                }
            }
        };
        self.observations.insert(key, state);
        if schedule != Schedule::Manual && reschedule {
            self.deadlines.insert(key, Instant::now() + next);
        }
    }

    fn sync(
        &mut self,
        loc: &Location,
        work: Work,
        success: &mut Option<i64>,
        progress: Arc<Progress>,
    ) -> Result<Observation, Problem> {
        progress.check()?;
        let key = id(loc);
        let folder = root(loc);
        let identity = platform::index::root_token(&folder)?;
        if identity != loc.root_identity {
            return Err(Problem::Changed);
        }
        self.catalog.ensure_data()?;
        let file = self.catalog.file(key);
        let mut db = match Checkpoint::open(&file) {
            Err(Error::Corrupt) => {
                self.catalog.remove_data(key)?;
                Checkpoint::open(&file)?
            }
            other => other?,
        };
        let live = self.live.remove(&key);
        let index = if let Some(live) = live.filter(|_| work == Work::Refresh) {
            let mut index = live.lock().unwrap();
            index.progress = Some(progress.clone());
            index.refresh()?;
            drop(index);
            live
        } else {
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
            let mut index = LocalIndex::open(request)?;
            index.progress = Some(progress.clone());
            index.reader.expect_root(&identity);
            if work != Work::Rebuild {
                match db.restore(&mut index, &identity) {
                    Ok(last) => *success = last.or(*success),
                    // No rows or IDs have been published on a failed restore.
                    Err(Error::Corrupt) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            index.scan()?;
            Arc::new(Mutex::new(index))
        };
        let mut current = index.lock().unwrap();
        progress.check()?;
        if platform::index::root_token(&folder)? != identity {
            return Err(Problem::Changed);
        }
        let snapshot = current.snapshot();
        let coverage = snapshot.coverage.unwrap();
        if coverage.freshness() == Freshness::Recheck {
            return Err(DirectoryError::Io.into());
        }
        let pending = coverage.freshness() != Freshness::Current;
        let omissions: Vec<_> = coverage.omissions().collect();
        let complete = !pending && omissions.iter().all(|&o| o == IndexOmission::Excluded);
        let last = if complete {
            Some(chrono::Utc::now().timestamp_millis())
        } else {
            *success
        };
        db.save(&mut current, &identity, last)?;
        current.progress = None;
        let count = current.store.entries.len();
        drop(current);
        let observation = Observation {
            count: Some(count),
            success: last,
            pending,
            omissions,
            problem: None,
            index: Arc::downgrade(&index),
        };
        if loc.schedule() == Schedule::Automatic {
            self.live.insert(key, index);
        }
        Ok(observation)
    }
}
