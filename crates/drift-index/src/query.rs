//! No paths are opened here. A result carries only the names needed to
//! materialize its own page. The host binds sources in the requested order.
mod duplicates;
mod expression;
pub(crate) mod names;
mod order;
use crate::{Engine, Id, NameFilter};
use drift_core::v1::{
    DirectoryError, Empty, FolderSize, FolderSizePage, FolderSizeResult, IndexMatches,
    IndexOmission, IndexedEntry, PathValue, ReadIndexFolderSize, SearchError, SearchIndexEntries,
    folder_size_result::Outcome,
    index_matches::{self, Match, Page},
    path_value::Representation,
    search_request::Order,
};
use expression::{Candidate, Expression};
use names::Row;
use order::{Hit, Ranked};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

impl Engine {
    pub fn size(&self, id: Id) -> Option<FolderSize> {
        self.store.folders.get(&id)?;
        let mut size = self.store.size(id, self.freshness);
        if id == 0 {
            size.coverage = self.snapshot().coverage;
        }
        Some(size)
    }

    pub fn folder_size(&self, request: &ReadIndexFolderSize) -> FolderSizeResult {
        let outcome = match &request.revision {
            None => Outcome::Failed(DirectoryError::UnsupportedLocation.into()),
            Some(rev) if !self.readable(rev) => Outcome::Expired(Empty {}),
            _ => self
                .size_page(request)
                .map(Outcome::Page)
                .unwrap_or_else(|e| Outcome::Failed(e.into())),
        };
        FolderSizeResult {
            revision: request.revision.clone(),
            request_id: request.request_id,
            offset: request.offset,
            outcome: Some(outcome),
        }
    }

    fn size_page(&self, request: &ReadIndexFolderSize) -> Result<FolderSizePage, DirectoryError> {
        let invalid = DirectoryError::UnsupportedLocation;
        if request.request_id == 0 || request.limit == 0 {
            return Err(invalid);
        }
        let id = request.folder_id;
        let folder = self
            .store
            .folders
            .get(&id)
            .ok_or(DirectoryError::NotFound)?;
        if folder
            .report
            .contains(&(IndexOmission::AccessDenied as i32))
        {
            return Err(DirectoryError::AccessDenied);
        }
        let rest = self
            .store
            .ordered(id)
            .get(usize::try_from(request.offset).map_err(|_| invalid)?..)
            .ok_or(invalid)?;
        Ok(FolderSizePage {
            observed_unix_ms: self.observed,
            folder: self.size(id),
            children: rest
                .iter()
                .take(request.limit as usize)
                .map(|&child| self.store.size(child, self.freshness))
                .collect(),
        })
    }

    fn parent_path(&self, root: &str, parent: Id, path: &mut String) {
        path.clear();
        path.push_str(root.trim_end_matches(['\\', '/']));
        for part in self.parents(parent) {
            path.push('\\');
            path.push_str(&text(part));
        }
    }

    fn parents(&self, mut id: Id) -> Vec<&PathValue> {
        let mut names = Vec::new();
        while id != 0 {
            let row = &self.store.entries[&id];
            names.push(row.name.as_ref().unwrap());
            id = row.parent_id;
        }
        names.reverse();
        names
    }
}

// Keep the original representation in tie breakers, including invalid Unicode.
fn key(value: &PathValue) -> (u8, &[u8]) {
    match value.representation.as_ref().unwrap() {
        Representation::Text(s) => (0, s.as_bytes()),
        Representation::Octets(bytes) => (1, bytes),
        Representation::UnitsLe(bytes) => (2, bytes),
    }
}

fn text(value: &PathValue) -> Cow<'_, str> {
    match value.representation.as_ref().unwrap() {
        Representation::Text(s) => Cow::Borrowed(s),
        Representation::Octets(bytes) => String::from_utf8_lossy(bytes),
        Representation::UnitsLe(bytes) => Cow::Owned(String::from_utf16_lossy(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )),
    }
}

/// The cached ranks own no borrowed rows. The source revisions are pinned by the caller.
#[derive(Default)]
pub struct Search {
    input: Option<SearchIndexEntries>,
    ids: Ranked,
}

impl Search {
    pub fn page(&mut self, engines: &[&Engine], input: &SearchIndexEntries) -> IndexMatches {
        self.page_while(engines, input, || true)
    }

    pub fn page_while(
        &mut self,
        engines: &[&Engine],
        input: &SearchIndexEntries,
        active: impl Fn() -> bool,
    ) -> IndexMatches {
        let page = input.page.as_ref();
        let result = self.read(engines, input, &active);
        IndexMatches {
            query_id: page.map_or(0, |p| p.query_id),
            offset: page.map_or(0, |p| p.offset),
            outcome: Some(match result {
                Ok(page) => index_matches::Outcome::Page(page),
                Err(e) => index_matches::Outcome::Error(e.into()),
            }),
        }
    }

    fn read(
        &mut self,
        engines: &[&Engine],
        input: &SearchIndexEntries,
        active: &impl Fn() -> bool,
    ) -> Result<Page, SearchError> {
        let invalid = SearchError::InvalidResult;
        let request = input.page.as_ref().filter(|p| p.valid()).ok_or(invalid)?;
        if engines.is_empty()
            || engines.len() != input.sources.len()
            || engines.len() > u32::MAX as usize
        {
            return Err(invalid);
        }
        let mut scopes = HashSet::new();
        for (engine, src) in engines.iter().zip(&input.sources) {
            let rev = src.revision.as_ref().ok_or(invalid)?;
            if !engine.readable(rev) {
                return Err(SearchError::Expired);
            }
            if !scopes.insert(&rev.scope_id)
                || !src.root_sort_key.as_ref().is_some_and(|k| k.valid())
            {
                return Err(invalid);
            }
        }
        let same = self.input.as_ref().is_some_and(|last| {
            let prev = last.page.as_ref().unwrap();
            prev.query_id == request.query_id
                && prev.query == request.query
                && prev.order == request.order
                && prev.descending == request.descending
                && last.reference_unix_ms == input.reference_unix_ms
                && last.utc_offset_seconds == input.utc_offset_seconds
                && last.common == input.common
                && last.sources == input.sources
        });
        if !same {
            self.ids = ordered(engines, input, active)?;
            self.input = Some(input.clone());
        }
        let total = self.ids.len().try_into().map_err(|_| invalid)?;
        let matches = self
            .ids
            .page(request, engines, active)?
            .iter()
            .map(|hit| {
                let source = hit.source;
                let id = hit.id;
                let engine = engines[source];
                let row = engine.entry(id).ok_or(SearchError::Expired)?;
                Ok(Match {
                    source_index: source as u32,
                    parents: engine.parents(row.parent_id).into_iter().cloned().collect(),
                    entry: Some(row.clone()),
                })
            })
            .collect::<Result<_, SearchError>>()?;
        Ok(Page {
            total,
            matches,
            sources: engines.iter().map(|e| e.snapshot()).collect(),
        })
    }
}

struct Visible<'a> {
    engine: &'a Engine,
    root: &'a str,
    omitted: HashSet<Id>,
    filters: Vec<NameFilter>,
}

impl<'a> Visible<'a> {
    fn allows(&self, row: &IndexedEntry) -> Result<bool, SearchError> {
        if self.omitted.contains(&row.id) {
            return Ok(false);
        }
        for filter in &self.filters {
            if !filter.allows(row)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn visit(
        &self,
        path: bool,
        names_only: bool,
        active: &impl Fn() -> bool,
        mut inspect: impl FnMut(Row<'a>, &str, &str, &str) -> Result<(), SearchError>,
    ) -> Result<(), SearchError> {
        // Name queries with no subtree restrictions need no parent lookups.
        let unrestricted = self.omitted.is_empty() && self.filters.is_empty();
        if unrestricted && names_only {
            return self
                .engine
                .visit_names(path.then_some(self.root), active, inspect);
        }
        if unrestricted && !path {
            for (i, row) in self.engine.entries().enumerate() {
                if i.is_multiple_of(1024) && !active() {
                    return Err(SearchError::Expired);
                }
                inspect(Row::Full(row), &text(row.name.as_ref().unwrap()), "", "")?;
            }
            return Ok(());
        }
        let mut pending = vec![0];
        let mut full = String::new();
        let mut visited = 0_usize;
        while let Some(parent) = pending.pop() {
            if self.omitted.contains(&parent) {
                continue;
            }
            if path {
                self.engine.parent_path(self.root, parent, &mut full);
            }
            let base = full.len();
            for row in self.engine.members(parent) {
                if visited.is_multiple_of(1024) && !active() {
                    return Err(SearchError::Expired);
                }
                visited += 1;
                if !self.allows(row)? {
                    continue;
                }
                if crate::traversable(row) {
                    pending.push(row.id);
                }
                let name = text(row.name.as_ref().unwrap());
                if path {
                    full.truncate(base);
                    full.push('\\');
                    full.push_str(&name);
                }
                inspect(Row::Full(row), &name, &full[..base], &full)?;
            }
        }
        Ok(())
    }
}

fn ordered(
    engines: &[&Engine],
    input: &SearchIndexEntries,
    active: &impl Fn() -> bool,
) -> Result<Ranked, SearchError> {
    let request = input.page.as_ref().unwrap();
    let order = request.order();
    let mut query = Expression::parse(input)?;
    let mut sources = Vec::with_capacity(engines.len());
    for (&engine, src) in engines.iter().zip(&input.sources) {
        let omitted: HashSet<_> = src.hidden_ids.iter().copied().collect();
        if omitted
            .iter()
            .any(|&id| id != 0 && engine.entry(id).is_none())
        {
            return Err(SearchError::InvalidResult);
        }
        let filters = input
            .common
            .iter()
            .chain(&src.rules)
            .map(|r| NameFilter::new(r, src.case_sensitive))
            .collect::<Result<Vec<_>, _>>()?;
        let visible = Visible {
            engine,
            root: &src.root_search_text,
            omitted,
            filters,
        };
        if query.duplicates.required() {
            visible.visit(false, false, active, |row, name, _, _| {
                query.duplicates.observe(row.entry(), name);
                Ok(())
            })?;
        }
        sources.push(visible);
    }
    let mut hits = Vec::new();
    let mut locations = HashMap::new();
    let mut paths = Vec::new();
    let mut children = Vec::new();
    for (source, visible) in sources.iter().enumerate() {
        let engine = visible.engine;
        let src = &input.sources[source];
        visible.visit(
            query.path,
            matches!(order, Order::Name | Order::Location) && query.names_only,
            active,
            |row, name, parent, full| {
                let direct = if query.children
                    && crate::traversable(row.entry())
                    && engine.store.folders[&row.id()].report.is_empty()
                {
                    children.clear();
                    for child in engine.members(row.id()) {
                        if visible.allows(child)? {
                            children.push(child);
                        }
                    }
                    Some(children.as_slice())
                } else {
                    None
                };
                if query.accepts(&Candidate {
                    entry: row,
                    name,
                    parent,
                    full,
                    children: direct,
                    duplicates: &query.duplicates,
                }) {
                    let slot = if order == Order::Location {
                        *locations
                            .entry((source, row.parent_id()))
                            .or_insert_with(|| {
                                let slot = paths.len();
                                let path = std::iter::once(src.root_sort_key.as_ref().unwrap())
                                    .chain(engine.parents(row.parent_id()))
                                    .map(key)
                                    .collect::<Vec<_>>();
                                paths.push((path, slot));
                                slot
                            })
                    } else {
                        0
                    };
                    hits.push(Hit::new(source, row, name, order, slot));
                }
                Ok(())
            },
        )?;
    }
    drop(query);
    if !active() {
        return Err(SearchError::Expired);
    }
    // Compare native parent components once per location, never once per
    // pair of files. Equal locations share a rank even across sources.
    if !paths.is_empty() {
        paths.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut ranks = vec![0; paths.len()];
        let mut rank = 0;
        for (i, (path, slot)) in paths.iter().enumerate() {
            if i != 0 && *path != paths[i - 1].0 {
                rank += 1;
            }
            ranks[*slot] = rank;
        }
        for hit in &mut hits {
            hit.rank_location(&ranks);
        }
    }
    Ok(Ranked::new(hits))
}
