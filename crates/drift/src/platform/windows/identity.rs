//! Read names, attributes and IDs together. No per-entry opens on a scan.
//! If the provider has no ID-bearing directory query, keep the ordinary scan.
pub(crate) mod index;

use drift_core::v1::{ActionError, DirectoryEntry, EntryIdentity};
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, HANDLE},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_ID_EXTD_DIR_INFO, FILE_ID_INFO,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FileIdBothDirectoryInfo,
        FileIdExtdDirectoryInfo, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    },
};

fn open(path: &Path, directory: bool) -> io::Result<File> {
    let mut access = FILE_READ_ATTRIBUTES.0;
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS.0;
    if directory {
        access |= FILE_LIST_DIRECTORY.0;
    } else {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT.0;
    }
    OpenOptions::new()
        .access_mode(access)
        .custom_flags(flags)
        .open(path)
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Extended,
    Both,
}

pub(super) struct FileKey {
    format: Format,
    volume: u64,
    value: [u8; 16],
}

fn id(file: &File, format: Format) -> Option<FileKey> {
    let handle = HANDLE(file.as_raw_handle());
    let (volume, value) = match format {
        Format::Extended => {
            let mut info = FILE_ID_INFO::default();
            // SAFETY: the borrowed handle remains live and the output matches FileIdInfo.
            unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    FileIdInfo,
                    (&raw mut info).cast(),
                    size_of::<FILE_ID_INFO>() as u32,
                )
                .ok()?;
            }
            (info.VolumeSerialNumber, info.FileId.Identifier)
        }
        Format::Both => return basic_info(file).ok().map(|(key, _)| key),
    };
    valid(&value).then_some(FileKey {
        format,
        volume,
        value,
    })
}

fn basic_info(file: &File) -> io::Result<(FileKey, BY_HANDLE_FILE_INFORMATION)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle remains live and the output is a full BY_HANDLE_FILE_INFORMATION.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
    let index = u128::from(info.nFileIndexHigh) << 32 | u128::from(info.nFileIndexLow);
    let value = index.to_le_bytes();
    if !valid(&value) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let key = FileKey {
        format: Format::Both,
        volume: u64::from(info.dwVolumeSerialNumber),
        value,
    };
    Ok((key, info))
}

fn valid(key: &[u8; 16]) -> bool {
    *key != [0; 16] && key[..8] != [0xff; 8]
}

// The same file can be recycled again, and a recycled name can be reused.
// Match both the file and this particular name in the bin.
pub(super) fn trash_id(path: &Path) -> Option<Vec<u8>> {
    let file = open(path, false).ok()?;
    let key = id(&file, Format::Extended).or_else(|| id(&file, Format::Both))?;
    let mut token = key.volume.to_le_bytes().to_vec();
    token.extend_from_slice(&key.value);
    token.extend_from_slice(path.as_os_str().as_encoded_bytes());
    Some(token)
}

// Filter shell results without opening every unrelated item. This suffix
// is only for comparison. A restore must verify the entire token again.
pub(super) fn trash_location(token: &[u8]) -> Option<&[u8]> {
    token
        .get(size_of::<u64>() + size_of::<[u8; 16]>()..)
        .filter(|name| !name.is_empty())
}

fn evidence(
    parent: &FileKey,
    item: &[u8; 16],
    created: u64,
    name: &OsStr,
) -> Option<EntryIdentity> {
    if !valid(item) {
        return None;
    }
    // A file ID alone aliases hard links. Include the lossless entry name.
    // A rename therefore intentionally drops the selection.
    let mut entry_key = item.to_vec();
    entry_key.extend_from_slice(&created.to_le_bytes());
    entry_key.extend_from_slice(name.as_encoded_bytes());
    let mut folder_key = parent.volume.to_le_bytes().to_vec();
    folder_key.push(parent.format as u8);
    folder_key.extend_from_slice(&parent.value);
    Some(EntryIdentity {
        folder_key,
        entry_key,
    })
}

pub(super) fn parent_id(path: &Path) -> Option<FileKey> {
    let file = open(path, true).ok()?;
    id(&file, Format::Extended).or_else(|| id(&file, Format::Both))
}

// Scoped to one mutation. A mixed-folder delete reads each parent once.
// Honor the enumeration format even if a server also supports wider file IDs.
#[derive(Default)]
pub(super) struct Verification(std::collections::HashMap<PathBuf, FileKey>);

impl Verification {
    pub(super) fn check(
        &mut self,
        path: &Path,
        expected: &EntryIdentity,
    ) -> Result<bool, ActionError> {
        let folder = path.parent().ok_or(ActionError::InvalidInput)?;
        let format = match expected.folder_key.get(8).copied() {
            Some(n) if n == Format::Extended as u8 => Format::Extended,
            Some(n) if n == Format::Both as u8 => Format::Both,
            _ => return Err(ActionError::InvalidData),
        };
        let parent = match self.0.get(folder) {
            Some(parent) if parent.format == format => parent,
            _ => {
                let file = open(folder, true).map_err(file_error)?;
                let parent = id(&file, format).ok_or(ActionError::Unavailable)?;
                self.0.insert(folder.to_owned(), parent);
                &self.0[folder]
            }
        };
        use std::os::windows::fs::MetadataExt;
        let file = open(path, false).map_err(file_error)?;
        let metadata = file.metadata().map_err(file_error)?;
        let name = path.file_name().ok_or(ActionError::InvalidInput)?;
        let found = file_identity(&file, parent, metadata.creation_time(), name)
            .ok_or(ActionError::Unavailable)?;
        if &found != expected {
            return Err(ActionError::Conflict);
        }
        Ok(metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0)
    }
}

pub(super) fn file_error(error: io::Error) -> ActionError {
    match error.kind() {
        io::ErrorKind::NotFound => ActionError::NotFound,
        io::ErrorKind::PermissionDenied => ActionError::AccessDenied,
        _ => ActionError::Io,
    }
}

fn file_identity(
    file: &File,
    parent: &FileKey,
    created: u64,
    name: &OsStr,
) -> Option<EntryIdentity> {
    let item = id(file, parent.format)?;
    if parent.volume != item.volume {
        return None;
    }
    evidence(parent, &item.value, created, name)
}

pub(super) fn changed(path: &Path, parent: Option<&FileKey>) -> io::Result<DirectoryEntry> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let file = open(path, false).ok();
    let metadata = match &file {
        Some(file) => file.metadata()?,
        None => std::fs::symlink_metadata(path)?,
    };
    use std::os::windows::fs::MetadataExt;
    let created = metadata.creation_time();
    let mut row = crate::filesystem::record_name(name, Some(metadata));
    if let (Some(parent), Some(file)) = (parent, file) {
        row.identity = file_identity(&file, parent, created, name);
    }
    Ok(row)
}

pub(crate) fn entries<F: Fn() -> bool>(
    path: &Path,
    cancelled: F,
) -> Option<impl Iterator<Item = io::Result<DirectoryEntry>> + use<F>> {
    // Some network providers support the 64-bit query only. Restart on a
    // fresh handle if the initial query is rejected, never mid-enumeration.
    let mut data = vec![0u8; 64 * 1024];
    let (file, parent, offset) =
        [Format::Extended, Format::Both]
            .into_iter()
            .find_map(|format| {
                // Any one of these calls can stall on a share. Don't start
                // a second call or reopen the path after the tab has left.
                if cancelled() {
                    return None;
                }
                let file = open(path, true).ok()?;
                if cancelled() {
                    return None;
                }
                let parent = id(&file, format)?;
                if cancelled() {
                    return None;
                }
                let first = read(&file, format, &mut data).ok()?;
                Some((file, parent, first))
            })?;
    Some(records(
        file,
        parent,
        data,
        offset,
        true,
        cancelled,
        |parent, row| DirectoryEntry {
            name: Some(super::encode(&row.name)),
            identity: evidence(parent, &row.key, row.created, &row.name),
            modified_unix_ms: row.modified,
            size_bytes: row.size,
            ..super::entry_attributes(row.attrs)
        },
    ))
}

// Decode once and build just the consumer's representation. Listing identity
// includes the name, while the index needs the underlying object.
struct Record {
    name: OsString,
    key: [u8; 16],
    created: u64,
    attrs: u32,
    tag: u32,
    modified: Option<i64>,
    size: Option<u64>,
}

fn records<T>(
    file: File,
    parent: FileKey,
    mut data: impl AsMut<[u8]>,
    mut offset: Option<usize>,
    file_names: bool,
    cancelled: impl Fn() -> bool,
    convert: impl Fn(&FileKey, Record) -> T,
) -> impl Iterator<Item = io::Result<T>> {
    std::iter::from_fn(move || {
        let data = data.as_mut();
        loop {
            let start = offset.take()?;
            if start == data.len() {
                if cancelled() {
                    return None;
                }
                match read(&file, parent.format, data) {
                    Ok(next) => {
                        offset = next;
                        continue;
                    }
                    Err(error) => return Some(Err(error)),
                }
            }
            let Some((record, next)) = parse(data, start, &parent, file_names) else {
                return Some(Err(io::ErrorKind::InvalidData.into()));
            };
            offset = Some(next);
            if record.name == "." || record.name == ".." {
                continue;
            }

            return Some(Ok(convert(&parent, record)));
        }
    })
}

fn read(file: &File, format: Format, data: &mut [u8]) -> io::Result<Option<usize>> {
    // SAFETY: the handle and writable buffer live through this synchronous call.
    let result = unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            match format {
                Format::Extended => FileIdExtdDirectoryInfo,
                Format::Both => FileIdBothDirectoryInfo,
            },
            data.as_mut_ptr().cast(),
            data.len() as u32,
        )
    };
    match result {
        Ok(()) => Ok(Some(0)),
        Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => Ok(None),
        Err(error) => Err(io::Error::from_raw_os_error(error.code().0 & 0xffff)),
    }
}

// Both variable-size records have the same prefix through FileNameLength.
// Decode bounded slices so a short or misaligned response cannot escape the page.
fn parse(data: &[u8], start: usize, parent: &FileKey, file_names: bool) -> Option<(Record, usize)> {
    type Extended = FILE_ID_EXTD_DIR_INFO;
    type Both = FILE_ID_BOTH_DIR_INFO;
    const {
        assert!(offset_of!(Both, FileNameLength) == offset_of!(Extended, FileNameLength));
    }
    let bytes = data.get(start..)?;
    let read32 = |pos: usize| {
        Some(u32::from_le_bytes(
            bytes.get(pos..pos + 4)?.try_into().ok()?,
        ))
    };
    let read64 = |pos: usize| {
        Some(i64::from_le_bytes(
            bytes.get(pos..pos + 8)?.try_into().ok()?,
        ))
    };
    let next = read32(offset_of!(Extended, NextEntryOffset))? as usize;
    let end = if next == 0 { bytes.len() } else { next };
    if next != 0 && next >= bytes.len() {
        return None;
    }
    let len = read32(offset_of!(Extended, FileNameLength))? as usize;
    if len == 0 || !len.is_multiple_of(2) {
        return None;
    }
    let (id_pos, width, name_pos) = match parent.format {
        Format::Extended => (
            offset_of!(Extended, FileId),
            16,
            offset_of!(Extended, FileName),
        ),
        Format::Both => (offset_of!(Both, FileId), 8, offset_of!(Both, FileName)),
    };
    let mut key = [0; 16];
    key[..width].copy_from_slice(bytes.get(id_pos..id_pos + width)?);
    let raw = bytes.get(name_pos..end)?.get(..len)?;
    let attrs = read32(offset_of!(Extended, FileAttributes))?;
    let name = if file_names || attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        let units: Vec<_> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        OsString::from_wide(&units)
    } else {
        OsString::new()
    };
    let modified = read64(offset_of!(Extended, LastWriteTime))? / 10_000 - 11_644_473_600_000;
    let created = read64(offset_of!(Extended, CreationTime))? as u64;
    let row = Record {
        name,
        key,
        created,
        attrs,
        tag: match parent.format {
            Format::Extended
                if attrs
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0 =>
            {
                read32(offset_of!(Extended, ReparsePointTag))?
            }
            _ => 0,
        },
        modified: (modified >= 0).then_some(modified),
        size: if attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            None
        } else {
            read64(offset_of!(Extended, EndOfFile))?.try_into().ok()
        },
    };
    Some((row, start + end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn directory_and_event_visibility_use_attributes_not_file_names() {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN as HIDDEN, FILE_ATTRIBUTE_SYSTEM as SYSTEM,
        };

        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("desktop.ini", 0, true),
            ("hidden.txt", HIDDEN, true),
            ("system.txt", SYSTEM, true),
            ("metadata.dat", HIDDEN | SYSTEM, false),
        ];
        for (name, attributes, _) in cases {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .attributes(attributes)
                .open(dir.path().join(name))
                .unwrap();
        }
        let entries = entries(dir.path(), || false)
            .expect("ID enumeration")
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        for (name, _, visible) in cases {
            let event = changed(&dir.path().join(name), None).unwrap();
            let scan = entries
                .iter()
                .find(|entry| entry.name == event.name)
                .unwrap();
            assert_eq!(scan.visible_in_folder(), visible, "{name}");
            assert_eq!(event.visible_in_folder(), visible, "{name}");
            assert_eq!(
                (scan.hidden, scan.system_managed),
                (event.hidden, event.system_managed)
            );
        }
    }

    #[test]
    fn directory_and_event_keys_agree_and_distinguish_links_and_replacements() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let file = dir.join("[공지] 한글.txt");
        fs::write(&file, "first").unwrap();
        fs::hard_link(&file, dir.join("link")).unwrap();
        let list = || {
            entries(dir, || false)
                .expect("ID enumeration")
                .collect::<io::Result<Vec<_>>>()
                .unwrap()
        };
        let first = list();
        assert_eq!(first.len(), 2);
        let old = changed(&file, parent_id(dir).as_ref())
            .unwrap()
            .identity
            .unwrap();
        assert_eq!(
            first
                .iter()
                .filter(|row| row.identity.as_ref() == Some(&old))
                .count(),
            1
        );
        fs::write(&file, "edited").unwrap();
        assert_eq!(
            changed(&file, parent_id(dir).as_ref())
                .unwrap()
                .identity
                .as_ref(),
            Some(&old)
        );
        fs::remove_file(&file).unwrap();
        fs::write(&file, "new file").unwrap();
        assert!(
            list()
                .iter()
                .all(|row| row.identity.as_ref().is_some_and(|id| id != &old))
        );
    }
}
