//! The tab owns the current in-memory tree and all interaction state.
use super::{Column, Sort};
use crate::{localization::Message, platform};
use drift_core::v1::{AnalysisResult, DirectoryError, FolderSize, ItemTarget};
use gpui_kit::Task;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

pub(crate) struct Report {
    pub path: PathBuf,
    pub result: Option<Result<FolderSize, DirectoryError>>,
}

#[derive(Default)]
pub(crate) struct Analysis {
    pub request_id: u64,
    pub reports: Vec<Report>,
    pub visited: u64,
    pub completed: usize,
    pub tree: Option<Breakdown>,
    pub error: Option<Message>,
    pub stopped: bool,
    pub task: Option<Task<()>>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Node(pub usize, pub usize);

#[derive(Clone, Copy)]
pub(crate) struct UsageRow {
    pub node: Node,
    pub depth: usize,
    pub direct: bool,
}

// Only row references and interaction state belong to the view. A
// measurement never acquires paths for synthetic file rows or a live watcher.
pub(crate) struct Breakdown {
    pub result: AnalysisResult,
    children: HashMap<Node, Vec<Node>>,
    pub scope: Option<Node>,
    pub expanded: HashSet<Node>,
    pub selected: Option<Node>,
    pub rows: Vec<UsageRow>,
    pub sort: Sort,
    sorted: HashSet<Node>,
}

impl Breakdown {
    pub fn new(result: AnalysisResult) -> Self {
        let mut children = HashMap::<Node, Vec<Node>>::new();
        for (i, root) in result.roots.iter().enumerate() {
            for (id, n) in root.nodes.iter().enumerate().skip(1) {
                children
                    .entry(Node(i, n.parent_id as usize))
                    .or_default()
                    .push(Node(i, id));
            }
        }
        let scope = (result.roots.len() == 1).then_some(Node(0, 0));
        let mut view = Self {
            result,
            children,
            scope,
            expanded: Default::default(),
            selected: None,
            rows: vec![],
            sort: Sort {
                column: Column::Size,
                descending: true,
                ..Default::default()
            },
            sorted: HashSet::new(),
        };
        view.rebuild();
        view
    }

    pub fn toggle_sort(&mut self, column: Column) {
        self.sort.toggle(column);
        self.sorted.clear();
        self.rebuild();
    }

    // Sort only expanded siblings. An unseen subtree does not contribute
    // sorting work when the user clicks a header.
    fn order(result: &AnalysisResult, sort: Sort, nodes: &mut [Node]) {
        let size = |id: Node| result.roots[id.0].nodes[id.1].size.as_ref().unwrap();
        if sort.column == Column::Size {
            nodes.sort_unstable_by_key(|&id| {
                let bytes = size(id).subtree.unwrap().logical_bytes;
                (if sort.descending { !bytes } else { bytes }, id.0, id.1)
            });
        } else {
            let mut names: Vec<_> = nodes
                .iter()
                .map(|&id| {
                    let label = size(id)
                        .name
                        .as_ref()
                        .and_then(platform::decode)
                        .unwrap_or_else(|| {
                            let root = result.roots[id.0].target.as_ref().unwrap();
                            let path = platform::decode(root.path.as_ref().unwrap()).unwrap();
                            platform::folder_name(std::path::Path::new(&path)).to_owned()
                        });
                    (id, label.to_string_lossy().to_lowercase(), label)
                })
                .collect();
            names.sort_by(|a, b| natord::compare(&a.1, &b.1).then_with(|| a.2.cmp(&b.2)));
            if sort.descending {
                names.reverse();
            }
            for (dst, (src, _, _)) in nodes.iter_mut().zip(names) {
                *dst = src;
            }
        }
    }

    pub fn size(&self, id: Node) -> &FolderSize {
        self.result.roots[id.0].nodes[id.1].size.as_ref().unwrap()
    }

    pub fn path(&self, mut id: Node) -> PathBuf {
        let root = &self.result.roots[id.0];
        let mut path = PathBuf::from(
            platform::decode(root.target.as_ref().unwrap().path.as_ref().unwrap()).unwrap(),
        );
        let mut tail = vec![];
        while id.1 != 0 {
            tail.push(platform::decode(self.size(id).name.as_ref().unwrap()).unwrap());
            id.1 = root.nodes[id.1].parent_id as usize;
        }
        path.extend(tail.into_iter().rev());
        path
    }

    pub fn can_expand(&self, id: Node) -> bool {
        self.children.contains_key(&id) || self.size(id).direct.unwrap().files > 0
    }

    pub fn up(&mut self) {
        if let Some(id) = self.scope {
            if id.1 != 0 {
                self.scope = Some(Node(
                    id.0,
                    self.result.roots[id.0].nodes[id.1].parent_id as usize,
                ));
            } else if self.result.roots.len() > 1 {
                self.scope = None;
            }
            self.selected = None;
            self.rebuild();
        }
    }

    pub fn narrow(&mut self, id: Node) {
        self.scope = Some(id);
        self.selected = None;
        self.rebuild();
    }

    pub fn toggle(&mut self, id: Node) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.rebuild();
        if self
            .selected
            .is_some_and(|s| !self.rows.iter().any(|r| r.node == s && !r.direct))
        {
            self.selected = Some(id);
        }
    }

    fn append_children(&mut self, node: Node, depth: usize, stack: &mut Vec<UsageRow>) {
        if self.size(node).direct.unwrap().files > 0 {
            stack.push(UsageRow {
                node,
                depth,
                direct: true,
            });
        }
        if let Some(nodes) = self.children.get_mut(&node) {
            if self.sorted.insert(node) {
                Self::order(&self.result, self.sort, nodes);
            }
            stack.extend(nodes.iter().rev().map(|&node| UsageRow {
                node,
                depth,
                direct: false,
            }));
        }
    }

    fn rebuild(&mut self) {
        let mut stack = Vec::new();
        if let Some(scope) = self.scope {
            self.append_children(scope, 0, &mut stack);
        } else {
            let mut roots: Vec<_> = (0..self.result.roots.len()).map(|i| Node(i, 0)).collect();
            Self::order(&self.result, self.sort, &mut roots);
            stack.extend(roots.into_iter().rev().map(|node| UsageRow {
                node,
                depth: 0,
                direct: false,
            }));
        }
        self.rows.clear();
        while let Some(row) = stack.pop() {
            if !row.direct && self.expanded.contains(&row.node) {
                self.append_children(row.node, row.depth + 1, &mut stack);
            }
            self.rows.push(row);
        }
    }
}

pub(crate) fn reports(targets: &[ItemTarget]) -> Vec<Report> {
    targets
        .iter()
        .filter_map(|t| {
            let path = t.path.as_ref().and_then(platform::decode)?;
            Some(Report {
                path: path.into(),
                result: None,
            })
        })
        .collect()
}

impl Analysis {
    pub fn single_result(&self) -> Option<&FolderSize> {
        let tree = self.tree.as_ref()?;
        tree.scope.map(|id| tree.size(id))
    }

    pub fn waiting(&self) -> bool {
        self.request_id == 0
    }

    pub fn running(&self) -> bool {
        self.task.is_some()
    }

    pub fn finish(&mut self) {
        self.task = None;
        if !self.stopped {
            for item in &mut self.reports[self.completed..] {
                item.result = Some(Err(DirectoryError::Io));
            }
        }
        self.reports.sort_by_key(|item| {
            std::cmp::Reverse(
                item.result
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .and_then(|f| f.subtree)
                    .map(|sum| sum.logical_bytes),
            )
        });
    }
}
