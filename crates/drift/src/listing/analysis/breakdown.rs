//! A folder outline and a one-level comparison over the same observation.
//! Expanding the outline never changes the comparison or starts a file read.
use crate::{
    index::analysis::files,
    listing::{self, Row, Rows, SizeStatus, Sort},
    platform,
};
use drift_core::v1::{
    AnalysisNode, AnalysisPreview, AnalysisResult, AnalysisRoot, AnalyzeFolders, DirectoryEntry,
    FolderSize, IndexOmission,
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub(crate) struct Node(pub usize, pub usize);

#[derive(Clone, Copy)]
pub(crate) struct Branch {
    pub node: Node,
    pub depth: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Entry {
    Folder(Node),
    File(usize),
    Direct,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Metric {
    Name,
    Bytes,
    Files,
}

// The view may already contain discovered paths while the scan is still
// open. Only a checked AnalysisResult supplies a completion time.
#[derive(Clone)]
pub(crate) struct Observation {
    pub request_id: u64,
    pub roots: Vec<AnalysisRoot>,
    pub finished_unix_ms: Option<i64>,
}

pub(crate) struct Breakdown {
    pub result: Arc<Observation>,
    roots: Vec<Node>,
    children: HashMap<Node, Vec<Node>>,
    ordered: HashSet<Node>,
    pub branches: Vec<Branch>,
    pub expanded: HashSet<Node>,
    pub scope: Option<Node>,
    pub selected: Option<Entry>,
    pub rows: Vec<Entry>,
    pub files: Arc<Vec<files::File>>,
    pub failure: Option<files::Failure>,
    pub metric: Metric,
    pub descending: bool,
}

fn size(result: &Observation, id: Node) -> &FolderSize {
    result.roots[id.0].nodes[id.1].size.as_ref().unwrap()
}

fn bytes(size: &FolderSize) -> Option<u64> {
    let bytes = size.subtree?.logical_bytes;
    match &size.coverage {
        Some(c) => SizeStatus::from(c).amount(bytes),
        None => (bytes != 0).then_some(bytes),
    }
}

impl Breakdown {
    pub(super) fn new(result: AnalysisResult) -> Self {
        Self::from_observation(Observation {
            request_id: result.request_id,
            roots: result.roots,
            finished_unix_ms: Some(result.finished_unix_ms),
        })
    }

    pub(super) fn start(request: &AnalyzeFolders) -> Self {
        let roots = request
            .folders
            .iter()
            .map(|target| AnalysisRoot {
                target: Some(target.clone()),
                nodes: vec![AnalysisNode {
                    size: Some(FolderSize::default()),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect();
        let mut tree = Self::from_observation(Observation {
            request_id: request.request_id,
            roots,
            finished_unix_ms: None,
        });
        tree.rows = tree.order().sorted();
        tree
    }

    pub fn live(&self) -> bool {
        self.result.finished_unix_ms.is_none()
    }

    fn from_observation(result: Observation) -> Self {
        let mut children = HashMap::<Node, Vec<Node>>::new();
        let mut roots = Vec::new();
        for (i, root) in result.roots.iter().enumerate() {
            roots.push(Node(i, 0));
            for (id, n) in root.nodes.iter().enumerate().skip(1) {
                children
                    .entry(Node(i, n.parent_id as usize))
                    .or_default()
                    .push(Node(i, id));
            }
        }
        let scope = (roots.len() == 1).then_some(Node(0, 0));
        Self::order_branches(&result, &mut roots);
        let mut view = Self {
            result: Arc::new(result),
            roots,
            children,
            ordered: HashSet::new(),
            branches: Vec::new(),
            expanded: scope.into_iter().collect(),
            scope,
            selected: None,
            rows: Vec::new(),
            files: Default::default(),
            failure: None,
            metric: Metric::Bytes,
            descending: true,
        };
        view.rebuild_tree();
        view
    }

    // All changes are replacements. Validate a batch before exposing any
    // of its paths. In particular, never accept a path as a child name.
    pub(super) fn update(&mut self, target: usize, batch: AnalysisPreview) -> Option<()> {
        let (total, direct) = (batch.observed?, batch.direct?);
        if direct.files > total.files || direct.logical_bytes > total.logical_bytes {
            return None;
        }
        let mut next = self.result.roots.get(target)?.nodes.len();
        let mut last = 0;
        for row in &batch.branches {
            let id = usize::try_from(row.folder_id).ok()?;
            let observed = row.observed?;
            if id <= last
                || id > next
                || row.parent_id >= row.folder_id
                || observed.logical_bytes > total.logical_bytes
                || observed.files > total.files
            {
                return None;
            }
            if id == next {
                let name = platform::decode(row.name.as_ref()?)?;
                if Path::new(&name).file_name() != Some(name.as_os_str()) {
                    return None;
                }
                next += 1;
            } else if self.result.roots[target].nodes[id].parent_id != row.parent_id {
                return None;
            }
            last = id;
        }
        let nodes = &mut Arc::make_mut(&mut self.result).roots[target].nodes;
        let root = nodes[0].size.as_mut()?;
        root.direct = Some(direct);
        root.subtree = Some(total);
        for row in batch.branches {
            let id = row.folder_id as usize;
            let parent = Node(target, row.parent_id as usize);
            if id == nodes.len() {
                self.children
                    .entry(parent)
                    .or_default()
                    .push(Node(target, id));
                nodes.push(AnalysisNode {
                    parent_id: row.parent_id,
                    size: Some(FolderSize {
                        folder_id: row.folder_id,
                        name: row.name,
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            }
            let size = nodes[id].size.as_mut()?;
            size.subtree = row.observed;
            size.direct = row.direct.or(size.direct);
            size.coverage = row.coverage;
            self.ordered.remove(&parent);
        }
        self.refresh_outline();
        Some(())
    }

    pub(super) fn report(&mut self, target: usize, size: &FolderSize) {
        Arc::make_mut(&mut self.result).roots[target].nodes[0].size = Some(size.clone());
        self.refresh_outline();
    }

    fn refresh_outline(&mut self) {
        Self::order_branches(&self.result, &mut self.roots);
        self.rebuild_tree();
    }

    // Node numbers are local to one scan. Walk names within the same target
    // and stop at the closest remaining ancestor if the old path disappeared.
    pub(super) fn resume(&mut self, previous: &Self) {
        self.metric = previous.metric;
        self.descending = previous.descending;
        if previous.live() {
            // Track by native path even if the final result numbers nodes differently.
            let lookup = |id: Node| self.resolve_in(Node(id.0, 0), &previous.path(id));
            let expanded = previous
                .expanded
                .iter()
                .copied()
                .filter_map(lookup)
                .collect();
            let scope = previous.scope.and_then(lookup).or(self.scope);
            let selected = match previous.selected {
                Some(Entry::Folder(id)) => lookup(id)
                    .filter(|&id| self.parent(id) == scope)
                    .map(Entry::Folder),
                Some(Entry::Direct) if scope.is_some() => Some(Entry::Direct),
                _ => None,
            };
            self.scope = scope;
            self.selected = selected;
            self.expanded = expanded;
            self.rebuild_tree();
            return;
        }
        if let Some(mut id) = previous.scope {
            let mut names = Vec::new();
            while let Some(parent) = previous.parent(id) {
                names.push(&previous.size(id).name);
                id = parent;
            }
            let mut current = id;
            for name in names.into_iter().rev() {
                let Some(&child) = self
                    .children
                    .get(&current)
                    .and_then(|nodes| nodes.iter().find(|&&node| &self.size(node).name == name))
                else {
                    break;
                };
                current = child;
            }
            self.navigate(Some(current), true);
        }
    }

    pub fn size(&self, id: Node) -> &FolderSize {
        size(&self.result, id)
    }

    pub fn parent(&self, id: Node) -> Option<Node> {
        (id.1 != 0).then(|| Node(id.0, self.result.roots[id.0].nodes[id.1].parent_id as usize))
    }

    pub fn can_go_up(&self) -> bool {
        self.scope
            .is_some_and(|id| id.1 != 0 || self.roots.len() > 1)
    }

    pub fn path(&self, mut id: Node) -> PathBuf {
        let root = &self.result.roots[id.0];
        let mut path = PathBuf::from(
            platform::decode(root.target.as_ref().unwrap().path.as_ref().unwrap()).unwrap(),
        );
        let mut tail = vec![];
        while let Some(parent) = self.parent(id) {
            tail.push(self.name(id));
            id = parent;
        }
        path.extend(tail.into_iter().rev());
        path
    }

    pub fn name(&self, id: Node) -> OsString {
        name(&self.result, id)
    }

    pub fn contains_ancestor(&self, path: &Path) -> bool {
        self.scope
            .is_some_and(|id| path.starts_with(self.path(Node(id.0, 0))))
    }

    // Stay in the current root for overlapping selections. Never probe the
    // source to resolve an address that is absent from this observation.
    pub fn resolve(&self, path: &Path) -> Option<Node> {
        let current = self.scope.map(|id| Node(id.0, 0));
        current
            .into_iter()
            .chain(self.roots.iter().copied().filter(|id| Some(*id) != current))
            .find_map(|root| self.resolve_in(root, path))
    }

    fn resolve_in(&self, root: Node, path: &Path) -> Option<Node> {
        let mut parts = path.components();
        for base in self.path(root).components() {
            if !platform::same_component(base.as_os_str(), parts.next()?.as_os_str()) {
                return None;
            }
        }
        let mut node = root;
        for part in parts {
            let name = part.as_os_str();
            let children = self.children.get(&node)?;
            node = children
                .iter()
                .copied()
                .find(|&id| self.name(id) == name)
                .or_else(|| {
                    children
                        .iter()
                        .copied()
                        .find(|&id| platform::same_component(&self.name(id), name))
                })?;
        }
        Some(node)
    }

    pub fn folder_choices(&self, parent: &Path) -> Rows {
        let children = self.resolve(parent).and_then(|id| self.children.get(&id));
        let rows = children
            .into_iter()
            .flatten()
            .map(|&id| {
                Arc::new(Row::new(
                    self.name(id),
                    DirectoryEntry {
                        ordinal: id.1 as u64,
                        directory: true,
                        ..Default::default()
                    },
                ))
            })
            .collect();
        listing::sorted(Arc::new(rows), Sort::default())
    }

    pub fn can_expand(&self, id: Node) -> bool {
        self.children.contains_key(&id)
    }

    pub fn toggle(&mut self, id: Node) {
        if self.can_expand(id) {
            if !self.expanded.remove(&id) {
                self.expanded.insert(id);
            }
            self.rebuild_tree();
        }
    }

    // Only the ancestors need revealing when entering a folder via the list.
    pub fn navigate(&mut self, scope: Option<Node>, expand: bool) -> bool {
        if self.scope == scope {
            return false;
        }
        let previous = self.scope;
        self.scope = scope;
        let mut ancestor = scope;
        let mut changed = false;
        while let Some(id) = ancestor {
            if (expand || Some(id) != scope) && self.can_expand(id) {
                changed |= self.expanded.insert(id);
            }
            ancestor = self.parent(id);
        }
        if changed {
            self.rebuild_tree();
        }
        self.selected = previous
            .filter(|&id| self.parent(id) == scope)
            .map(Entry::Folder);
        self.files = Default::default();
        self.failure = None;
        self.rows.clear();
        true
    }

    fn order_branches(result: &Observation, nodes: &mut [Node]) {
        nodes.sort_unstable_by_key(|&id| (std::cmp::Reverse(bytes(size(result, id))), id));
    }

    fn rebuild_tree(&mut self) {
        let mut stack: Vec<_> = self
            .roots
            .iter()
            .rev()
            .map(|&node| Branch { node, depth: 0 })
            .collect();
        self.branches.clear();
        while let Some(branch) = stack.pop() {
            self.branches.push(branch);
            if self.expanded.contains(&branch.node)
                && let Some(nodes) = self.children.get_mut(&branch.node)
            {
                if self.ordered.insert(branch.node) {
                    Self::order_branches(&self.result, nodes);
                }
                stack.extend(nodes.iter().rev().map(|&node| Branch {
                    node,
                    depth: branch.depth + 1,
                }));
            }
        }
    }

    pub(super) fn file_request(&self) -> Option<files::Request> {
        let id = self.scope?;
        let root = &self.result.roots[id.0];
        let object = &root.nodes[id.1].directory_object_id;
        let totals = self.size(id).direct?;
        if totals.files == 0 || object.is_empty() {
            return None;
        }
        Some(files::Request {
            path: self.path(id),
            object: object.clone(),
            revision: root.revision.clone(),
            totals,
        })
    }

    pub(super) fn accept_files(&mut self, reply: files::Reply) {
        match reply {
            Ok(files) => self.files = Arc::new(files),
            Err(error) => self.failure = Some(error),
        }
    }

    pub(super) fn order(&self) -> Order {
        let folders = match self.scope {
            Some(id) => self.children.get(&id).cloned().unwrap_or_default(),
            None => self.roots.clone(),
        };
        Order {
            result: self.result.clone(),
            scope: self.scope,
            folders,
            files: self.files.clone(),
            metric: self.metric,
            descending: self.descending,
        }
    }

    pub fn count(&self, item: Entry) -> Option<u64> {
        count(&self.result, self.scope, item)
    }

    // Overlapping roots, zero observations and saturated sums have no useful denominator.
    pub fn share(&self, item: Entry) -> Option<f64> {
        let folder = self.size(self.scope?);
        let total = folder.subtree?.logical_bytes;
        if total == 0
            || total == u64::MAX
            || folder
                .coverage
                .as_ref()
                .is_some_and(|c| c.omissions.contains(&(IndexOmission::Overflow as i32)))
        {
            return None;
        }
        Some(amount(&self.result, self.scope, &self.files, item)? as f64 / total as f64)
    }

    pub fn toggle_sort(&mut self, metric: Metric) {
        self.descending = if self.metric == metric {
            !self.descending
        } else {
            metric != Metric::Name
        };
        self.metric = metric;
    }
}

fn name(result: &Observation, id: Node) -> OsString {
    if id.1 == 0 {
        let path = platform::decode(
            result.roots[id.0]
                .target
                .as_ref()
                .unwrap()
                .path
                .as_ref()
                .unwrap(),
        )
        .unwrap();
        return platform::folder_name(std::path::Path::new(&path)).to_owned();
    }
    platform::decode(size(result, id).name.as_ref().unwrap()).unwrap()
}

fn amount(
    result: &Observation,
    scope: Option<Node>,
    files: &[files::File],
    item: Entry,
) -> Option<u64> {
    match item {
        Entry::Folder(id) => bytes(size(result, id)),
        Entry::File(i) => files[i].bytes,
        Entry::Direct => {
            let folder = size(result, scope?);
            let bytes = folder.direct?.logical_bytes;
            folder
                .coverage
                .as_ref()
                .map_or(Some(bytes), |c| SizeStatus::from(c).amount(bytes))
        }
    }
}

fn count(result: &Observation, scope: Option<Node>, item: Entry) -> Option<u64> {
    match item {
        Entry::Folder(id) => {
            let folder = size(result, id);
            let files = folder.subtree?.files;
            (files != 0 || bytes(folder).is_some()).then_some(files)
        }
        Entry::File(_) => None,
        Entry::Direct => size(result, scope?).direct.map(|t| t.files),
    }
}

// Only direct folder IDs are copied. A sort shares the observed tree and file records.
pub(crate) struct Order {
    result: Arc<Observation>,
    scope: Option<Node>,
    folders: Vec<Node>,
    files: Arc<Vec<files::File>>,
    metric: Metric,
    descending: bool,
}

impl Order {
    pub(super) fn len(&self) -> usize {
        self.folders.len() + self.files.len()
    }

    pub(crate) fn sorted(self) -> Vec<Entry> {
        let mut rows = Vec::with_capacity(self.len() + 1);
        rows.extend(self.folders.into_iter().map(Entry::Folder));
        if !self.files.is_empty() {
            rows.extend((0..self.files.len()).map(Entry::File));
        } else if self
            .scope
            .is_some_and(|id| size(&self.result, id).direct.is_some_and(|d| d.files > 0))
        {
            rows.push(Entry::Direct);
        }
        if self.metric == Metric::Name {
            let mut keys: Vec<_> = rows
                .iter()
                .map(|&item| {
                    let name = match item {
                        Entry::Folder(id) => std::borrow::Cow::Owned(name(&self.result, id)),
                        Entry::File(i) => {
                            std::borrow::Cow::Borrowed(self.files[i].name.as_os_str())
                        }
                        Entry::Direct => std::borrow::Cow::Borrowed(std::ffi::OsStr::new("")),
                    };
                    (name.to_string_lossy().to_lowercase(), name, item)
                })
                .collect();
            keys.sort_unstable_by(|a, b| {
                let order = natord::compare(&a.0, &b.0).then_with(|| a.1.cmp(&b.1));
                (a.2 == Entry::Direct)
                    .cmp(&(b.2 == Entry::Direct))
                    .then(if self.descending {
                        order.reverse()
                    } else {
                        order
                    })
            });
            for (dst, (_, _, item)) in rows.iter_mut().zip(keys) {
                *dst = item;
            }
        } else {
            rows.sort_unstable_by_key(|&item| {
                let value = if self.metric == Metric::Files {
                    count(&self.result, self.scope, item)
                } else {
                    amount(&self.result, self.scope, &self.files, item)
                };
                (
                    value.is_none(),
                    value.map(|v| if self.descending { !v } else { v }),
                    item,
                )
            });
        }
        rows
    }
}
