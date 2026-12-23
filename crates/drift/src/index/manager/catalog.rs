//! Machine-local registrations are independent of the disposable SQLite files.
//! One owner per profile; another process cannot change policy under a scan.
use super::{Location, Problem, Schedule};
use crate::{platform, storage};
use drift_core::v1::{DirectoryError, IndexProfile, PathValue};
use prost::Message;
use std::{
    collections::HashSet,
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
    pub profile: IndexProfile,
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
        let original = match fs::read(base.join("locations.pb")) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let profile = IndexProfile::decode(original.as_deref().unwrap_or_default())
            .map_err(|_| Problem::Storage)?;
        let data = profile
            .storage
            .as_ref()
            .map(path)
            .transpose()?
            .unwrap_or_else(|| base.clone());
        if data != base && data.file_name().and_then(|s| s.to_str()) != Some("Drift-Index") {
            return Err(Problem::Storage);
        }
        let mut seen = HashSet::new();
        for loc in &profile.locations {
            let folder = path(loc.root.as_ref().ok_or(Problem::Storage)?)?;
            if !seen.insert(&loc.id)
                || loc.id.len() != 16
                || loc.root_identity.is_empty()
                || Schedule::try_from(loc.schedule).is_err()
                || contains(&base, &folder)
                || contains(&data, &folder)
            {
                return Err(Problem::Storage);
            }
            for excluded in &loc.excluded {
                let sub = path(excluded)?;
                if !contains(&folder, &sub) || contains(&sub, &folder) {
                    return Err(Problem::Storage);
                }
            }
        }
        Ok(Self {
            _lock: lock,
            base,
            data,
            profile,
            original,
        })
    }

    pub fn save(&mut self, next: IndexProfile) -> Result<(), Problem> {
        storage::write(
            &self.base.join("locations.pb"),
            &mut self.original,
            next.encode_to_vec(),
        )
        .map_err(|_| Problem::Storage)?;
        self.profile = next;
        Ok(())
    }

    pub fn register(&mut self, folder: PathBuf) -> Result<(), Problem> {
        if !folder.is_absolute() || contains(&self.base, &folder) || contains(&self.data, &folder) {
            return Err(Problem::Invalid);
        }
        let identity = platform::index::root_token(&folder)?;
        if self.profile.locations.iter().any(|l| {
            l.root_identity == identity
                || contains(&root(l), &folder)
                || contains(&folder, &root(l))
        }) {
            return Err(Problem::Overlap);
        }
        let mut next = self.profile.clone();
        next.locations.push(Location {
            id: Uuid::new_v4().as_bytes().to_vec(),
            root: Some(encode(&folder)),
            root_identity: identity,
            ..Default::default()
        });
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

    pub fn move_data(&mut self, parent: Option<PathBuf>) -> Result<(), Problem> {
        let target = if let Some(parent) = parent {
            platform::index::check_root(&parent)?;
            if contains(&self.base, &parent) || contains(&self.data, &parent) {
                return Err(Problem::Invalid);
            }
            parent.join("Drift-Index")
        } else {
            self.base.clone()
        };
        if target == self.data {
            return Ok(());
        }
        if target != self.base
            && self
                .profile
                .locations
                .iter()
                .any(|l| contains(&target, &root(l)) || contains(&root(l), &target))
        {
            return Err(Problem::Overlap);
        }
        fs::create_dir_all(&target)?;
        platform::index::check_root(&target)?;
        let available = self.data_exists()?;
        let mut created = Vec::new();
        let result = (|| {
            for loc in &self.profile.locations {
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
        for loc in &self.profile.locations {
            if self.remove_data(id(loc)).is_err() {
                outcome = Err(Problem::Storage);
            }
        }
        self.data = target;
        outcome
    }
}
