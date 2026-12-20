//! Read names, attributes and IDs together. No per-entry opens on a scan.
//! If the provider has no ID-bearing directory query, keep the ordinary scan.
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
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO,
        FILE_ID_EXTD_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FileIdBothDirectoryInfo, FileIdExtdDirectoryInfo, FileIdInfo, GetFileInformationByHandle,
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
        Format::Both => {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: the handle remains live and the output is a full BY_HANDLE_FILE_INFORMATION.
            unsafe {
                GetFileInformationByHandle(handle, &mut info).ok()?;
            }
            let index = u128::from(info.nFileIndexHigh) << 32 | u128::from(info.nFileIndexLow);
            (u64::from(info.dwVolumeSerialNumber), index.to_le_bytes())
        }
    };
    valid(&value).then_some(FileKey {
        format,
        volume,
        value,
    })
}

fn valid(key: &[u8; 16]) -> bool {
    *key != [0; 16] && key[..8] != [0xff; 8]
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

pub(crate) fn entries(
    path: &Path,
) -> Option<impl Iterator<Item = io::Result<DirectoryEntry>> + use<>> {
    // Some network providers support the 64-bit query only. Restart on a
    // fresh handle if the initial query is rejected, never mid-enumeration.
    let mut data = vec![0u8; 64 * 1024];
    let (file, parent, mut offset) =
        [Format::Extended, Format::Both]
            .into_iter()
            .find_map(|format| {
                let file = open(path, true).ok()?;
                let parent = id(&file, format)?;
                let first = read(&file, format, &mut data).ok()?;
                Some((file, parent, first))
            })?;
    Some(std::iter::from_fn(move || {
        loop {
            let start = offset.take()?;
            if start == data.len() {
                match read(&file, parent.format, &mut data) {
                    Ok(next) => {
                        offset = next;
                        continue;
                    }
                    Err(error) => return Some(Err(error)),
                }
            }
            let Some((mut record, name, next)) = parse(&data, start, &parent) else {
                return Some(Err(io::ErrorKind::InvalidData.into()));
            };
            offset = Some(next);
            if name == "." || name == ".." {
                continue;
            }

            record.name = Some(super::encode(&name));
            return Some(Ok(record));
        }
    }))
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
fn parse(data: &[u8], start: usize, parent: &FileKey) -> Option<(DirectoryEntry, OsString, usize)> {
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
    let units: Vec<_> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let name = OsString::from_wide(&units);
    let attrs = read32(offset_of!(Extended, FileAttributes))?;
    let directory = attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let modified = read64(offset_of!(Extended, LastWriteTime))? / 10_000 - 11_644_473_600_000;
    let created = read64(offset_of!(Extended, CreationTime))? as u64;
    let row = DirectoryEntry {
        identity: evidence(parent, &key, created, &name),
        directory,
        hidden: attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0,
        may_be_placeholder: super::cloud::needs_check(attrs),
        modified_unix_ms: (modified >= 0).then_some(modified),
        size_bytes: if directory {
            None
        } else {
            read64(offset_of!(Extended, EndOfFile))?.try_into().ok()
        },
        ..Default::default()
    };
    Some((row, name, start + end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn directory_and_event_keys_agree_and_distinguish_links_and_replacements() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let file = dir.join("[공지] 한글.txt");
        fs::write(&file, "first").unwrap();
        fs::hard_link(&file, dir.join("link")).unwrap();
        let list = || {
            entries(dir)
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
