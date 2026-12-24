//! Replay only branches found in the current tree. Never enumerate a path
//! taken directly from the saved file or expand the same folder in another root.
use super::*;
use drift_core::v1::ExpandedBranch;

impl FolderTree {
    // A registered folder can sit below several group headers. Its own
    // filesystem children must never be treated as additional roots.
    pub(super) fn folder_roots(&self) -> impl Iterator<Item = &TreeItem> {
        let mut stack: Vec<_> = self
            .roots
            .iter()
            .chain(&self.locations.covered)
            .rev()
            .collect();
        std::iter::from_fn(move || {
            while let Some(item) = stack.pop() {
                if self.paths.contains_key(&item.id) {
                    return Some(item);
                }
                stack.extend(item.children.iter().rev());
            }
            None
        })
    }

    pub(crate) fn saved_branches(&self) -> Vec<ExpandedBranch> {
        self.folder_roots()
            .filter(|r| r.is_expanded())
            .filter_map(|root| {
                let mut branch = ExpandedBranch {
                    root: Some(platform::encode(self.paths.get(&root.id)?.as_os_str())),
                    descendants: Vec::new(),
                    shortcut_id: self.branch_id(&root.id).unwrap_or_default(),
                };
                let mut stack = vec![root];
                while let Some(item) = stack.pop() {
                    if let Some(pending) = self.restoring.get(&item.id) {
                        branch
                            .descendants
                            .extend(pending.iter().map(|p| platform::encode(p.as_os_str())));
                    }
                    for child in item.children.iter().filter(|c| c.is_expanded()) {
                        if let Some(path) = self.paths.get(&child.id) {
                            branch.descendants.push(platform::encode(path.as_os_str()));
                            stack.push(child);
                        }
                    }
                }
                Some(branch)
            })
            .collect()
    }

    pub(super) fn resume_children(
        &mut self,
        id: &SharedString,
        host: &Host,
        cx: &mut Context<Explorer>,
    ) {
        let Some(paths) = self.restoring.remove(id) else {
            return;
        };
        let Some(parent) =
            find(&mut self.roots, id).or_else(|| find(&mut self.locations.covered, id))
        else {
            return;
        };
        // A provider may spell a promoted root differently from its original
        // registration. Match against enumerated children using the same keys
        // as promotion, and always expand the child's actual tree ID.
        let wanted: HashMap<_, _> = paths
            .into_iter()
            .map(|p| (platform::path_key(&p), p))
            .collect();
        let next: Vec<_> = parent
            .children
            .iter()
            .filter_map(|child| {
                let path = self.paths.get(&child.id)?;
                let key = platform::path_key(path);
                (wanted.contains_key(&key) && !child.is_expanded()).then(|| (child.id.clone(), key))
            })
            .collect();
        for (id, key) in next {
            let rest: Vec<_> = wanted
                .iter()
                .filter(|(p, _)| p.len() > key.len() && p.starts_with(&key))
                .map(|(_, path)| path.clone())
                .collect();
            if !rest.is_empty() {
                self.restoring.insert(id.clone(), rest);
            }
            self.expand(id, host, cx);
        }
    }

    pub(crate) fn resume_branches(
        &mut self,
        branches: &[ExpandedBranch],
        host: &Host,
        cx: &mut Context<Explorer>,
    ) {
        for branch in branches {
            let Some(root) = branch.root.as_ref().and_then(platform::decode) else {
                continue;
            };
            let key = platform::path_key(Path::new(&root));
            if key.is_empty() {
                continue;
            }
            let Some(item) = self.folder_roots().find(|item| {
                (branch.shortcut_id == 0 || self.branch_id(&item.id) == Some(branch.shortcut_id))
                    && !item.is_expanded()
                    && platform::path_key(&self.paths[&item.id]) == key
            }) else {
                continue;
            };
            let id = item.id.clone();
            let paths: Vec<_> = branch
                .descendants
                .iter()
                .filter_map(platform::decode)
                .map(PathBuf::from)
                .collect();
            if !paths.is_empty() {
                self.restoring.insert(id.clone(), paths);
            }
            self.expand(id, host, cx);
        }
    }
}
