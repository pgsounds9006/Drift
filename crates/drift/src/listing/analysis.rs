//! One analysis tab may show its last complete tree while a rescan reports
//! fresh measurements for individual folders.
mod breakdown;

use super::FolderSizes;
use crate::{index::analysis::files, platform};
pub(crate) use breakdown::{Breakdown, Entry, Metric, Node};
use drift_core::v1::{
    AnalysisPreview, AnalysisResult, AnalyzeFolders, DirectoryError, FolderAnalysisEvent,
    FolderSize, ItemTarget, folder_analysis_event::Update,
};
use gpui_kit::{BackgroundExecutor, ScrollStrategy, Task, UniformListScrollHandle};
use std::path::PathBuf;

pub(crate) struct Report {
    pub path: PathBuf,
    pub result: Option<Result<FolderSize, DirectoryError>>,
}

#[derive(Default)]
pub(crate) struct Analysis {
    observer: Option<Observer>,
    request_id: u64,
    reports: Vec<Report>,
    tree: Option<Breakdown>,
    state: State,
    pub tree_scroll: UniformListScrollHandle,
    pub list_scroll: UniformListScrollHandle,
    pub tree_focus: bool,
    pub compact_tree: bool,
    reading: Option<Task<()>>,
    sorting: Option<Task<()>>,
}

#[derive(Default)]
enum State {
    #[default]
    Waiting,
    Running {
        _task: Task<()>,
        progress: Progress,
    },
    Finished,
    Interrupted(Interruption),
}

struct Observer {
    completion: async_channel::Sender<Result<usize, Interruption>>,
    progress: async_channel::Sender<Progress>,
}

pub(crate) struct Observation {
    pub completion: async_channel::Receiver<Result<usize, Interruption>>,
    pub progress: async_channel::Receiver<Progress>,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Progress {
    // Unlike visited, this includes completed targets. A cached target
    // contributes one report even if it required no directory traversal.
    pub work: u64,
    pub visited: u64,
    pub completed: usize,
    pub bytes: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Interruption {
    Failed,
    Stopped,
}

pub(crate) enum ScanUpdate {
    Visited(u64, Option<FolderSizes>, Option<AnalysisPreview>),
    Report(Result<FolderSize, DirectoryError>),
}

impl Analysis {
    pub(crate) fn observe(&mut self) -> Observation {
        let (done, completion) = async_channel::bounded(1);
        let (latest, progress) = async_channel::bounded(1);
        self.observer = Some(Observer {
            completion: done,
            progress: latest,
        });
        Observation {
            completion,
            progress,
        }
    }

    pub fn request_id(&self) -> u64 {
        self.request_id
    }

    pub fn reports(&self) -> &[Report] {
        &self.reports
    }

    pub fn tree(&self) -> Option<&Breakdown> {
        self.tree.as_ref()
    }

    pub fn tree_mut(&mut self) -> Option<&mut Breakdown> {
        self.tree.as_mut()
    }

    pub fn move_cursor(&mut self, key: &str) -> Option<Node> {
        let tree = self.tree.as_mut()?;
        if self.tree_focus {
            let cursor = tree
                .branches
                .iter()
                .position(|b| Some(b.node) == tree.scope);
            if let Some(id) = tree.scope {
                match key {
                    "left" if !tree.expanded.contains(&id) => return tree.parent(id),
                    "right" if tree.expanded.contains(&id) => {
                        return tree
                            .branches
                            .get(cursor? + 1)
                            .filter(|b| tree.parent(b.node) == Some(id))
                            .map(|b| b.node);
                    }
                    "left" | "right" => {
                        tree.toggle(id);
                        return None;
                    }
                    _ => {}
                }
            }
            let at = super::cursor_index(
                key,
                cursor,
                tree.branches.len().checked_sub(1)?,
                &self.tree_scroll,
            );
            return Some(tree.branches[at].node);
        }
        let cursor = tree
            .selected
            .and_then(|item| tree.rows.iter().position(|r| *r == item));
        let at = super::cursor_index(
            key,
            cursor,
            tree.rows.len().checked_sub(1)?,
            &self.list_scroll,
        );
        tree.selected = Some(tree.rows[at]);
        self.list_scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        None
    }

    pub fn navigate(&mut self, scope: Option<Node>, expand: bool) -> bool {
        let Some(tree) = self.tree.as_mut() else {
            return false;
        };
        if !tree.navigate(scope, expand) {
            return false;
        }
        self.reading = None;
        self.sorting = None;
        self.list_scroll = Default::default();
        self.reveal_scope();
        true
    }

    fn reveal_scope(&self) {
        if let Some(tree) = self.tree()
            && let Some(at) = tree
                .branches
                .iter()
                .position(|b| Some(b.node) == tree.scope)
        {
            self.tree_scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
    }

    // The tab owns a single ordering task. A new sort, scope or file reply
    // drops the previous continuation before it can publish stale positions.
    pub fn reorder(&mut self, spawn: impl FnOnce(breakdown::Order) -> Task<()>) {
        self.sorting = None;
        let Some(tree) = self.tree() else { return };
        let order = tree.order();
        if order.len() < 1024 {
            self.accept_order(order.sorted());
        } else {
            self.sorting = Some(spawn(order));
        }
    }

    pub fn accept_order(&mut self, rows: Vec<Entry>) {
        self.sorting = None;
        if let Some(tree) = self.tree_mut() {
            tree.rows = rows;
            if tree.selected == Some(Entry::Direct) && !tree.files.is_empty() {
                tree.selected = None;
            }
            self.reveal_selection();
        }
    }

    pub fn clear_selection(&mut self) {
        self.compact_tree = false;
        self.tree_focus = false;
        if let Some(tree) = self.tree_mut() {
            tree.selected = None;
        }
    }

    pub fn activate(&mut self, reveal: bool) -> Option<Entry> {
        if self.tree_focus && !reveal {
            self.compact_tree = false;
            self.tree_focus = false;
            let tree = self.tree_mut()?;
            tree.selected = tree.rows.first().copied();
            self.reveal_selection();
            None
        } else if self.tree_focus {
            self.tree()?.scope.map(Entry::Folder)
        } else {
            self.tree()?.selected
        }
    }

    pub fn reveal_selection(&self) {
        if let Some(tree) = self.tree()
            && let Some(entry) = tree.selected
            && let Some(at) = tree.rows.iter().position(|item| *item == entry)
        {
            self.list_scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
    }

    pub fn file_request(&self) -> Option<files::Request> {
        self.tree()?.file_request()
    }

    pub fn loading(&self) -> bool {
        self.reading.is_some() || self.sorting.is_some()
    }

    pub fn read_files(&mut self, task: Task<()>) {
        self.reading = Some(task);
    }

    pub fn accept_files(
        &mut self,
        expected: files::Scope,
        reply: Result<Vec<files::File>, files::Failure>,
    ) -> bool {
        let Some(tree) = self.tree.as_mut() else {
            return false;
        };
        let scope = Node(expected.target_index as usize, expected.folder_id as usize);
        if tree.result.request_id != expected.request_id
            || tree.scope != Some(scope)
            || self.reading.is_none()
        {
            return false;
        }
        self.reading = None;
        match reply {
            Ok(entries) => tree.files = entries.into(),
            Err(reason) => tree.failure = Some(reason),
        }
        true
    }

    pub fn single_result(&self) -> Option<&FolderSize> {
        let tree = self.tree()?;
        tree.scope.map(|id| tree.size(id))
    }

    pub fn waiting(&self) -> bool {
        matches!(self.state, State::Waiting)
    }

    pub fn progress(&self) -> Option<&Progress> {
        match &self.state {
            State::Running { progress, .. } => Some(progress),
            _ => None,
        }
    }

    pub fn running(&self) -> bool {
        self.progress().is_some()
    }

    pub fn stopped(&self) -> bool {
        matches!(self.state, State::Interrupted(Interruption::Stopped))
    }

    pub fn failed(&self) -> bool {
        matches!(self.state, State::Interrupted(Interruption::Failed))
    }

    // A tab knows its target before its first report or restored tree exists.
    pub fn single_target(targets: &[ItemTarget]) -> Option<PathBuf> {
        let [target] = targets else { return None };
        platform::decode(target.path.as_ref()?).map(PathBuf::from)
    }

    pub fn prepare(targets: &[ItemTarget]) -> Option<Vec<Report>> {
        if targets.is_empty() {
            return None;
        }
        targets
            .iter()
            .map(|t| {
                let path = t.path.as_ref().and_then(platform::decode)?;
                Some(Report {
                    path: path.into(),
                    result: None,
                })
            })
            .collect()
    }

    // Labels are available even if the index isn't ready yet.
    pub fn restore(&mut self, targets: &[ItemTarget]) {
        if self.waiting() && self.reports.is_empty() {
            self.reports = Self::prepare(targets).unwrap_or_default();
        }
    }

    pub fn restored_tree(restored: crate::index::analysis::usage::Restored) -> Option<Breakdown> {
        if !restored.result.valid() {
            return None;
        }
        let mut tree = Breakdown::new(restored.result);
        tree.files = restored.files.into();
        Some(tree)
    }

    pub fn accept_restored(&mut self, tree: Breakdown) -> bool {
        if !self.waiting() || self.reports.len() != tree.result.roots.len() {
            return false;
        }
        self.request_id = tree.result.request_id;
        for (report, root) in self.reports.iter_mut().zip(&tree.result.roots) {
            report.result = Some(Ok(root.nodes[0].size.clone().unwrap()));
        }
        self.finish(Ok(tree));
        true
    }

    pub fn begin(&mut self, request: &AnalyzeFolders, reports: Vec<Report>, task: Task<()>) {
        self.observer = None;
        self.request_id = request.request_id;
        self.tree.get_or_insert_with(|| Breakdown::start(request));
        self.reports = reports;
        self.state = State::Running {
            _task: task,
            progress: Progress::default(),
        };
    }

    pub fn accept(&mut self, update: ScanUpdate) -> (Option<FolderSizes>, bool) {
        let State::Running { progress, .. } = &mut self.state else {
            return (None, false);
        };
        // A rescan leaves the previous complete observation interactive.
        let live = self.tree.as_mut().filter(|tree| tree.live());
        let target = progress.completed;
        let changes = match update {
            ScanUpdate::Visited(visited, sizes, preview) => {
                progress.work = progress
                    .work
                    .saturating_add(visited.saturating_sub(progress.visited));
                progress.visited = progress.visited.max(visited);
                let changed = preview.is_some_and(|batch| {
                    progress.bytes = batch.observed.map(|total| total.logical_bytes);
                    live.is_some_and(|tree| tree.update(target, batch).is_some())
                });
                (sizes, changed)
            }
            ScanUpdate::Report(result) => {
                let changed = if let (Some(tree), Ok(size)) = (live, &result) {
                    tree.report(target, size);
                    true
                } else {
                    false
                };
                self.reports[target].result = Some(result);
                progress.work = progress.work.saturating_add(1);
                progress.visited = 0;
                progress.completed += 1;
                progress.bytes = None;
                (None, changed)
            }
        };
        if let Some(observer) = &self.observer {
            // A slow observer only needs the newest measurement. It must never
            // block rendering or displace the separate terminal result.
            let _ = observer.progress.force_send(*progress);
        }
        changes
    }

    pub fn finish(&mut self, result: Result<Breakdown, Interruption>) {
        let completion = result
            .as_ref()
            .map(|_| self.reports.len())
            .map_err(|error| *error);
        let live = self.tree().is_some_and(Breakdown::live);
        if live && result.is_err() {
            self.tree = None;
            self.sorting = None;
            self.clear_selection();
        }
        self.state = match result {
            Ok(mut tree) => {
                self.reading = None;
                self.sorting = None;
                if let Some(previous) = &self.tree {
                    tree.resume(previous);
                }
                self.tree = Some(tree);
                if !live {
                    self.tree_focus = self.compact_tree;
                    self.tree_scroll = Default::default();
                    self.list_scroll = Default::default();
                    self.reveal_scope();
                }
                State::Finished
            }
            Err(Interruption::Failed) => {
                for report in &mut self.reports {
                    report.result.get_or_insert(Err(DirectoryError::Io));
                }
                State::Interrupted(Interruption::Failed)
            }
            Err(Interruption::Stopped) => State::Interrupted(Interruption::Stopped),
        };
        self.reports.sort_by_key(|item| {
            std::cmp::Reverse(
                item.result
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .and_then(|f| f.subtree)
                    .map(|sum| sum.logical_bytes),
            )
        });
        if let Some(observer) = self.observer.take() {
            let _ = observer.completion.try_send(completion);
        }
    }

    // The request owns its uncommitted roots. A failed target still allows
    // later reports and size hints, but only a full set can replace the tree.
    pub async fn collect(
        request: AnalyzeFolders,
        events: Result<async_channel::Receiver<FolderAnalysisEvent>, DirectoryError>,
        executor: BackgroundExecutor,
        mut publish: impl FnMut(ScanUpdate) -> bool,
    ) -> Result<Breakdown, Interruption> {
        let events = events.map_err(|_| Interruption::Failed)?;
        let started_unix_ms = chrono::Utc::now().timestamp_millis();
        let mut roots = Some(Vec::with_capacity(request.folders.len()));
        for (index, target) in request.folders.iter().enumerate() {
            let result = loop {
                let event = events.recv().await.map_err(|_| Interruption::Failed)?;
                if event.request_id != request.request_id || event.target_index as usize != index {
                    continue;
                }
                match event.update {
                    Some(Update::Progress(batch)) => {
                        let sizes = if batch.measurements.is_empty() {
                            None
                        } else {
                            Some(
                                executor
                                    .spawn(async move {
                                        FolderSizes::from_measurements(batch.measurements)
                                    })
                                    .await,
                            )
                        };
                        if !publish(ScanUpdate::Visited(batch.visited, sizes, batch.preview)) {
                            return Err(Interruption::Stopped);
                        }
                    }
                    Some(Update::Cancelled(_)) => return Err(Interruption::Stopped),
                    Some(Update::Tree(root)) if root.target.as_ref() == Some(target) => {
                        // Check every node off the UI thread before exposing even the root.
                        break executor
                            .spawn(async move {
                                root.valid_tree().then_some(root).ok_or(DirectoryError::Io)
                            })
                            .await;
                    }
                    Some(Update::Failed(reason)) => {
                        break Err(DirectoryError::known(reason).unwrap_or(DirectoryError::Io));
                    }
                    _ => break Err(DirectoryError::Io),
                }
            };
            let summary = match result {
                Ok(root) => {
                    let size = root.nodes[0].size.clone().unwrap();
                    if let Some(roots) = &mut roots {
                        roots.push(root);
                    }
                    Ok(size)
                }
                Err(error) => {
                    // Only summaries can still be used. Release the staged trees.
                    roots = None;
                    Err(error)
                }
            };
            if !publish(ScanUpdate::Report(summary)) {
                return Err(Interruption::Stopped);
            }
        }
        let roots = roots.ok_or(Interruption::Failed)?;
        Ok(executor
            .spawn(async move {
                Breakdown::new(AnalysisResult {
                    request_id: request.request_id,
                    started_unix_ms,
                    finished_unix_ms: chrono::Utc::now().timestamp_millis().max(started_unix_ms),
                    roots,
                })
            })
            .await)
    }
}
