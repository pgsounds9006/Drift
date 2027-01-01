//! A history visit and a recycled item have a location, not a common parent.
//! Only the presentation order changes. Ordinals still address the input snapshot.
use super::*;
use drift_core::v1::{Collection, ItemKind, TabRun, set_tab};
use std::{collections::HashSet, path::PathBuf};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Field {
    File(Column),
    Location,
    #[default]
    Time,
}

#[derive(Clone)]
pub(crate) struct Detail {
    pub path: PathBuf,
    pub location: SharedString,
    pub time: Option<i64>,
}

#[derive(Clone, Default)]
pub(crate) struct Details {
    pub entries: Vec<Detail>,
    pub field: Field,
    pub ascending: bool,
    pub widths: Vec<(Field, u32)>,
}

impl Field {
    pub fn from_search(order: drift_core::v1::search_request::Order) -> Field {
        use drift_core::v1::search_request::Order;
        match order {
            Order::Name => Field::File(Column::Name),
            Order::Location => Field::Location,
            Order::Size => Field::File(Column::Size),
            Order::Modified => Field::File(Column::Modified),
        }
    }

    pub fn search_order(self) -> drift_core::v1::search_request::Order {
        use drift_core::v1::search_request::Order;
        match self {
            Field::File(Column::Name) | Field::Time => Order::Name,
            Field::Location => Order::Location,
            Field::File(Column::Size) => Order::Size,
            Field::File(Column::Modified) => Order::Modified,
        }
    }
}

impl Details {
    pub fn set_width(&mut self, field: Field, width: Option<u32>) {
        self.widths.retain(|(key, _)| *key != field);
        if let Some(width) = width {
            self.widths.push((field, width));
        }
    }

    pub fn sort(&self, rows: &mut Rows) {
        let compare = |a: &Row, b: &Row| {
            let left = &self.entries[a.ordinal as usize];
            let right = &self.entries[b.ordinal as usize];
            match self.field {
                Field::File(column) => a.compare(b, column),
                Field::Location => natord::compare_ignore_case(&left.location, &right.location),
                Field::Time => left.time.cmp(&right.time),
            }
        };
        Arc::make_mut(rows).sort_by(|a, b| {
            let order = if self.ascending {
                compare(a, b)
            } else {
                compare(b, a)
            };
            order.then_with(|| a.ordinal.cmp(&b.ordinal))
        });
    }
}

// Bind each record to its native target before changing the session. The
// row order, filtering and scroll position belong to the destination list.
pub(crate) struct CollectionRows(Vec<(PathBuf, DirectoryEntry)>);

impl CollectionRows {
    pub(crate) fn prepare(input: set_tab::Listing) -> Option<(Collection, Self)> {
        let collection = input.collection?;
        if input.entries.len() != collection.items.len() {
            return None;
        }
        let rows = collection
            .items
            .iter()
            .zip(input.entries)
            .map(|(item, entry)| {
                if entry.directory != (item.kind() == ItemKind::Folder) {
                    return None;
                }
                let path = PathBuf::from(platform::decode(item.path.as_ref()?)?);
                Some((path, entry))
            })
            .collect::<Option<Vec<_>>>()?;
        Some((collection, Self(rows)))
    }

    pub(crate) fn apply(self, listing: &mut Listing, run: TabRun, cx: &mut Context<Explorer>) {
        listing.scroll = Default::default();
        listing.set_details(
            SnapshotId::Query(run.generation),
            self.0.into_iter().map(|(path, row)| (path, None, row)),
        );
        if listing.filter().is_some() {
            let rows = std::mem::take(&mut listing.rows);
            listing.set_rows(rows, run.tab_id, cx);
        }
    }
}

impl Listing {
    pub fn selected_details(&self) -> impl Iterator<Item = &Detail> {
        self.rows
            .iter()
            .filter(|r| self.selection.contains(r.ordinal))
            .filter_map(|r| self.details.entries.get(r.ordinal as usize))
    }

    // Editing the filter starts at the first result. A late visit or a sync
    // may reorder the rows, so restore the selection by path in that case.
    pub(crate) fn set_visits(
        &mut self,
        request: SnapshotId,
        visits: impl Iterator<Item = (PathBuf, i64)>,
        reset: bool,
    ) {
        let entries = visits.map(|(path, time)| {
            (
                path,
                Some(time),
                DirectoryEntry {
                    directory: true,
                    ..Default::default()
                },
            )
        });
        if reset || self.rows.is_empty() {
            self.set_details(request, entries);
            if reset {
                self.scroll = Default::default();
            }
            if let Some(first) = self.rows.first() {
                self.select(first.ordinal, false, false);
            }
            return;
        }

        let previous: HashSet<_> = self.selected_details().map(|d| d.path.clone()).collect();
        let cursor = self
            .selection
            .cursor
            .and_then(|i| self.details.entries.get(i as usize))
            .map(|d| d.path.clone());
        self.set_details(request, entries);
        let mut selection = self.selection.clone();
        for (index, detail) in self.details.entries.iter().enumerate() {
            if previous.contains(&detail.path) {
                selection.ordinals.push(index as u64);
            }
            if Some(&detail.path) == cursor.as_ref() {
                selection.cursor = Some(index as u64);
                selection.anchor = selection.cursor;
            }
        }
        self.commit_selection(selection);
    }

    pub fn set_details(
        &mut self,
        request: SnapshotId,
        entries: impl Iterator<Item = (PathBuf, Option<i64>, DirectoryEntry)>,
    ) {
        self.begin_snapshot(request);
        self.details.entries.clear();
        let mut rows = Vec::new();
        for (path, time, mut data) in entries {
            data.ordinal = rows.len() as u64;
            let name = platform::folder_name(&path).to_owned();
            let location = platform::parent(&path)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into();
            self.details.entries.push(Detail {
                path,
                location,
                time,
            });
            rows.push(Arc::new(Row::new(name, data)));
        }
        self.rows = Arc::new(rows);
        self.details.sort(&mut self.rows);
    }
}
