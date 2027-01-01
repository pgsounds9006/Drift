//! A one-level, read-only projection for the selected analysis directory.
//! An offline tree never depends on this request or adopts its totals.
use super::{LocalIndex, Reader, filesystem, index};
use crate::index::{Id, absolute, component, native_component};
use async_channel::{Receiver, Sender};
pub(crate) use drift_core::v1::{
    AnalysisFile as File, AnalysisFilesResult as Reply, AnalysisFolderRef as Scope,
    ReadAnalysisFiles as Request, analysis_files_result::failure::Reason as Failure,
};
use drift_core::v1::{DirectoryError, IndexedEntry, ItemKind};
use std::{
    borrow::Cow,
    ffi::OsStr,
    path::Path,
    sync::{Arc, Mutex},
};

pub(crate) fn name(file: &File) -> Cow<'_, OsStr> {
    component(file.name.as_ref().expect("validated file name"))
}

pub(crate) type Read = dyn Fn(Request) -> Receiver<Reply>;

pub(crate) fn checked(request: &Request, reply: Reply) -> Result<Vec<File>, Failure> {
    reply.into_files_with(request, native_component)
}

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
    fn directory_for(&self, request: &Request) -> Option<Id> {
        if request.revision.as_ref()? != self.engine.revision() {
            return None;
        }
        let path = absolute(request.path.as_ref()?)?;
        let id = self.folder_id(path.strip_prefix(&self.root).ok()?)?;
        (self.folder_object(id)? == request.directory_object_id).then_some(id)
    }

    pub(super) fn direct_files(&self, id: Id, cancelled: impl Fn() -> bool) -> Option<Vec<File>> {
        let mut files = Vec::new();
        for row in self.engine.members(id) {
            if cancelled() {
                return None;
            }
            include(&mut files, row);
        }
        Some(files)
    }
}

fn include(files: &mut Vec<File>, row: &IndexedEntry) {
    if row.kind() == ItemKind::File && !row.link && !row.may_be_placeholder {
        files.push(File {
            name: row.name.clone(),
            logical_bytes: row.logical_bytes,
            hidden: row.hidden,
        });
    }
}

fn read(path: &Path, request: &Request, tx: &Sender<Reply>) -> Result<Vec<File>, Failure> {
    let failed = |reason: DirectoryError| Failure::Read(reason.into());
    index::check_directory(path).map_err(failed)?;
    let mut reader = Reader::default();
    reader.expect_root(&request.directory_object_id);
    let (_, rows) = reader.directory(path, None).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            Failure::Changed(Default::default())
        } else {
            failed(filesystem::classify(error))
        }
    })?;
    let mut files = Vec::new();
    for row in rows {
        if tx.is_closed() {
            return Err(Failure::Changed(Default::default()));
        }
        include(
            &mut files,
            &row.map_err(|e| failed(filesystem::classify(e)))?,
        );
    }
    if !reader.same_root(path) {
        return Err(Failure::Changed(Default::default()));
    }
    Ok(files)
}

pub(crate) fn start(request: Request, source: Option<Arc<Mutex<LocalIndex>>>) -> Receiver<Reply> {
    let (tx, rx) = async_channel::bounded(1);
    let Some(path) = request
        .path
        .as_ref()
        .and_then(absolute)
        .filter(|_| request.valid())
    else {
        let _ = tx.try_send(request.failed(Failure::InvalidRequest(Default::default())));
        return rx;
    };
    filesystem::directory_worker(
        "drift-usage-files".into(),
        path,
        tx,
        None,
        move |path, tx, _slot| {
            let cached = source.and_then(|source| {
                let index = source.try_lock().ok()?;
                index.direct_files(index.directory_for(&request)?, || tx.is_closed())
            });
            if tx.is_closed() {
                return;
            }
            let reply = match cached.map(Ok).unwrap_or_else(|| read(&path, &request, &tx)) {
                Ok(files) => request.listed(files),
                Err(reason) => request.failed(reason),
            };
            let _ = tx.try_send(reply);
        },
    );
    rx
}
