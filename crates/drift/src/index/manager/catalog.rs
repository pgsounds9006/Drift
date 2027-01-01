//! Machine-local registrations are independent of the disposable SQLite files.
//! One owner per profile; another process cannot change policy under a scan.
use super::{Location, Problem, configuration};
use crate::{platform, storage};
use drift_core::v1::{DirectoryError, IndexConfiguration, PathValue};
use prost::Message;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) fn id(location: &Location) -> Uuid {
    Uuid::from_slice(&location.id).expect("validated registration")
}

pub(super) fn path(value: &PathValue) -> Result<PathBuf, Problem> {
    value
        .valid()
        .then(|| super::super::absolute(value))
        .flatten()
        .ok_or(Problem::Invalid)
}

pub(super) fn root(location: &Location) -> PathBuf {
    path(location.root.as_ref().unwrap()).expect("validated root")
}

pub(super) fn contains(parent: &Path, child: &Path) -> bool {
    platform::path_key(child).starts_with(&platform::path_key(parent))
}

pub(super) fn encode(p: &Path) -> PathValue {
    platform::encode(p.as_os_str())
}

pub(super) struct Catalog {
    _lock: fs::File,
    pub base: PathBuf,
    pub data: PathBuf,
    pub profile: IndexConfiguration,
    original: Option<Vec<u8>>,
}

impl Catalog {
    pub fn open(base: PathBuf) -> Result<Self, Problem> {
        fs::create_dir_all(&base)?;
        platform::index::check_root(&base)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(base.join("owner.lock"))?;
        lock.try_lock().map_err(|_| Problem::Busy)?;
        let (profile, original) = configuration::load(&base)?;
        let data = configuration::validate(&profile, &base)?;
        let mut catalog = Self {
            _lock: lock,
            base,
            data,
            profile,
            original,
        };
        // Older versions let a registration stop after its direct children.
        // Persist the new scope once, before deriving any checkpoint binding.
        if catalog
            .profile
            .registrations
            .iter()
            .any(|loc| !loc.recursive)
        {
            let mut next = catalog.profile.clone();
            for loc in &mut next.registrations {
                loc.recursive = true;
            }
            catalog.save(next)?;
        }
        Ok(catalog)
    }

    pub fn save(&mut self, mut next: IndexConfiguration) -> Result<(), Problem> {
        if next.revision != self.profile.revision {
            return Err(Problem::StaleRevision);
        }
        configuration::validate(&next, &self.base)?;
        next.revision = next.revision.checked_add(1).ok_or(Problem::Storage)?;
        storage::write(
            &self.base.join(configuration::CURRENT),
            &mut self.original,
            next.encode_to_vec(),
        )
        .map_err(|_| Problem::Storage)?;
        self.profile = next;
        Ok(())
    }

    pub fn register(&mut self, folders: Vec<PathBuf>, introduction: bool) -> Result<(), Problem> {
        let mut next = self.profile.clone();
        if introduction {
            if next.introduction_seen {
                return Err(Problem::StaleRevision);
            }
            next.introduction_seen = true;
        }
        for folder in folders {
            if !folder.is_absolute()
                || contains(&self.base, &folder)
                || contains(&self.data, &folder)
            {
                return Err(Problem::Invalid);
            }
            let probe = platform::index::probe(&folder)?;
            let identity = probe.identity;
            if next.registrations.iter().any(|l| {
                l.root_identity == identity
                    || contains(&root(l), &folder)
                    || contains(&folder, &root(l))
            }) {
                return Err(Problem::Overlap);
            }
            let candidates = next
                .registrations
                .iter()
                .filter(|other| platform::index::may_overlap(&identity, &other.root_identity))
                .collect::<Vec<_>>();
            if !candidates.is_empty() {
                for parent in folder.ancestors().skip(1).filter(|p| p.is_absolute()) {
                    if let Ok(token) = platform::index::root_token(parent)
                        && candidates.iter().any(|l| l.root_identity == token)
                    {
                        return Err(Problem::Overlap);
                    }
                }
                for other in candidates {
                    if root(other)
                        .ancestors()
                        .skip(1)
                        .filter(|p| p.is_absolute())
                        .any(|p| {
                            platform::index::root_token(p).is_ok_and(|token| token == identity)
                        })
                    {
                        return Err(Problem::Overlap);
                    }
                }
            }
            next.registrations.push(Location {
                id: Uuid::new_v4().as_bytes().to_vec(),
                root: Some(encode(&folder)),
                root_identity: identity,
                enabled: true,
                recursive: true,
                retain_when_disconnected: true,
                refresh: Some(configuration::automatic()),
                ..Default::default()
            });
        }
        self.save(next)
    }

    pub fn file(&self, id: Uuid) -> PathBuf {
        Self::database(&self.data, id)
    }
    fn database(dir: &Path, id: Uuid) -> PathBuf {
        dir.join(format!("{id}.sqlite3"))
    }

    pub fn data_exists(&self) -> Result<bool, Problem> {
        match platform::index::check_root(&self.data) {
            Ok(()) => Ok(true),
            Err(DirectoryError::NotFound) => Ok(false),
            Err(_) => Err(Problem::Storage),
        }
    }

    pub fn ensure_data(&self) -> Result<(), Problem> {
        if !self.data_exists()? {
            // Recreate only our own cache directory, never the user-selected parent.
            let parent = self.data.parent().ok_or(Problem::Storage)?;
            platform::index::check_root(parent).map_err(|_| Problem::Storage)?;
            fs::create_dir(&self.data)?;
            platform::index::check_root(&self.data).map_err(|_| Problem::Storage)?;
        }
        Ok(())
    }

    pub fn remove_data(&self, id: Uuid) -> Result<(), Problem> {
        if !self.data_exists()? {
            return Ok(());
        }
        let db = self.file(id);
        // No arbitrary path from the UI is accepted as a deletion target.
        for suffix in ["sqlite3-journal", "sqlite3-wal", "sqlite3-shm", "sqlite3"] {
            match fs::remove_file(db.with_extension(suffix)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn storage_target(&self, parent: Option<PathBuf>) -> Result<PathBuf, Problem> {
        let target = if let Some(parent) = parent {
            platform::index::check_root(&parent)?;
            if contains(&self.base, &parent) || contains(&self.data, &parent) {
                return Err(Problem::Invalid);
            }
            parent.join("Drift-Index")
        } else {
            self.base.clone()
        };
        if target != self.base
            && self
                .profile
                .registrations
                .iter()
                .any(|l| contains(&target, &root(l)) || contains(&root(l), &target))
        {
            return Err(Problem::Overlap);
        }
        Ok(target)
    }

    pub fn move_data(&mut self, target: PathBuf) -> Result<(), Problem> {
        fs::create_dir_all(&target)?;
        platform::index::check_root(&target)?;
        let available = self.data_exists()?;
        let mut created = Vec::new();
        let result = (|| {
            for loc in &self.profile.registrations {
                let from = self.file(id(loc));
                if !available || !from.try_exists()? {
                    continue;
                }
                // Opening first lets SQLite recover any interrupted transaction.
                drop(super::Checkpoint::open(&from)?);
                let dest = Self::database(&target, id(loc));
                let mut output = fs::File::create_new(&dest)?;
                created.push(dest);
                io::copy(&mut fs::File::open(from)?, &mut output)?;
                output.sync_all()?;
            }
            let mut next = self.profile.clone();
            next.storage = (target != self.base).then(|| encode(&target));
            self.save(next)
        })();
        if let Err(error) = result {
            for dest in created {
                let _ = fs::remove_file(dest);
            }
            return Err(error);
        }
        let mut outcome = Ok(());
        for loc in &self.profile.registrations {
            if self.remove_data(id(loc)).is_err() {
                outcome = Err(Problem::Storage);
            }
        }
        self.data = target;
        outcome
    }
}
