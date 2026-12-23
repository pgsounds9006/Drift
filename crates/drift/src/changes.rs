//! Route one directory stream to every tab and expanded tree occurrence.
//! Only the active tab merges rows. Inactive tabs retain one dirty bit.
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
};

use async_channel::{Receiver, Sender};
use drift_core::v1::{
    DirectoryChange, DirectoryChangeBatch, DirectoryPatch, ListDirectory, WatchDirectory,
    navigation_session::Load,
};
use gpui_kit::{App, Context, Task};

use crate::{explorer::Explorer, filesystem, listing, platform};

type Key = Vec<u8>;

pub struct Watches {
    streams: RefCell<HashMap<Key, platform::Subscription>>,
    next: Cell<u64>,
    sender: Sender<DirectoryChangeBatch>,
}

impl Watches {
    pub(crate) fn channel() -> (Self, Receiver<DirectoryChangeBatch>) {
        let (sender, rx) = async_channel::bounded(32);
        let watches = Self {
            streams: RefCell::default(),
            next: Cell::new(0),
            sender,
        };
        (watches, rx)
    }

    pub fn new(cx: &Context<Explorer>) -> Self {
        let (watches, rx) = Self::channel();
        cx.spawn(async move |view, cx| {
            while let Ok(batch) = rx.recv().await {
                if view
                    .update(cx, |this, cx| this.directory_changed(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        watches
    }

    pub fn subscribe(&self, request: &ListDirectory) -> Option<Receiver<()>> {
        let path = filesystem::path(request.location.as_ref()?)?;
        let key = platform::path_key(&path);
        if key.is_empty() {
            return None;
        }
        let mut streams = self.streams.borrow_mut();
        if let Some(stream) = streams.get(&key).filter(|s| !s.stopped()) {
            return Some(stream.ready.clone());
        }
        let subscription_id = self.next.get().checked_add(1)?;
        self.next.set(subscription_id);
        let stream = platform::Subscription::start(
            WatchDirectory {
                subscription_id,
                location: request.location.clone(),
            },
            self.sender.clone(),
        )?;
        let ready = stream.ready.clone();
        streams.insert(key, stream);
        Some(ready)
    }

    pub fn covers(&self, key: &[u8]) -> bool {
        self.streams
            .borrow()
            .get(key)
            .is_some_and(|s| s.ready.is_closed() && !s.stopped())
    }

    fn key(&self, id: u64) -> Option<Key> {
        self.streams
            .borrow()
            .iter()
            .find_map(|(k, s)| (s.id == id).then(|| k.clone()))
    }
}

#[derive(Default)]
pub struct Pending {
    dirty: bool,
    changes: Vec<DirectoryChange>,
    work: Option<Task<()>>,
    pub next_ordinal: u64,
}

impl Pending {
    pub(crate) fn current(&self) -> bool {
        !self.dirty && self.changes.is_empty() && self.work.is_none()
    }

    fn invalidate(&mut self) {
        self.changes.clear();
        self.dirty = true;
    }
}

impl Explorer {
    pub(crate) fn prune_watches(&self, cx: &App) {
        let Some(watches) = &self.host.watches else {
            return;
        };
        let mut live: HashSet<_> = self.tabs.ordered().iter().filter_map(folder_key).collect();
        live.extend(self.tree.expanded_paths(cx).map(platform::path_key));
        watches
            .streams
            .borrow_mut()
            .retain(|key, _| live.contains(key));
    }

    fn directory_changed(&mut self, batch: DirectoryChangeBatch, cx: &mut Context<Self>) {
        let Some(key) = self
            .host
            .watches
            .as_ref()
            .and_then(|w| w.key(batch.subscription_id))
        else {
            return; // The last consumer left, even if this path was later reopened.
        };
        self.update_directory(key, batch.changes(), cx);
    }

    // Both local and watched changes have already been routed to this key.
    // Missing detail requires a new scan. An empty delta is a no-op.
    pub(crate) fn update_directory(
        &mut self,
        key: Key,
        changes: Option<&[DirectoryChange]>,
        cx: &mut Context<Self>,
    ) {
        if matches!(changes, Some([])) {
            return;
        }
        self.tree.directory_changed(&key, changes, &self.host, cx);
        let active = self.tabs.active_id();
        self.tabs.for_matching(
            |tab| folder_key(tab).as_ref() == Some(&key),
            |id, listing| {
                let pending = &mut listing.pending;
                // Bound the backlog during a slow initial scan or continuous writes.
                match changes {
                    Some(delta) if active == id && pending.changes.len() + delta.len() <= 1024 => {
                        if !pending.dirty {
                            pending.changes.extend_from_slice(delta);
                        }
                    }
                    _ => pending.invalidate(),
                }
            },
        );
        self.flush_directory(cx);
    }

    pub(crate) fn flush_directory(&mut self, cx: &mut Context<Self>) {
        let id = self.tabs.active_id();
        let Some((tab, view)) = self.tabs.pair_mut(id) else {
            return;
        };
        if matches!(tab.directory_load(), Some(Load::Pending(_))) || view.pending.work.is_some() {
            return;
        }
        if matches!(tab.directory_load(), Some(Load::Dormant(_)))
            || view.pending.dirty
            || (!view.pending.changes.is_empty() && tab.snapshot().is_none())
        {
            self.reload_tab(id, cx);
            return;
        }
        if view.pending.changes.is_empty() {
            return;
        }
        let Some(base) = tab.snapshot() else { return };
        let changes = std::mem::take(&mut view.pending.changes);
        let source = view.unfiltered_rows().clone();
        let order = view.directory_order();
        let mut snapshot = order.clone();
        let mut query = view.filter_query();
        let sorting = view.sorting.is_some();
        let next = view.pending.next_ordinal;
        view.pending.work = Some(cx.spawn(async move |this, cx| {
            let mut merged = cx
                .background_executor()
                .spawn(async move { listing::merge(source, changes, next, order, sorting, query) })
                .await;
            // Sorting and typing only change presentation. Reuse the merged
            // directory if either changed while the worker was running.
            while let Some(result) = &merged {
                let Ok(Some((new_order, new_query))) = this.read_with(cx, |this, _| {
                    this.tabs
                        .listing(id)
                        .map(|v| (v.directory_order(), v.filter_query()))
                }) else {
                    return;
                };
                let resort = !snapshot.matches(&new_order);
                if !resort && result.query == new_query {
                    break;
                }
                snapshot = new_order.clone();
                query = new_query;
                merged =
                    cx.background_executor()
                        .spawn(async move {
                            merged.map(|result| result.project(new_order, resort, query))
                        })
                        .await;
            }
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.tabs.listing_mut(id) else {
                    return;
                };
                view.pending.work = None;
                if !view.pending.dirty {
                    match merged {
                        Some(merged) => this.publish_directory(id, base.id, merged, cx),
                        None => view.pending.invalidate(),
                    }
                }
                this.flush_directory(cx);
            });
        }));
    }

    fn publish_directory(
        &mut self,
        id: u64,
        base: u64,
        merged: listing::Merged,
        cx: &mut Context<Self>,
    ) {
        let patch = DirectoryPatch {
            tab_id: id,
            base_snapshot_id: base,
            snapshot: Some(self.tabs.snapshot(merged.rows.len())),
        };
        let active = self.tabs.active_id() == id;
        let Some(view) = self.tabs.patch(patch) else {
            return;
        };
        view.sorting = None;
        let removed = &merged.removed;
        if !removed.is_empty() && active {
            self.rename.retire_rows(|n| removed.contains(&n));
            self.gesture.forget(removed);
            if self
                .menu_session
                .as_ref()
                .is_some_and(|menu| menu.targets_row(|n| removed.contains(&n)))
            {
                self.menu_session = None;
            }
        }
        view.publish(merged);
        self.plan_checks(cx);
        cx.notify();
    }
}

fn folder_key(tab: &drift_core::v1::Tab) -> Option<Key> {
    let folder = filesystem::path(tab.location()?)?;
    Some(platform::path_key(&folder))
}
