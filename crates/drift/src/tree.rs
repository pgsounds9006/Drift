//! Sidebar expansion belongs to the window. It never changes tab history.
mod children;
mod layout;
use layout::TreeLayout;

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
};

use async_channel::Receiver;
use drift_core::{
    edit_shortcuts,
    v1::{
        DirectoryChangeBatch, DirectoryError, ListDirectory, Shortcut, ShortcutDrag, ShortcutEdit,
        ShortcutOutcome, ShortcutState, Shortcuts, directory_change::Change,
    },
};
use gpui_kit::{
    App, AppContext, Context, Entity, Pixels, Point, SharedString, Task,
    base::{TreeItem, TreeState},
    px, size,
};

use crate::{
    explorer::Explorer,
    filesystem::{Batch, Host, location},
    listing::{self, Rows, Sort},
    localization::{Message, text},
    places::Places,
    platform,
    theme::tokens::{ROW_GAP, ROW_HEIGHT, TWO_LINE_HEIGHT},
    view::Caption,
};

pub fn shortcut(path: &Path) -> Shortcut {
    Shortcut {
        folder: Some(platform::encode(path.as_os_str())),
        key: platform::path_key(path),
    }
}

pub struct FolderTree {
    pub state: Entity<TreeState>,
    pub layout: TreeLayout,
    pub paths: HashMap<SharedString, PathBuf>,
    identities: HashMap<SharedString, std::sync::Arc<drift_core::v1::EntryIdentity>>,
    pub hidden: HashSet<SharedString>,
    pub placeholders: HashSet<SharedString>,
    roots: Vec<TreeItem>,
    fixed_count: usize,
    expanded: Vec<Range<usize>>,
    shortcuts: ShortcutState,
    checks: children::Checks,
    scans: HashMap<SharedString, Task<()>>,
    next_id: u64,
    ui_scale: f32,
    hide_paths: bool,
}

// Keep hit testing on the unshifted rows while making room for the drop.
#[derive(Clone, Copy, PartialEq)]
pub struct Insertion {
    pub row: usize,
    pub top: Pixels,
    pub height: Pixels,
}

impl FolderTree {
    pub(crate) fn target(&self, id: &SharedString, path: &Path) -> drift_core::v1::ItemTarget {
        drift_core::v1::ItemTarget {
            expected_identity: self.identities.get(id).map(|key| Box::new((**key).clone())),
            ..crate::filesystem::item_target(path, true)
        }
    }

    pub fn is_loading(&self) -> bool {
        !self.scans.is_empty()
    }

    // The innermost expanded span containing the selection is the selected
    // folder itself when open, or its parent when closed. None means roots.
    pub fn search_parent(&self, cx: &App) -> Option<SharedString> {
        let tree = self.state.read(cx);
        let row = tree.selected_index()?;
        let branch = self
            .expanded
            .iter()
            .rev()
            .find(|span| span.contains(&row))?;
        Some(tree.entry(branch.start)?.item().id.clone())
    }

    pub fn level_names<'a>(
        &'a self,
        parent: Option<&SharedString>,
        cx: &'a App,
    ) -> impl Iterator<Item = (usize, &'a str)> + Clone + use<'a> {
        let tree = self.state.read(cx);
        // Resolve the occurrence again after asynchronous loads shift row
        // numbers. Never fall back to another branch if it has disappeared.
        let (items, mut next) = match parent {
            None => (self.roots.as_slice(), 0),
            Some(id) => self
                .expanded
                .iter()
                .find_map(|span| {
                    let item = tree.entry(span.start)?.item();
                    (&item.id == id).then_some((item.children.as_slice(), span.start + 1))
                })
                .unwrap_or((&[], 0)),
        };
        items
            .iter()
            .map(move |item| {
                // Preserve virtual row indices without visiting nested descendants.
                let row = next;
                next = self
                    .expanded
                    .binary_search_by_key(&row, |span| span.start)
                    .map_or(row + 1, |i| self.expanded[i].end);
                (row, item)
            })
            .filter(|(_, item)| !item.is_disabled())
            .map(|(row, item)| (row, item.label.as_ref()))
    }

    pub fn forget_empty_branches(&mut self, cx: &mut Context<Explorer>) {
        self.checks = Default::default();
        self.queue_tree(cx);
    }

    pub(crate) fn expanded_paths<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Path> {
        let state = self.state.read(cx);
        self.expanded.iter().filter_map(move |span| {
            self.paths
                .get(&state.entry(span.start)?.item().id)
                .map(PathBuf::as_path)
        })
    }

    pub(crate) fn directory_changed(
        &mut self,
        key: &[u8],
        batch: &DirectoryChangeBatch,
        host: &Host,
        cx: &mut Context<Explorer>,
    ) {
        let folder_update = batch.rescan
            || batch.changes.iter().any(|event| match &event.change {
                Some(Change::Inserted(row) | Change::Modified(row)) => row.directory,
                _ => false,
            });
        if folder_update {
            self.changed_children(key, batch, cx);
            self.refresh_folders(&HashSet::from([key.to_vec()]), host, cx);
            return;
        }
        // Removed names have no metadata. Only reload a branch that contained
        // such a child, or whose first enumeration has not finished yet.
        let removed: HashSet<_> = batch
            .changes
            .iter()
            .filter_map(|event| match &event.change {
                Some(Change::Removed(name)) => platform::decode(name),
                _ => None,
            })
            .collect();
        if removed.is_empty() {
            return;
        }
        let tree = self.state.read(cx);
        let branches: Vec<_> = self
            .expanded
            .iter()
            .filter_map(|span| tree.entry(span.start))
            .map(|entry| entry.item())
            .filter(|item| platform::path_key(&self.paths[&item.id]) == key)
            .filter(|item| {
                self.scans.contains_key(&item.id)
                    || item.children.iter().any(|child| {
                        self.paths
                            .get(&child.id)
                            .and_then(|path| path.file_name())
                            .is_some_and(|name| removed.contains(name))
                    })
            })
            .map(|item| item.id.clone())
            .collect();
        if !branches.is_empty() {
            self.checks.invalidate(key);
        }
        for id in branches {
            self.scan_children(id, host, cx);
        }
    }

    pub fn refresh_folders(
        &mut self,
        changed: &HashSet<Vec<u8>>,
        host: &Host,
        cx: &mut Context<Explorer>,
    ) {
        for key in changed {
            self.checks.invalidate(key);
        }
        self.queue_tree(cx);
        let tree = self.state.read(cx);
        let branches: Vec<_> = self
            .expanded
            .iter()
            .filter_map(|span| tree.entry(span.start))
            .map(|entry| &entry.item().id)
            .filter(|id| changed.contains(&platform::path_key(&self.paths[*id])))
            .cloned()
            .collect();
        for id in branches {
            self.scan_children(id, host, cx);
        }
    }

    pub fn new(places: &Places, saved: Shortcuts, cx: &mut Context<Explorer>) -> Self {
        let state = cx.new(|cx| TreeState::new(cx));
        let mut tree = Self {
            state,
            layout: TreeLayout::new(),
            paths: HashMap::new(),
            identities: HashMap::new(),
            hidden: HashSet::new(),
            placeholders: HashSet::new(),
            roots: Vec::new(),
            fixed_count: 0,
            expanded: Vec::new(),
            shortcuts: ShortcutState::default(),
            checks: Default::default(),
            scans: HashMap::new(),
            next_id: 0,
            ui_scale: 1.,
            hide_paths: false,
        };
        tree.shortcuts.entries = saved
            .folders
            .into_iter()
            .map(|folder| Shortcut {
                key: platform::decode(&folder)
                    .map(|p| platform::path_key(Path::new(&p)))
                    .unwrap_or_default(),
                folder: Some(folder),
            })
            .collect();
        tree.replace_places(places, cx);
        tree
    }

    pub fn replace_places(&mut self, places: &Places, cx: &mut Context<Explorer>) {
        let mut state = std::mem::take(&mut self.shortcuts);
        self.fixed_count = places.len();
        state.fixed_keys = places.fixed_keys();
        self.show_roots(places, state, cx);
    }

    pub fn can_pin(&self, path: &Path) -> bool {
        self.shortcuts.can_pin(&platform::path_key(path))
    }

    pub fn shortcut_count(&self) -> usize {
        self.roots.len() - self.fixed_count
    }

    pub fn pinned(&self, path: &Path) -> bool {
        self.shortcuts.pinned(&platform::path_key(path))
    }

    pub fn snapshot(&self) -> Shortcuts {
        self.shortcut_state().snapshot()
    }

    pub fn shortcut_state(&self) -> &ShortcutState {
        &self.shortcuts
    }

    pub fn pick(&self, source: Shortcut) -> Option<ShortcutDrag> {
        self.shortcuts.pick(source)
    }

    pub fn edit(
        &mut self,
        edit: ShortcutEdit,
        places: &Places,
        cx: &mut Context<Explorer>,
    ) -> ShortcutOutcome {
        let result = edit_shortcuts(std::mem::take(&mut self.shortcuts), edit);
        let outcome = result.outcome();
        let state = result.state.expect("every edit returns its state");
        if matches!(
            outcome,
            ShortcutOutcome::Added | ShortcutOutcome::Moved | ShortcutOutcome::Removed
        ) {
            self.show_roots(places, state, cx);
        } else {
            self.shortcuts = state;
        }
        outcome
    }

    // Keep selection, expansion, descendants and in-flight scans with each root.
    fn show_roots(&mut self, places: &Places, state: ShortcutState, cx: &mut Context<Explorer>) {
        let mut roots: HashMap<_, _> = self
            .roots
            .drain(..)
            .map(|item| (platform::path_key(&self.paths[&item.id]), item))
            .collect();
        let fixed = places
            .iter()
            .zip(&state.fixed_keys)
            .map(|((path, name), key)| (key, path.to_owned(), name));
        let shortcuts = state.visible().filter_map(|entry| {
            let path = platform::decode(entry.folder.as_ref()?)?;
            Some((&entry.key, PathBuf::from(path), None))
        });
        for (key, path, name) in fixed.chain(shortcuts) {
            let item = self.folder(path, name, roots.remove(key));
            self.roots.push(item);
        }
        self.discard(roots.into_values().collect());
        self.shortcuts = state;
        self.publish(cx);
    }

    // Root gaps include the entire expanded branch. A nested row never
    // becomes a drop target for a physical move.
    pub fn aim(&self, drag: &mut ShortcutDrag, at: Point<Pixels>) -> Option<Insertion> {
        let count = self.shortcut_count() as u64;
        let _ = drag.aim(count, None);
        let viewport = self.layout.scroll.bounds();
        if !viewport.contains(&at) {
            return None;
        }
        let offset = self.layout.scroll.offset().y;
        let gap = self
            .layout
            .gap_at(at.y - viewport.top() - offset)?
            .max(self.fixed_count);
        let (row, edge) = self.layout.root_gap(gap)?;
        let candidate = (gap - self.fixed_count) as u64;
        let preview = drag.aim(count, Some(candidate));
        if !matches!(
            preview.effect(),
            drift_core::v1::placement_preview::Effect::Insert
                | drift_core::v1::placement_preview::Effect::Move
        ) {
            return None;
        }
        let top = (edge + offset).clamp(px(0.), viewport.size.height);
        // A gap before a row fits in its upper half, so pointing at the
        // opening never moves the target to the other side of that row.
        let height = if row < self.layout.sizes.len() {
            ROW_HEIGHT * 0.5 - ROW_GAP
        } else {
            TWO_LINE_HEIGHT
        };
        Some(Insertion {
            row,
            top,
            height: (height * self.ui_scale).min(viewport.size.height - top),
        })
    }

    // Identity belongs to this occurrence in the tree. A pinned folder may
    // also occur underneath a drive, and the two can expand independently.
    fn folder(
        &mut self,
        path: PathBuf,
        name: Option<&str>,
        previous: Option<TreeItem>,
    ) -> TreeItem {
        let label = name.map(SharedString::from).unwrap_or_else(|| {
            platform::folder_name(&path)
                .to_string_lossy()
                .into_owned()
                .into()
        });
        let item = if let Some(mut item) = previous {
            item.label = label;
            item
        } else {
            self.next_id += 1;
            TreeItem::new(self.next_id.to_string(), label).folder(true)
        };
        self.paths.insert(item.id.clone(), path);
        item
    }

    pub(crate) fn set_metrics(&mut self, scale: f32, hide_paths: bool) {
        if self.ui_scale != scale || self.hide_paths != hide_paths {
            self.ui_scale = scale;
            self.hide_paths = hide_paths;
            self.update_layout();
        }
    }

    fn update_layout(&mut self) {
        self.expanded.clear();
        let mut sizes = Vec::with_capacity(self.paths.len());
        let mut root_rows = Vec::with_capacity(self.roots.len());
        for root in &self.roots {
            let row = sizes.len();
            root_rows.push(row);
            let end = index_branches(std::slice::from_ref(root), row, &mut self.expanded);
            sizes.resize(end, size(px(0.), ROW_HEIGHT * self.ui_scale));
            sizes[row].height =
                Caption::tree_height(&self.paths[&root.id], self.hide_paths) * self.ui_scale;
        }
        self.layout.replace(sizes, root_rows);
    }

    fn publish(&mut self, cx: &mut Context<Explorer>) {
        self.update_layout();
        cx.notify();
        self.state.update(cx, |state, cx| {
            let selected = state.selected_item().map(|item| item.id.clone());
            state.set_items(self.roots.clone(), cx);
            let index = selected.and_then(|id| state.index_of(&id));
            state.set_selected_index(index, cx);
        });
        self.queue_tree(cx);
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                this.prune_watches(cx);
                this.plan_checks(cx);
            });
        });
    }

    pub fn sticky_rows(&self) -> Vec<usize> {
        self.layout.sticky_rows(&self.expanded)
    }

    pub fn select(&self, index: usize, cx: &mut Context<Explorer>) {
        self.state
            .update(cx, |tree, cx| tree.set_selected_index(Some(index), cx));
        self.layout.reveal(index, &self.expanded, false);
        cx.notify();
    }

    pub fn step(&self, forward: bool, cx: &mut Context<Explorer>) {
        let count = self.layout.sizes.len();
        let tree = self.state.read(cx);
        let mut index =
            tree.selected_index()
                .unwrap_or(if forward { count.saturating_sub(1) } else { 0 });
        for _ in 0..count {
            index = if forward {
                (index + 1) % count
            } else {
                (index + count - 1) % count
            };
            if tree.entry(index).is_some_and(|entry| !entry.is_disabled()) {
                self.select(index, cx);
                return;
            }
        }
    }

    pub fn toggle(&mut self, id: &SharedString, host: &Host, cx: &mut Context<Explorer>) {
        let tree = self.state.read(cx);
        let Some(index) = tree.index_of(id) else {
            return;
        };
        let entry = tree.entry(index).unwrap();
        if entry.is_disabled() || !entry.is_folder() {
            return;
        }
        let expanded = entry.is_expanded();
        self.state
            .update(cx, |state, cx| state.set_selected_index(Some(index), cx));
        if expanded {
            if self.sticky_rows().contains(&index) {
                self.layout.reveal(index, &self.expanded, true);
            }
            self.collapse(id, cx);
        } else {
            self.expand(id.clone(), host, cx);
        }
    }

    fn collapse(&mut self, id: &SharedString, cx: &mut Context<Explorer>) {
        let Some(item) = find(&mut self.roots, id) else {
            return;
        };
        self.scans.remove(id);
        let removed = std::mem::take(&mut item.children);
        item.clone().expanded(false);
        self.discard(removed);
        self.publish(cx);
    }

    fn discard(&mut self, mut removed: Vec<TreeItem>) {
        while let Some(mut child) = removed.pop() {
            self.scans.remove(&child.id);
            self.paths.remove(&child.id);
            self.identities.remove(&child.id);
            self.hidden.remove(&child.id);
            self.placeholders.remove(&child.id);
            removed.append(&mut child.children);
        }
    }

    fn expand(&mut self, id: SharedString, host: &Host, cx: &mut Context<Explorer>) {
        let Some(item) = find(&mut self.roots, &id) else {
            return;
        };
        item.clone().expanded(true);
        item.children = vec![status(&id, text::TREE_READING)];
        self.publish(cx);
        self.scan_children(id, host, cx);
    }

    fn scan_children(&mut self, id: SharedString, host: &Host, cx: &mut Context<Explorer>) {
        let Some(path) = self.paths.get(&id) else {
            return;
        };
        use futures_util::future::Either;
        self.next_id += 1;
        let request_id = self.next_id;
        let read = match self.checks.for_expansion(&platform::path_key(path)) {
            Some(rows) => Either::Left(async move {
                let children = rows[children::directory_range(&rows)].to_vec();
                Ok(listing::sorted(
                    std::sync::Arc::new(children),
                    Sort::default(),
                ))
            }),
            None => {
                let receiver = host.read(ListDirectory {
                    request_id,
                    location: Some(location(path)),
                });
                Either::Right(async move { folders(receiver?, request_id).await })
            }
        };

        // Each branch owns its read. Collapsing it also drops its receiver.
        let key = id.clone();
        let task = cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(read).await;
            let _ = view.update(cx, |view, cx| view.tree.loaded(&key, result, cx));
        });
        self.scans.insert(id, task);
    }

    fn loaded(
        &mut self,
        id: &SharedString,
        result: Result<Rows, DirectoryError>,
        cx: &mut Context<Explorer>,
    ) {
        if self.scans.remove(id).is_none() {
            return;
        }
        let Some(item) = find(&mut self.roots, id) else {
            return;
        };
        // Keep surviving siblings and their expanded subtrees by original
        // path, even when a paste inserts a row before the focused folder.
        let mut previous: HashMap<_, _> = std::mem::take(&mut item.children)
            .into_iter()
            .filter_map(|item| Some((self.paths.get(&item.id)?.clone(), item)))
            .collect();
        let parent = self.paths[id].clone();
        self.checks.record(
            platform::path_key(&parent),
            result.as_ref().map(|rows| !rows.is_empty()).map_err(|e| *e),
            self.state.read(cx),
        );
        let children = match result {
            Ok(rows) => rows
                .iter()
                .map(|row| {
                    let path = parent.join(&row.name);
                    let existing = previous.remove(&path);
                    let item = self.folder(path, None, existing);
                    if let Some(identity) = &row.identity {
                        self.identities.insert(item.id.clone(), identity.clone());
                    } else {
                        self.identities.remove(&item.id);
                    }
                    if row.hidden {
                        self.hidden.insert(item.id.clone());
                    } else {
                        self.hidden.remove(&item.id);
                    }
                    if row.may_be_placeholder {
                        self.placeholders.insert(item.id.clone());
                    } else {
                        self.placeholders.remove(&item.id);
                    }
                    item
                })
                .collect(),
            Err(DirectoryError::AccessDenied) => vec![status(id, text::TREE_ACCESS_DENIED)],
            Err(_) => vec![status(id, text::TREE_READ_ERROR)],
        };
        self.discard(previous.into_values().collect());
        if let Some(item) = find(&mut self.roots, id) {
            item.children = children;
            if item.children.is_empty() {
                *item = item.clone().expanded(false).folder(false);
            }
            self.publish(cx);
        }
    }
}

// Index the virtual list only when its structure changes. Scrolling visits
// expanded branches, never the thousands of individual sibling folders.
fn index_branches(items: &[TreeItem], mut row: usize, ranges: &mut Vec<Range<usize>>) -> usize {
    for item in items {
        let start = row;
        row += 1;
        if item.is_expanded() {
            let index = ranges.len();
            ranges.push(start..row);
            row = index_branches(&item.children, row, ranges);
            ranges[index].end = row;
        }
    }
    row
}

fn status(id: &SharedString, message: Message) -> TreeItem {
    TreeItem::new(format!("status-{id}"), message.id()).disabled(true)
}

fn find<'a>(items: &'a mut [TreeItem], id: &SharedString) -> Option<&'a mut TreeItem> {
    for item in items {
        if item.id == *id {
            return Some(item);
        }
        if let Some(found) = find(&mut item.children, id) {
            return Some(found);
        }
    }
    None
}

async fn folders(rx: Receiver<Batch>, request_id: u64) -> Result<Rows, DirectoryError> {
    let mut entries = Vec::new();
    while let Ok(batch) = rx.recv().await {
        let batch = batch?;
        if batch.request_id != request_id {
            continue;
        }
        entries.extend(batch.entries.into_iter().filter(|entry| entry.directory));
        if batch.complete {
            return listing::append_sorted(Rows::default(), entries, Sort::default());
        }
    }
    Err(DirectoryError::Io)
}
