//! Local collection uses the same directory pages as the listing. A directory
//! must still be the object we observed in its parent before we descend.
use super::{Format, Record, id, read, records, valid};
use crate::{filesystem, platform};
use drift_core::v1::index_root_result::{Root, root::Kind};
use drift_core::v1::{DirectoryError, EntryIdentity, IndexedEntry, ItemKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use windows::Win32::{
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES,
    },
    System::SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

fn unsafe_to_enter(bits: u32) -> bool {
    bits & (platform::cloud::RECALL | FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

pub(crate) fn check_root(path: &Path) -> Result<(), DirectoryError> {
    if !platform::drives::local(path) {
        return Err(DirectoryError::UnsupportedLocation);
    }
    check_directory(path)
}

pub(crate) fn fixed_roots() -> Vec<PathBuf> {
    platform::drives()
        .visible
        .into_iter()
        .filter(|p| platform::drives::local(p))
        .collect()
}

pub(crate) fn probe(path: &Path) -> Result<Root, DirectoryError> {
    let kind = platform::drives::index_kind(path)?;
    let identity = read_root_token(path, record_format(kind))?;
    Ok(Root {
        kind: kind.into(),
        identity,
        can_watch: true,
        can_replay_changes: false,
        case_sensitive: Some(false),
    })
}

// Select a single format per tree. Shares frequently support only the
// 64-bit directory query, even when a handle supports extended IDs.
fn record_format(kind: Kind) -> Format {
    match kind {
        Kind::Network | Kind::Removable => Format::Both,
        _ => Format::Extended,
    }
}

fn format(path: &Path) -> Format {
    platform::drives::index_kind(path).map_or(Format::Extended, record_format)
}

// A directory and any usable ancestor share their volume. Registrations
// never traverse mount points. Avoid reopening unrelated offline shares
// when checking a new local folder against existing roots.
pub(crate) fn may_overlap(a: &[u8], b: &[u8]) -> bool {
    a.len() != 32 || b.len() != 32 || a[..8] == b[..8]
}

/// The volume, file ID and creation time bind a registration to one folder.
pub(crate) fn root_token(path: &Path) -> Result<Vec<u8>, DirectoryError> {
    read_root_token(path, record_format(platform::drives::index_kind(path)?))
}

fn read_root_token(path: &Path, format: Format) -> Result<Vec<u8>, DirectoryError> {
    check_directory(path)?;
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0 | FILE_LIST_DIRECTORY.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(filesystem::classify)?;
    let key = id(&file, format).ok_or(DirectoryError::UnsupportedLocation)?;
    let meta = file.metadata().map_err(filesystem::classify)?;
    if !meta.is_dir() || unsafe_to_enter(meta.file_attributes()) {
        return Err(DirectoryError::UnsupportedLocation);
    }
    Ok(token(key.volume, &key.value, meta.creation_time()))
}

pub(crate) fn check_target(
    path: &Path,
    target: &drift_core::v1::ItemTarget,
) -> Result<(), DirectoryError> {
    if !path.is_absolute() || platform::server(path).is_some() {
        return Err(DirectoryError::UnsupportedLocation);
    }
    check_directory(path)?;
    if let Some(expected) = &target.expected_identity {
        match super::Verification::default().check(path, expected) {
            Ok(true) => {}
            Err(drift_core::v1::ActionError::AccessDenied) => {
                return Err(DirectoryError::AccessDenied);
            }
            _ => return Err(DirectoryError::NotFound),
        }
    }
    Ok(())
}

pub(crate) fn check_directory(path: &Path) -> Result<(), DirectoryError> {
    // Check components from the drive down before registering a recursive watch.
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part);
        if !current.is_absolute() {
            continue;
        }
        let info = fs::symlink_metadata(&current).map_err(filesystem::classify)?;
        if !info.is_dir() || unsafe_to_enter(info.file_attributes()) {
            return Err(DirectoryError::UnsupportedLocation);
        }
    }
    Ok(())
}

fn token(volume: u64, key: &[u8; 16], created: u64) -> Vec<u8> {
    let mut object = Vec::with_capacity(32);
    object.extend_from_slice(&volume.to_le_bytes());
    object.extend_from_slice(key);
    object.extend_from_slice(&created.to_le_bytes());
    object
}

// Different directory entries for one object can carry different cached sizes.
// Open only a conflicting link, without following it or reading file contents.
pub(crate) fn file_metadata(path: &Path, expected: &[u8]) -> Option<(u64, i64)> {
    let file = super::open(path, false).ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file() || unsafe_to_enter(info.file_attributes()) {
        return None;
    }
    let key = id(&file, format(path))?;
    if token(key.volume, &key.value, info.creation_time()) != expected {
        return None;
    }
    let modified = (info.last_write_time() / 10_000) as i64 - 11_644_473_600_000;
    Some((info.len(), modified))
}

fn flags(row: &Record) -> (bool, bool) {
    let link = row.attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && matches!(row.tag, IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK);
    (link, !link && unsafe_to_enter(row.attrs))
}

fn entry(parent: &super::FileKey, row: Record) -> IndexedEntry {
    let attributes = platform::entry_attributes(row.attrs);
    let (link, skip) = flags(&row);
    IndexedEntry {
        name: Some(platform::encode(&row.name)),
        object_id: if valid(&row.key) {
            token(parent.volume, &row.key, row.created)
        } else {
            vec![]
        },
        kind: if attributes.directory {
            ItemKind::Folder
        } else {
            ItemKind::File
        }
        .into(),
        logical_bytes: row.size.filter(|_| !link && !skip),
        modified_unix_ms: row.modified,
        hidden: attributes.hidden,
        system_managed: attributes.system_managed,
        may_be_placeholder: skip,
        link,
        ..Default::default()
    }
}

pub(crate) fn folder_identity(path: &Path) -> Option<EntryIdentity> {
    let parent = super::parent_id(path.parent()?)?;
    let file = super::open(path, false).ok()?;
    super::file_identity(
        &file,
        &parent,
        file.metadata().ok()?.creation_time(),
        path.file_name()?,
    )
}

pub(crate) enum SizeEntry {
    Folder {
        name: std::ffi::OsString,
        object: Vec<u8>,
        identity: EntryIdentity,
    },
    File(Option<u64>),
    Unavailable,
    Link,
}

fn size_entry(parent: &super::FileKey, row: Record) -> SizeEntry {
    match flags(&row) {
        (true, _) => SizeEntry::Link,
        (_, true) => SizeEntry::Unavailable,
        _ if platform::entry_attributes(row.attrs).directory => {
            let Some(identity) = super::evidence(parent, &row.key, row.created, &row.name) else {
                return SizeEntry::Unavailable;
            };
            SizeEntry::Folder {
                name: row.name,
                object: token(parent.volume, &row.key, row.created),
                identity,
            }
        }
        _ => SizeEntry::File(row.size),
    }
}

#[derive(Default)]
pub(crate) struct Reader {
    buffer: Vec<u8>,
    root: Option<Vec<u8>>,
    format: Option<Format>,
    #[cfg(test)]
    pub reads: usize,
}

impl Reader {
    // Rebuild the exact identity used by the directory listing from the
    // recorded volume, file IDs, creation time and lossless entry name.
    pub(crate) fn entry_identity(
        &self,
        parent: &[u8],
        child: &[u8],
        name: &std::ffi::OsStr,
    ) -> Option<EntryIdentity> {
        if parent.len() != 32 || child.len() != 32 || parent[..8] != child[..8] {
            return None;
        }
        let key = super::FileKey {
            format: self.format?,
            volume: u64::from_le_bytes(parent[..8].try_into().ok()?),
            value: parent[8..24].try_into().ok()?,
        };
        super::evidence(
            &key,
            child[8..24].try_into().ok()?,
            u64::from_le_bytes(child[24..].try_into().ok()?),
            name,
        )
    }

    pub fn root_object_id(&self) -> Option<&[u8]> {
        self.root.as_deref()
    }

    pub(crate) fn expect_root(&mut self, identity: &[u8]) {
        self.root = Some(identity.to_vec());
    }

    pub fn same_root(&self, path: &Path) -> bool {
        let Ok(file) = super::open(path, false) else {
            return false;
        };
        let Ok(info) = file.metadata() else {
            return false;
        };
        let Some(key) = id(&file, format(path)) else {
            return false;
        };
        info.is_dir()
            && !unsafe_to_enter(info.file_attributes())
            && self
                .root
                .as_ref()
                .is_some_and(|old| *old == token(key.volume, &key.value, info.creation_time()))
    }

    pub fn directory(
        &mut self,
        path: &Path,
        expected: Option<&[u8]>,
    ) -> io::Result<(i64, impl Iterator<Item = io::Result<IndexedEntry>> + '_)> {
        let (file, parent, first, modified) = self.open_directory(path, expected)?;
        Ok((
            modified,
            records(file, parent, &mut self.buffer, first, true, || false, entry),
        ))
    }

    pub fn sizes<'a>(
        &'a mut self,
        path: &Path,
        expected: Option<&[u8]>,
        cancelled: impl Fn() -> bool + 'a,
    ) -> io::Result<impl Iterator<Item = io::Result<SizeEntry>> + 'a> {
        let (file, parent, first, _) = self.open_directory(path, expected)?;
        Ok(records(
            file,
            parent,
            &mut self.buffer,
            first,
            false,
            cancelled,
            size_entry,
        ))
    }

    fn open_directory(
        &mut self,
        path: &Path,
        expected: Option<&[u8]>,
    ) -> io::Result<(fs::File, super::FileKey, Option<usize>, i64)> {
        #[cfg(test)]
        {
            self.reads += 1;
        }
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0 | FILE_LIST_DIRECTORY.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)?;
        let format = *self.format.get_or_insert_with(|| format(path));
        let (parent, attributes, created, written) = match format {
            // The 64-bit ID query already returns all three metadata fields.
            // Avoid a separate metadata request for every folder on a share.
            Format::Both => {
                let (key, info) = super::basic_info(&file)?;
                let ticks = |t: windows::Win32::Foundation::FILETIME| {
                    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
                };
                (
                    key,
                    info.dwFileAttributes,
                    ticks(info.ftCreationTime),
                    ticks(info.ftLastWriteTime),
                )
            }
            Format::Extended => {
                let meta = file.metadata()?;
                let key = id(&file, format).ok_or(io::ErrorKind::Unsupported)?;
                (
                    key,
                    meta.file_attributes(),
                    meta.creation_time(),
                    meta.last_write_time(),
                )
            }
        };
        if !platform::entry_attributes(attributes).directory || unsafe_to_enter(attributes) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let found = token(parent.volume, &parent.value, created);
        if let Some(expected) = expected.or(self.root.as_deref()) {
            if found != expected {
                return Err(io::ErrorKind::InvalidData.into());
            }
        } else {
            self.root = Some(found);
        }
        self.buffer.resize(64 * 1024, 0);
        let first = read(&file, parent.format, &mut self.buffer)?;
        let modified = (written / 10_000) as i64 - 11_644_473_600_000;
        Ok((file, parent, first, modified))
    }
}

#[test]
fn share_format_preserves_directory_identity_and_timestamps() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    fs::write(path.join("entry"), b"data").unwrap();
    let expected = read_root_token(path, Format::Both).unwrap();
    let modified = fs::metadata(path).unwrap().last_write_time();
    let mut reader = Reader {
        format: Some(Format::Both),
        ..Default::default()
    };
    let (stamp, rows) = reader.directory(path, Some(&expected)).unwrap();
    assert_eq!(stamp, (modified / 10_000) as i64 - 11_644_473_600_000);
    assert_eq!(rows.collect::<io::Result<Vec<_>>>().unwrap().len(), 1);
    assert!(matches!(
        reader.directory(path, Some(&[0; 32])),
        Err(error) if error.kind() == io::ErrorKind::InvalidData
    ));
}

// Keep only affected parents. No timer, metadata reads or index mutations on
// the callback thread. An overflow or a stopped watcher invalidates this scope.
type Parents = Option<HashSet<PathBuf>>;
pub(crate) struct Changes {
    _watch: RecommendedWatcher,
    parents: Arc<Mutex<Parents>>,
}

impl Changes {
    pub fn start(root: &Path, excluded: &HashSet<Vec<u8>>) -> Result<Self, DirectoryError> {
        Self::subscribe(root, excluded, true)
    }

    pub fn subscribe(
        root: &Path,
        excluded: &HashSet<Vec<u8>>,
        recursive: bool,
    ) -> Result<Self, DirectoryError> {
        let parents = Arc::new(Mutex::new(Some(HashSet::new())));
        let output = Arc::clone(&parents);
        let base = root.to_owned();
        let excluded = excluded.clone();
        let mut watch = notify::recommended_watcher(move |event: notify::Result<Event>| {
            let mut pending = output.lock().unwrap();
            let Some(paths) = pending.as_mut() else {
                return;
            };
            let Ok(event) = event else {
                *pending = None;
                return;
            };
            if event.need_rescan() || event.paths.is_empty() {
                *pending = None;
                return;
            }
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            for path in event.paths {
                if !excluded.is_empty() {
                    let key = platform::path_key(&path);
                    if excluded.iter().any(|prefix| key.starts_with(prefix)) {
                        continue;
                    }
                }
                let Some(parent) = path.parent().filter(|p| p.starts_with(&base)) else {
                    *pending = None;
                    return;
                };
                paths.insert(parent.to_owned());
                if paths.len() > 4096 {
                    *pending = None;
                    return;
                }
            }
        })
        .map_err(|_| DirectoryError::Io)?;
        watch
            .watch(
                root,
                if recursive {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                },
            )
            .map_err(|_| DirectoryError::Io)?;
        Ok(Self {
            _watch: watch,
            parents,
        })
    }

    pub fn pending(&self) -> Option<bool> {
        self.parents
            .lock()
            .unwrap()
            .as_ref()
            .map(|set| !set.is_empty())
    }

    pub fn take(&self) -> Parents {
        self.parents.lock().unwrap().as_mut().map(std::mem::take)
    }
}
