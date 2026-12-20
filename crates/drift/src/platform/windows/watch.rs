//! One non-recursive ReadDirectoryChangesW subscription per live directory.
//! Registration and metadata reads can block on a share, so neither runs on GPUI.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender, TrySendError};
use drift_core::v1::{
    DirectoryChange, DirectoryChangeBatch, WatchDirectory, directory_change::Change,
};
use notify::{
    Event, EventKind, RecursiveMode, Watcher,
    event::{ModifyKind, RenameMode},
};

use super::identity;
use crate::filesystem;

const MAX_EVENTS: usize = 512;
const BATCH_WINDOW: Duration = Duration::from_millis(90);
type Signal = Option<notify::Result<Event>>;

pub(crate) struct Subscription {
    pub id: u64,
    pub ready: Receiver<()>,
    events: Sender<Signal>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Wake the collector and let its worker release the OS watch.
        self.events.close();
    }
}

impl Subscription {
    pub fn stopped(&self) -> bool {
        self.events.is_closed()
    }

    pub fn start(request: WatchDirectory, output: Sender<DirectoryChangeBatch>) -> Option<Self> {
        let folder = filesystem::path(request.location.as_ref()?)?;
        if !folder.is_absolute() || super::server(&folder).is_some() {
            return None;
        }
        let id = request.subscription_id;
        let (armed, ready) = async_channel::bounded::<()>(1);
        let (events, input) = async_channel::bounded(MAX_EVENTS);
        let push = events.clone();
        thread::Builder::new()
            .name("drift-directory-watch".into())
            .spawn(move || {
                let Ok(mut watcher) = notify::recommended_watcher(move |event| {
                    if let Err(TrySendError::Full(_)) = push.try_send(Some(event)) {
                        // Overflow must survive even if every pending detail is superseded.
                        let _ = push.force_send(None);
                    }
                }) else {
                    return;
                };
                if watcher.watch(&folder, RecursiveMode::NonRecursive).is_err() {
                    return;
                }
                drop(armed);
                while let Ok(first) = input.recv_blocking() {
                    thread::sleep(BATCH_WINDOW);
                    if input.is_closed() {
                        break;
                    }
                    let burst = std::iter::once(first)
                        .chain((0..input.len()).filter_map(|_| input.try_recv().ok()));
                    let mut batch = DirectoryChangeBatch {
                        subscription_id: id,
                        ..Default::default()
                    };
                    let mut stopped = false;
                    match changes(&folder, burst, &mut stopped) {
                        Some(items) => batch.changes = items,
                        None => batch.rescan = true,
                    }
                    if stopped {
                        input.close();
                    }
                    if output.send_blocking(batch).is_err() || stopped {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { id, ready, events })
    }
}

#[derive(Clone, Copy)]
enum Update {
    Remove,
    Insert,
    Modify,
}

fn changes(
    folder: &Path,
    events: impl Iterator<Item = Signal>,
    stopped: &mut bool,
) -> Option<Vec<DirectoryChange>> {
    let mut names = HashMap::<PathBuf, Update>::new();
    let mut rescan = false;
    for signal in events {
        let event = match signal {
            Some(Ok(e)) => e,
            Some(Err(_)) => {
                *stopped = true;
                return None;
            }
            None => {
                rescan = true;
                continue;
            }
        };
        if event.need_rescan() || event.paths.is_empty() {
            rescan = true;
            continue;
        }
        let update = match event.kind {
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                Update::Remove
            }
            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                Update::Insert
            }
            EventKind::Modify(ModifyKind::Name(_)) => {
                rescan = true;
                continue;
            }
            EventKind::Modify(_) => Update::Modify,
            EventKind::Access(_) => continue,
            _ => {
                rescan = true;
                continue;
            }
        };
        for path in event.paths {
            if path == folder {
                *stopped = true;
                return None;
            }
            if path.parent() != Some(folder) || path.file_name().is_none() {
                rescan = true;
                continue;
            }
            // A write following creation cannot turn a replacement into an edit.
            if !matches!(update, Update::Modify) || !names.contains_key(&path) {
                names.insert(path, update);
            }
        }
    }
    if rescan {
        return None;
    }
    let parent = names
        .values()
        .any(|kind| !matches!(kind, Update::Remove))
        .then(|| identity::parent_id(folder))
        .flatten();
    names
        .into_iter()
        .map(|(path, update)| {
            let name = path.file_name()?;
            let removed = || Change::Removed(super::encode(name));
            let change = match update {
                Update::Remove => removed(),
                Update::Insert | Update::Modify => {
                    match identity::changed(&path, parent.as_ref()) {
                        Ok(row) => {
                            if matches!(update, Update::Insert) {
                                Change::Inserted(row)
                            } else {
                                Change::Modified(row)
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => removed(),
                        Err(_) => return None,
                    }
                }
            };
            Some(DirectoryChange {
                change: Some(change),
            })
        })
        .collect()
}
