//! Fixed tree locations. A delayed provider must never delay opening a window.
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

use async_channel::Sender;
use gpui_kit::{Context, Window};

use crate::{
    explorer::Explorer,
    icons::Probe,
    localization::{Locale, Message, text},
    platform,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncRoot {
    pub path: PathBuf,
    pub name: String,
    pub icon: Option<Arc<OsStr>>,
}

#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct Drives {
    pub visible: Vec<PathBuf>,
    // Additional keys unavailable for pinning, never rows or saved data.
    pub reserved: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DriveSpace {
    pub used: u64,
    pub total: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct DriveInfo {
    pub label: Option<String>,
    pub kind: Message,
    pub space: Option<DriveSpace>,
}

#[derive(Clone)]
pub struct Places {
    volumes: HashMap<u8, DriveInfo>,
    drives: Drives,
    roots: Vec<SyncRoot>,
    refresh: Option<Refresh>,
}

#[derive(Clone)]
struct Refresh {
    // A second request for an in-flight letter marks its result obsolete.
    pending: HashMap<u8, bool>,
    drives: Sender<()>,
    roots: Sender<()>,
}

impl Places {
    #[cfg(test)]
    pub fn new(visible: Vec<PathBuf>) -> Self {
        Self {
            volumes: HashMap::new(),
            drives: Drives {
                visible,
                ..Default::default()
            },
            roots: Vec::new(),
            refresh: None,
        }
    }

    pub fn system(window: &Window, cx: &mut Context<Explorer>) -> Self {
        // Policy changes and F5 use the same path, independent of the slower
        // provider query. Never replace a test host's fixed places with live ones.
        let (drives, changes) = async_channel::bounded(1);
        platform::watch_drives(window, drives.clone());
        cx.spawn(async move |view, cx| {
            while changes.recv().await.is_ok() {
                if view
                    .update(cx, |view, cx| view.replace_drives(platform::drives(), cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // One serial worker and at most one queued refresh. A failed query
        // leaves the previous roots intact, including on the first frame.
        let (roots, requests) = async_channel::bounded(1);
        let (send, results) = async_channel::bounded(1);
        if thread::Builder::new()
            .name("sync-roots".into())
            .spawn(move || {
                while requests.recv_blocking().is_ok() {
                    if let Ok(roots) = platform::sync_roots()
                        && send.send_blocking(roots).is_err()
                    {
                        break;
                    }
                }
            })
            .is_ok()
        {
            let _ = roots.try_send(());
            cx.spawn(async move |view, cx| {
                while let Ok(roots) = results.recv().await {
                    if view
                        .update(cx, |view, cx| view.replace_sync_roots(roots, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        let mut places = Self {
            volumes: HashMap::new(),
            drives: platform::drives(),
            roots: Vec::new(),
            refresh: Some(Refresh {
                drives,
                roots,
                pending: HashMap::new(),
            }),
        };
        places.refresh_volumes(cx);
        places
    }

    pub fn refresh(&self) {
        if let Some(refresh) = &self.refresh {
            let _ = refresh.drives.try_send(());
            let _ = refresh.roots.try_send(());
        }
    }

    pub(crate) fn drive(&self, letter: u8) -> Option<&DriveInfo> {
        self.volumes.get(&letter)
    }

    pub(crate) fn drive_label(&self, letter: u8, locale: Locale) -> &str {
        match self.drive(letter) {
            Some(drive) => drive
                .label
                .as_deref()
                .unwrap_or_else(|| locale.text(drive.kind)),
            None => locale.text(text::DRIVE_GENERIC),
        }
    }

    fn refresh_volumes(&mut self, cx: &mut Context<Explorer>) {
        let visible: Vec<_> = self
            .drives
            .visible
            .iter()
            .filter_map(|p| platform::drive_letter(p))
            .collect();
        self.volumes.retain(|letter, _| visible.contains(letter));
        for letter in visible {
            self.query_volume(letter, cx);
        }
    }

    fn query_volume(&mut self, letter: u8, cx: &mut Context<Explorer>) {
        let Some(refresh) = &mut self.refresh else {
            return;
        };
        if let Some(retry) = refresh.pending.get_mut(&letter) {
            *retry = true;
            return;
        }
        // A slow network drive cannot hold up local disks or occupy a GPUI worker.
        let (tx, rx) = async_channel::bounded(1);
        if thread::Builder::new()
            .name(format!("volume-{}", char::from(letter)))
            .spawn(move || {
                let _ = tx.try_send(platform::drive_info(letter));
            })
            .is_err()
        {
            return;
        }
        refresh.pending.insert(letter, false);
        cx.spawn(async move |view, cx| {
            let result = rx.recv().await.ok();
            let _ = view.update(cx, |view, cx| {
                let places = &mut view.host.places;
                let retry = places
                    .refresh
                    .as_mut()
                    .and_then(|r| r.pending.remove(&letter));
                if retry == Some(true) && places.has_drive(letter) {
                    places.query_volume(letter, cx);
                } else if let Some(info) = result {
                    places.update_volume(letter, info, cx);
                }
            });
        })
        .detach();
    }

    fn has_drive(&self, letter: u8) -> bool {
        self.drives
            .visible
            .iter()
            .any(|p| platform::drive_letter(p) == Some(letter))
    }

    pub(crate) fn update_volume(
        &mut self,
        letter: u8,
        info: DriveInfo,
        cx: &mut Context<Explorer>,
    ) {
        if self.has_drive(letter) && self.drive(letter) != Some(&info) {
            self.volumes.insert(letter, info);
            // Both lines are already reserved, so keep selection, drag and scroll intact.
            cx.notify();
        }
    }

    pub fn folder_probe(&self, path: &Path, fallback: Probe) -> Probe {
        self.roots
            .iter()
            .find(|root| {
                root.path == path || root.path.as_os_str().eq_ignore_ascii_case(path.as_os_str())
            })
            .map_or(fallback, |root| Probe::SyncRoot(root.icon.clone()))
    }

    pub fn fixed_keys(&self) -> Vec<Vec<u8>> {
        self.iter()
            .map(|(path, _)| platform::path_key(path))
            .chain(self.drives.reserved.iter().cloned())
            .collect()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Path, Option<&str>)> {
        self.drives
            .visible
            .iter()
            .map(|path| (path.as_path(), None))
            .chain(
                self.roots
                    .iter()
                    .map(|root| (root.path.as_path(), Some(root.name.as_str()))),
            )
    }
}

impl Explorer {
    pub(crate) fn replace_drives(&mut self, drives: Drives, cx: &mut Context<Self>) {
        let places = &mut self.host.places;
        let changed = places.drives != drives;
        if changed {
            let roots = std::mem::take(&mut places.roots);
            places.roots = drives.distinct_roots(roots);
            places.drives = drives;
        }
        // F5 refreshes space even when the drive letters have not changed.
        places.refresh_volumes(cx);
        if changed {
            self.publish_places(cx);
        }
    }

    pub fn replace_sync_roots(&mut self, roots: Vec<SyncRoot>, cx: &mut Context<Self>) {
        let places = &mut self.host.places;
        let roots = places.drives.distinct_roots(roots);
        if places.roots != roots {
            places.roots = roots;
            self.publish_places(cx);
        }
    }

    fn publish_places(&mut self, cx: &mut Context<Self>) {
        self.tree.replace_places(&self.host.places, cx);
        // A drag's source index refers to the previous visible shortcut order.
        if self.drag.shortcut().is_some() {
            self.clear_drag();
        }
    }
}

impl Drives {
    fn distinct_roots(&self, mut roots: Vec<SyncRoot>) -> Vec<SyncRoot> {
        let mut seen: HashSet<_> = self
            .visible
            .iter()
            .map(|p| platform::path_key(p))
            .chain(self.reserved.iter().cloned())
            .collect();
        roots.retain(|root| root.path.is_absolute() && seen.insert(platform::path_key(&root.path)));
        roots.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
        roots
    }
}
