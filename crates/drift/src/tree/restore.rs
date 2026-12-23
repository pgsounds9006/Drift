//! Replay only branches found in the current tree. Never enumerate a path
//! taken directly from the saved file or expand the same folder in another root.
use super::*;
use drift_core::v1::ExpandedBranch;

impl FolderTree {
    pub(crate) fn saved_branches(&self) -> Vec<ExpandedBranch> {
        self.roots
            .iter()
            .filter(|r| r.is_expanded())
            .filter_map(|root| {
                let mut branch = ExpandedBranch {
                    root: Some(platform::encode(self.paths.get(&root.id)?.as_os_str())),
                    descendants: Vec::new(),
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
        let Some(parent) = find(&mut self.roots, id) else {
            return;
        };
        let wanted: HashSet<_> = paths.iter().collect();
        let next: Vec<_> = parent
            .children
            .iter()
            .filter_map(|child| {
                let path = self.paths.get(&child.id)?;
                (wanted.contains(path) && !child.is_expanded())
                    .then(|| (child.id.clone(), path.clone()))
            })
            .collect();
        for (id, path) in next {
            let rest: Vec<_> = paths
                .iter()
                .filter(|p| **p != path && p.starts_with(&path))
                .cloned()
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
            let Some(item) = self.roots.iter().find(|item| {
                self.paths.get(&item.id).map(PathBuf::as_path) == Some(Path::new(&root))
                    && !item.is_expanded()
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
