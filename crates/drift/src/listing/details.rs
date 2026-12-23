//! A history visit and a recycled item have a location, not a common parent.
//! Only the presentation order changes. Ordinals still address the input snapshot.
use super::*;
use std::path::PathBuf;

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

impl Listing {
    pub fn selected_details(&self) -> impl Iterator<Item = &Detail> {
        self.rows
            .iter()
            .filter(|r| self.selection.contains(r.ordinal))
            .filter_map(|r| self.details.entries.get(r.ordinal as usize))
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
