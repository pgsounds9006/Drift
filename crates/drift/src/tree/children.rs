//! One level of lookahead. The directory and branch readers own foreground I/O.
use super::*;
use crate::filesystem::{self, PROBE_WORKERS};
use drift_core::v1::{child_probe_result::Outcome, tab::Load};
use std::collections::VecDeque;

type Key = Vec<u8>;

// The listing is already grouped by kind. Keep its immutable rows, and build
// just the next path when a worker is free, even for a very large directory.
struct Source {
    parent: PathBuf,
    rows: Rows,
    folders: Range<usize>,
}

pub(super) fn directory_range(rows: &Rows) -> Range<usize> {
    if rows.first().is_some_and(|row| row.directory) {
        0..rows.partition_point(|row| row.directory)
    } else {
        rows.partition_point(|row| !row.directory)..rows.len()
    }
}

impl Source {
    fn new(parent: PathBuf, rows: Rows) -> Self {
        let folders = directory_range(&rows);
        Self {
            parent,
            rows,
            folders,
        }
    }

    fn next(&mut self) -> Option<PathBuf> {
        let i = self.folders.next()?;
        Some(self.parent.join(&self.rows[i].name))
    }
}

#[derive(Default)]
pub(super) struct Checks {
    answers: HashMap<Key, Result<bool, DirectoryError>>,
    running: HashMap<Key, Task<()>>,
    listings: HashMap<Key, Rows>,
    hover: Option<SharedString>,
    visible: VecDeque<SharedString>,
    remaining: VecDeque<SharedString>,
    source: Option<Source>,
    snapshot: Option<u64>,
    range: Range<usize>,
    rows: HashMap<Key, Vec<usize>>,
}

impl Checks {
    pub(super) fn record(
        &mut self,
        key: Key,
        answer: Result<bool, DirectoryError>,
        state: &TreeState,
    ) -> bool {
        self.running.remove(&key);
        if self.answers.insert(key.clone(), answer) == Some(answer) {
            return false;
        }
        let Some(rows) = self.rows.get(&key) else {
            return false;
        };
        // Collapsed occurrences share their TreeItem state with the source.
        // Never clone an expanded subtree just to change an icon.
        for &index in rows {
            if let Some(entry) = state.entry(index) {
                entry.item().clone().folder(answer != Ok(false));
            }
        }
        !rows.is_empty() && (self.range.is_empty() || rows.iter().any(|i| self.range.contains(i)))
    }

    pub(super) fn for_expansion(&mut self, key: &[u8]) -> Option<Rows> {
        self.running.remove(key);
        self.listings.get(key).cloned()
    }

    pub(super) fn invalidate(&mut self, key: &[u8]) {
        self.listings.remove(key);
        self.running.remove(key);
        self.answers.remove(key);
    }

    fn next(&mut self, paths: &HashMap<SharedString, PathBuf>) -> Option<(Key, PathBuf)> {
        loop {
            let row = self
                .hover
                .take()
                .or_else(|| self.visible.pop_front())
                .or_else(|| self.remaining.pop_front());
            let path = if let Some(id) = row {
                let Some(path) = paths.get(&id) else { continue };
                path.clone()
            } else {
                self.source.as_mut()?.next()?
            };
            let key = platform::path_key(&path);
            if !self.answers.contains_key(&key) && !self.running.contains_key(&key) {
                return Some((key, path));
            }
        }
    }
}

impl FolderTree {
    pub(crate) fn retry_failed_checks(&mut self, cx: &App) {
        let count = self.checks.answers.len();
        self.checks.answers.retain(|_, answer| answer.is_ok());
        if self.checks.answers.len() != count {
            self.queue_tree(cx);
        }
    }

    pub(crate) fn opening(&mut self, path: &Path) {
        let key = platform::path_key(path);
        self.checks.running.remove(&key);
        self.checks.listings.remove(&key);
    }

    // An insertion can replace a directory at the same path. Discard that
    // answer and its pending reply before publishing the next generation.
    pub(super) fn changed_children(&mut self, key: &[u8], batch: &DirectoryChangeBatch, cx: &App) {
        if batch.rescan {
            self.checks.answers.retain(|path, _| !path.starts_with(key));
            self.checks.running.retain(|path, _| !path.starts_with(key));
            return;
        }
        let folder = self
            .checks
            .source
            .as_ref()
            .map(|s| s.parent.as_path())
            .filter(|p| platform::path_key(p) == key)
            .or_else(|| {
                self.expanded_paths(cx)
                    .find(|p| platform::path_key(p) == key)
            })
            .map(Path::to_owned);
        let Some(folder) = folder else { return };
        for event in &batch.changes {
            if let Some(Change::Inserted(row) | Change::Modified(row)) = &event.change
                && row.directory
                && let Some(name) = row.name.as_ref().and_then(platform::decode)
            {
                self.checks
                    .invalidate(&platform::path_key(&folder.join(name)));
            }
        }
    }

    pub(crate) fn has_children(&self, id: &SharedString) -> Option<bool> {
        let path = self.paths.get(id)?;
        self.checks
            .answers
            .get(&platform::path_key(path))
            .copied()
            .and_then(Result::ok)
    }

    fn visible_rows(&mut self, cx: &App) {
        let range = self.layout.visible_range(&self.expanded);
        if self.checks.range == range {
            return;
        }
        self.checks.range = range.clone();
        let state = self.state.read(cx);
        if self
            .checks
            .hover
            .as_ref()
            .is_some_and(|id| !state.index_of(id).is_some_and(|i| range.contains(&i)))
        {
            self.checks.hover = None;
        }
        self.checks.visible = range
            .filter_map(|i| {
                let row = state.entry(i)?;
                (!row.is_disabled() && !row.is_expanded()).then(|| row.item().id.clone())
            })
            .collect();
    }

    pub(super) fn queue_tree(&mut self, cx: &App) {
        let state = self.state.read(cx);
        let checks = &mut self.checks;
        checks.range = 0..0;
        checks.visible.clear();
        checks.remaining.clear();
        checks.rows.clear();
        for index in 0..self.layout.sizes.len() {
            let Some(entry) = state.entry(index) else {
                continue;
            };
            let id = &entry.item().id;
            let Some(path) = self.paths.get(id) else {
                continue;
            };
            let key = platform::path_key(path);
            if !entry.is_expanded() {
                let answer = checks.answers.get(&key);
                entry.item().clone().folder(answer != Some(&Ok(false)));
                if answer.is_none() {
                    checks.remaining.push_back(id.clone());
                }
                checks.rows.entry(key).or_default().push(index);
            } else {
                checks.rows.entry(key).or_default();
            }
        }
    }
}

impl Explorer {
    pub(crate) fn hover_folder(&mut self, id: &SharedString, over: bool, cx: &mut Context<Self>) {
        let checks = &mut self.tree.checks;
        if over {
            if let Some(path) = self.tree.paths.get(id) {
                let key = platform::path_key(path);
                if matches!(
                    checks.answers.get(&key),
                    Some(Err(DirectoryError::Disconnected
                        | DirectoryError::TimedOut
                        | DirectoryError::Io))
                ) {
                    checks.answers.remove(&key);
                }
            }
            checks.hover = Some(id.clone());
            self.pump_checks(cx);
        } else if checks.hover.as_ref() == Some(id) {
            checks.hover = None;
        }
    }

    pub(crate) fn plan_checks(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.session.active_tab() else {
            return;
        };
        let ready = matches!(tab.load, Some(Load::Ready(_)));
        let snapshot = tab.snapshot.filter(|_| ready).map(|s| s.id);
        let checks = &mut self.tree.checks;
        // Keep the body cursor independent of sorting and filtering.
        if snapshot != checks.snapshot {
            checks.snapshot = snapshot;
            checks.source = snapshot.and_then(|_| {
                let parent = filesystem::path(tab.location()?)?;
                Some(Source::new(parent, self.listings[&tab.id].source().clone()))
            });
            let parent = checks
                .source
                .as_ref()
                .map(|s| platform::path_key(&s.parent));
            let wanted = |key: &Key| {
                checks.rows.contains_key(key) || parent.as_ref().is_some_and(|p| key.starts_with(p))
            };
            checks.answers.retain(|key, _| wanted(key));
            checks.running.retain(|key, _| wanted(key));
        }
        // A complete unfiltered listing answers this question for every
        // occurrence of its folder, including shortcuts and inactive tabs.
        checks.listings.clear();
        for tab in &self.session.tabs {
            if !matches!(tab.load, Some(Load::Ready(_))) {
                continue;
            }
            let Some(path) = tab.location().and_then(filesystem::path) else {
                continue;
            };
            let listing = &self.listings[&tab.id];
            if !listing.pending.current() {
                continue;
            }
            let rows = listing.source();
            let any = rows.first().is_some_and(|r| r.directory)
                || rows.last().is_some_and(|r| r.directory);
            let key = platform::path_key(&path);
            checks.listings.insert(key.clone(), rows.clone());
            checks.record(key, Ok(any), self.tree.state.read(cx));
        }
        self.pump_checks(cx);
    }

    fn pump_checks(&mut self, cx: &mut Context<Self>) {
        if self.tree.is_loading()
            || self
                .session
                .active_tab()
                .is_none_or(|tab| matches!(tab.load, Some(Load::Pending(_) | Load::Search(_))))
        {
            return;
        }
        self.tree.visible_rows(cx);
        let checks = &mut self.tree.checks;
        while checks.running.len() < PROBE_WORKERS {
            let Some((key, path)) = checks.next(&self.tree.paths) else {
                break;
            };
            let result = (self.host.child_probe)(filesystem::location(&path));
            let task = cx.spawn({
                let key = key.clone();
                async move |this, cx| {
                    let answer = match result.await.outcome {
                        Some(Outcome::HasChildren(found)) => Some(Ok(found)),
                        Some(Outcome::Failed(code)) => Some(Err(
                            DirectoryError::try_from(code).unwrap_or(DirectoryError::Io)
                        )),
                        Some(Outcome::Cancelled(_)) => None,
                        None => Some(Err(DirectoryError::Io)),
                    };
                    let _ = this.update(cx, |this, cx| {
                        let checks = &mut this.tree.checks;
                        if let Some(answer) = answer {
                            if checks.record(key, answer, this.tree.state.read(cx)) {
                                cx.notify();
                            }
                        } else {
                            checks.running.remove(&key);
                        }
                        this.pump_checks(cx);
                    });
                }
            });
            checks.running.insert(key, task);
        }
    }
}
