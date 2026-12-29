//! Pack sibling names together for scanning. Looking up one full metadata
//! record per name would scatter the reads across the entire working set.
//! A directory membership change invalidates just that directory.
use super::{Engine, Id, text};
use crate::store::Folder;
use drift_core::v1::{IndexedEntry, ItemKind, SearchError};

struct Name {
    id: Id,
    len: u32,
    kind: ItemKind,
}

pub(crate) struct Names {
    entries: Vec<Name>,
    text: String,
}

#[derive(Clone, Copy)]
pub(super) enum Row<'a> {
    Full(&'a IndexedEntry),
    Name {
        source: &'a Engine,
        id: Id,
        parent: Id,
        kind: ItemKind,
    },
}

impl<'a> Row<'a> {
    pub fn entry(self) -> &'a IndexedEntry {
        match self {
            Self::Full(e) => e,
            Self::Name { source, id, .. } => &source.store.entries[&id],
        }
    }

    pub fn id(self) -> Id {
        match self {
            Self::Full(e) => e.id,
            Self::Name { id, .. } => id,
        }
    }

    pub fn parent_id(self) -> Id {
        match self {
            Self::Full(e) => e.parent_id,
            Self::Name { parent, .. } => parent,
        }
    }

    pub fn kind(self) -> ItemKind {
        match self {
            Self::Full(e) => e.kind(),
            Self::Name { kind, .. } => kind,
        }
    }
}

impl Engine {
    fn names<'a>(&self, folder: &'a Folder) -> &'a Names {
        folder.names.get_or_init(|| {
            let mut entries = Vec::with_capacity(folder.children.len() + folder.files.len());
            let mut data = String::new();
            for id in folder.members() {
                let e = &self.store.entries[&id];
                let name = text(e.name.as_ref().unwrap());
                entries.push(Name {
                    id,
                    kind: e.kind(),
                    len: name.len() as u32,
                });
                data.push_str(&name);
            }
            data.shrink_to_fit();
            Box::new(Names {
                entries,
                text: data,
            })
        })
    }

    /// Prepare only scopes registered for repeated searches, never ad hoc
    /// analysis. The cache is derived and is not written to checkpoints.
    pub fn prepare_search(&self, active: impl Fn() -> bool) {
        for folder in self.store.folders.values() {
            if !active() {
                break;
            }
            if !folder.files.is_empty() || !folder.children.is_empty() {
                self.names(folder);
            }
        }
    }

    pub(super) fn visit_names<'a>(
        &'a self,
        path: Option<&str>,
        active: &impl Fn() -> bool,
        mut inspect: impl FnMut(Row<'a>, &str, &str, &str) -> Result<(), SearchError>,
    ) -> Result<(), SearchError> {
        let mut seen = 0_usize;
        let mut full = String::new();
        for (&parent, folder) in &self.store.folders {
            if folder.files.is_empty() && folder.children.is_empty() {
                continue;
            }
            if let Some(root) = path {
                self.parent_path(root, parent, &mut full);
            }
            let base = full.len();
            let names = self.names(folder);
            let mut text = names.text.as_str();
            for entry in &names.entries {
                if seen.is_multiple_of(1024) && !active() {
                    return Err(SearchError::Expired);
                }
                seen += 1;
                let (name, rest) = text.split_at(entry.len as usize);
                text = rest;
                let row = Row::Name {
                    source: self,
                    parent,
                    id: entry.id,
                    kind: entry.kind,
                };
                if path.is_some() {
                    full.truncate(base);
                    full.push('\\');
                    full.push_str(name);
                }
                inspect(row, name, &full[..base], &full)?;
            }
        }
        Ok(())
    }
}
