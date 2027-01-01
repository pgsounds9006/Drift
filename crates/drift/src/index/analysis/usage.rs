//! Passive usage reads never start a collector or fall back to walking files.
use super::{LocalIndex, absolute, files, filesystem, index};
use crate::index::{Id, name, native_component};
use async_channel::Receiver;
use drift_core::v1::{AnalysisResult, EntryIdentity, IndexRevision, ItemTarget};
use std::{
    path::PathBuf,
    sync::{Mutex, Weak},
};

#[derive(Clone)]
pub(crate) struct Source {
    pub(in crate::index) index: Weak<Mutex<LocalIndex>>,
    pub(in crate::index) root: PathBuf,
    pub(in crate::index) revision: IndexRevision,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        self.same_index(other) && self.revision == other.revision
    }
}

#[derive(Default)]
pub(crate) struct Totals {
    pub observed_ms: i64,
    pub entries: Vec<(EntryIdentity, u64)>,
}

pub(crate) struct Restored {
    pub result: AnalysisResult,
    pub files: Vec<files::File>,
}

impl Source {
    pub fn same_index(&self, other: &Self) -> bool {
        self.index.ptr_eq(&other.index)
    }

    // Check LIST_DIRECTORY and the original objects before taking the lock.
    // The registration can be withdrawn while a network open is blocked.
    fn read<T: Send + 'static>(
        self,
        paths: Vec<PathBuf>,
        unavailable: Option<T>,
        project: impl FnOnce(&LocalIndex, &[Id], &dyn Fn() -> bool) -> Option<T> + Send + 'static,
    ) -> Receiver<T> {
        let (tx, rx) = async_channel::bounded(1);
        filesystem::directory_worker(
            "drift-index-usage".into(),
            self.root,
            tx,
            None,
            move |root, tx, _slot| {
                let read = || {
                    let Ok(root_token) = index::root_token(&root) else {
                        return unavailable;
                    };
                    let mut objects = Vec::with_capacity(paths.len());
                    for path in &paths {
                        if tx.is_closed() || !path.starts_with(&root) {
                            return None;
                        }
                        objects.push(if *path == root {
                            root_token.clone()
                        } else {
                            let Ok(token) = index::root_token(path) else {
                                return unavailable;
                            };
                            token
                        });
                    }
                    let live = self.index.upgrade()?;
                    let index = live.lock().ok()?;
                    if tx.is_closed()
                        || index.engine.revision() != &self.revision
                        || !index.current_for_usage()
                    {
                        return None;
                    }
                    // Losing access or the object invalidates a displayed value.
                    // A superseded read above leaves the next generation in charge.
                    if index.folder_object(0) != Some(&root_token) {
                        return unavailable;
                    }
                    let mut ids = Vec::with_capacity(paths.len());
                    for (path, object) in paths.iter().zip(objects) {
                        let Some(id) = index.folder_id(path.strip_prefix(&index.root).ok()?) else {
                            return unavailable;
                        };
                        if index.folder_object(id) != Some(&object) {
                            return unavailable;
                        }
                        ids.push(id);
                    }
                    let value = project(&index, &ids, &|| tx.is_closed())?;
                    index.current_for_usage().then_some(value)
                };
                if let Some(value) = read() {
                    let _ = tx.try_send(value);
                }
            },
        );
        rx
    }

    pub fn totals(self, path: PathBuf) -> Receiver<Totals> {
        self.read(
            vec![path],
            Some(Totals::default()),
            |index, ids, cancelled| {
                let parent = ids[0];
                let object = index.folder_object(parent)?;
                let mut entries = Vec::new();
                // A missing sibling does not invalidate a complete child's total.
                for id in index.engine.child_folders(parent) {
                    if cancelled() {
                        return None;
                    }
                    let row = index.engine.entry(id)?;
                    if let Some(size) = index.engine.size(id)
                        && let Some(total) = size.confirmed_totals()
                        && let Some(identity) =
                            index
                                .reader
                                .entry_identity(object, &row.object_id, &name(row))
                    {
                        entries.push((identity, total.logical_bytes));
                    }
                }
                Some(Totals {
                    observed_ms: index.snapshot().observed_unix_ms,
                    entries,
                })
            },
        )
    }

    pub fn restore(self, tab: u64, targets: Vec<ItemTarget>) -> Option<Receiver<Restored>> {
        let paths = targets
            .iter()
            .map(|t| absolute(t.path.as_ref()?))
            .collect::<Option<Vec<_>>>()?;
        if paths.is_empty() || paths.iter().any(|path| !path.starts_with(&self.root)) {
            return None;
        }
        Some(self.read(paths, None, move |index, ids, cancelled| {
            let snapshot = index.snapshot();
            let mut roots = Vec::with_capacity(ids.len());
            for (&id, target) in ids.iter().zip(&targets) {
                index.engine.size(id)?.confirmed_totals()?;
                roots.push(index.analysis_root(id, target, &snapshot, cancelled)?);
            }
            // The locked read already resolved the directory and generation.
            let totals = roots[0].nodes[0].size.as_ref()?.direct?;
            let files = if roots.len() == 1 && totals.files > 0 {
                let entries = index.direct_files(ids[0], cancelled)?;
                totals.check_files(&entries, native_component).ok()?;
                entries
            } else {
                Vec::new()
            };
            Some(Restored {
                result: AnalysisResult {
                    // The restored tab's own ID precedes every later scan ID.
                    request_id: tab,
                    started_unix_ms: snapshot.observed_unix_ms,
                    finished_unix_ms: snapshot.observed_unix_ms,
                    roots,
                },
                files,
            })
        }))
    }
}
