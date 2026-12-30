//! A one-level, read-only projection for the selected analysis directory.
//! An offline tree never depends on this request or adopts its totals.
use super::{LocalIndex, Reader, filesystem, index};
use crate::index::{Id, name};
use async_channel::{Receiver, Sender};
use drift_core::v1::{DirectoryError, FolderTotals, IndexRevision, IndexedEntry, ItemKind};
use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(crate) struct Request {
    pub path: PathBuf,
    pub object: Vec<u8>,
    pub revision: Option<IndexRevision>,
    pub totals: FolderTotals,
}

#[derive(Debug)]
pub(crate) struct File {
    pub name: OsString,
    pub bytes: Option<u64>,
    pub hidden: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Changed,
    Read(DirectoryError),
}

pub(crate) type Reply = Result<Vec<File>, Failure>;
pub(crate) type Read = dyn Fn(Request) -> Receiver<Reply>;

impl LocalIndex {
    pub(super) fn folder_object(&self, id: Id) -> Option<&[u8]> {
        if id == 0 {
            self.reader.root_object_id()
        } else {
            Some(&self.engine.entry(id)?.object_id)
        }
    }

    // This is a historical read. Polling would advance the very generation
    // the tab asked for. Never keep an index lock across filesystem I/O.
    pub(super) fn direct_files(
        &self,
        request: &Request,
        cancelled: impl Fn() -> bool,
    ) -> Option<Reply> {
        if request.revision.as_ref()? != self.engine.revision() {
            return None;
        }
        let id = self.folder_id(request.path.strip_prefix(&self.root).ok()?)?;
        if self.folder_object(id)? != request.object {
            return None;
        }
        let mut files = Vec::new();
        for row in self.engine.members(id) {
            if cancelled() {
                return Some(Err(Failure::Changed));
            }
            include(&mut files, row);
        }
        Some(request.verify(files))
    }
}

fn include(files: &mut Vec<File>, row: &IndexedEntry) {
    if row.kind() == ItemKind::File && !row.link && !row.may_be_placeholder {
        files.push(File {
            name: name(row).into_owned(),
            bytes: row.logical_bytes,
            hidden: row.hidden,
        });
    }
}

impl Request {
    fn verify(&self, files: Vec<File>) -> Reply {
        let bytes = files
            .iter()
            .filter_map(|f| f.bytes)
            .try_fold(0u64, u64::checked_add);
        if files.len() as u64 != self.totals.files || bytes != Some(self.totals.logical_bytes) {
            return Err(Failure::Changed);
        }
        Ok(files)
    }

    fn read(&self, tx: &Sender<Reply>) -> Reply {
        index::check_directory(&self.path).map_err(Failure::Read)?;
        let mut reader = Reader::default();
        reader.expect_root(&self.object);
        let (_, rows) = reader.directory(&self.path, None).map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidData {
                Failure::Changed
            } else {
                Failure::Read(filesystem::classify(error))
            }
        })?;
        let mut files = Vec::new();
        for row in rows {
            if tx.is_closed() {
                return Err(Failure::Changed);
            }
            include(
                &mut files,
                &row.map_err(|e| Failure::Read(filesystem::classify(e)))?,
            );
        }
        if !reader.same_root(&self.path) {
            return Err(Failure::Changed);
        }
        self.verify(files)
    }
}

pub(crate) fn start(request: Request, source: Option<Arc<Mutex<LocalIndex>>>) -> Receiver<Reply> {
    let (tx, rx) = async_channel::bounded(1);
    filesystem::directory_worker(
        "drift-usage-files".into(),
        request.path.clone(),
        tx,
        None,
        move |_, tx, _slot| {
            let cached = source.and_then(|source| {
                source
                    .try_lock()
                    .ok()?
                    .direct_files(&request, || tx.is_closed())
            });
            if !tx.is_closed() {
                let _ = tx.try_send(cached.unwrap_or_else(|| request.read(&tx)));
            }
        },
    );
    rx
}
