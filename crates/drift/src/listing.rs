mod changes;
mod history;
pub(crate) use changes::{Merged, merge};

use std::{
    cmp::Ordering,
    ffi::OsString,
    path::Path,
    sync::{Arc, Mutex},
};

use drift_core::v1::{
    DirectoryEntry, DirectoryError, EntrySelection, ItemTarget, SelectionInput,
    selection_input::Mode,
};
use gpui_kit::{Context, SharedString, Task, UniformListScrollHandle};

use crate::{
    explorer::Explorer,
    filesystem::item_target,
    localization::{Locale, text},
    platform,
    search::{Hit, QueryField, Search},
};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum Column {
    #[default]
    Name,
    Modified,
    Size,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
    pub folders_first: bool,
}

impl Sort {
    pub fn toggle(&mut self, column: Column) {
        self.descending = self.column == column && !self.descending;
        self.column = column;
    }

    fn compare(&self, a: &Row, b: &Row) -> Ordering {
        // Changing a column's direction never swaps the two groups.
        if a.directory != b.directory {
            return if a.directory == self.folders_first {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let by_name = || natord::compare(&a.key, &b.key).then_with(|| a.name.cmp(&b.name));
        let order = match self.column {
            Column::Name => by_name(),
            Column::Size => a.size.cmp(&b.size).then_with(by_name),
            Column::Modified => a.modified.cmp(&b.modified).then_with(by_name),
        };
        if self.descending {
            order.reverse()
        } else {
            order
        }
    }
}

pub struct Row {
    pub(crate) identity: Option<Arc<drift_core::v1::EntryIdentity>>,
    pub ordinal: u64,
    pub name: OsString,
    pub label: SharedString,
    pub directory: bool,
    pub hidden: bool,
    pub may_be_placeholder: bool,
    key: String,
    modified: Option<i64>,
    size: Option<u64>,
    display: Mutex<Option<Box<RowDisplay>>>,
}

struct RowDisplay {
    locale: Locale,
    date: Option<SharedString>,
    short_date: Option<SharedString>,
    size: SharedString,
}

impl TryFrom<DirectoryEntry> for Row {
    type Error = DirectoryError;

    fn try_from(record: DirectoryEntry) -> Result<Self, Self::Error> {
        let name = record
            .name
            .as_ref()
            .and_then(platform::decode)
            .filter(|name| Path::new(name).file_name() == Some(name.as_os_str()))
            .ok_or(DirectoryError::UnsupportedLocation)?;
        let label = name.to_string_lossy();
        Ok(Self {
            identity: record.identity.map(Arc::new),
            ordinal: record.ordinal,
            key: label.to_lowercase(),
            label: label.into_owned().into(),
            name,
            directory: record.directory,
            hidden: record.hidden,
            may_be_placeholder: record.may_be_placeholder,
            modified: record.modified_unix_ms,
            size: record.size_bytes,
            display: Mutex::new(None),
        })
    }
}

impl Row {
    pub(crate) fn target(&self, path: &Path) -> ItemTarget {
        ItemTarget {
            expected_identity: self.identity.as_deref().cloned().map(Box::new),
            ..item_target(path, self.directory)
        }
    }

    pub fn display(&self, locale: Locale, show_date: bool) -> (SharedString, SharedString) {
        // Rows can be sorted and shared without formatting them. Only a row that
        // reaches the viewport needs a cached caption.
        let mut cache = self.display.lock().unwrap();
        let display = cache.get_or_insert_with(|| {
            Box::new(RowDisplay {
                locale,
                date: None,
                short_date: None,
                size: self.size_label(locale),
            })
        });
        if display.locale != locale {
            display.locale = locale;
            display.size = self.size_label(locale);
        }
        let date = if show_date {
            display
                .date
                .get_or_insert_with(|| {
                    self.modified
                        .and_then(platform::region::date_time)
                        .unwrap_or_default()
                        .into()
                })
                .clone()
        } else {
            SharedString::default()
        };
        (date, display.size.clone())
    }

    pub fn short_date(&self, locale: Locale) -> SharedString {
        let mut cache = self.display.lock().unwrap();
        cache
            .get_or_insert_with(|| {
                Box::new(RowDisplay {
                    locale,
                    date: None,
                    short_date: None,
                    size: self.size_label(locale),
                })
            })
            .short_date
            .get_or_insert_with(|| {
                self.modified
                    .and_then(platform::region::date_only)
                    .unwrap_or_default()
                    .into()
            })
            .clone()
    }

    fn size_label(&self, locale: Locale) -> SharedString {
        let Some(size) = self.size else {
            return SharedString::default();
        };
        let mut n = size as f64;
        for unit in ["b", "kb", "mb", "gb", "tb", "pb"] {
            if n < 1024.0 {
                let ascii = if unit == "b" {
                    size.to_string()
                } else {
                    format!("{n:.1}")
                };
                let value = platform::region::number(&ascii, true);
                return text::file_size(locale, unit, value).into();
            }
            n /= 1024.0;
        }
        text::file_size(
            locale,
            "eb",
            platform::region::number(&format!("{n:.1}"), true),
        )
        .into()
    }
}

pub type Rows = Arc<Vec<Arc<Row>>>;

fn matching(source: &Rows, query: &str) -> Rows {
    if query.is_empty() {
        return source.clone();
    }
    Arc::new(
        source
            .iter()
            .filter(|row| row.key.contains(query))
            .cloned()
            .collect(),
    )
}

/// Immutable row objects can be shared across sort orders and snapshot revisions.
pub fn append_sorted(
    mut rows: Rows,
    entries: Vec<DirectoryEntry>,
    order: Sort,
) -> Result<Rows, DirectoryError> {
    let index = Arc::make_mut(&mut rows);
    index.reserve(entries.len());
    for entry in entries {
        index.push(Arc::new(Row::try_from(entry)?));
    }
    Ok(sorted(rows, order))
}

pub fn sorted(mut rows: Rows, order: Sort) -> Rows {
    Arc::make_mut(&mut rows).sort_by(|a, b| order.compare(a, b));
    rows
}

#[derive(Default)]
pub struct Filter {
    source: Rows,
    original_selection: EntrySelection,
    original_scroll: UniformListScrollHandle,
    query: String,
    awaiting_query: bool,
    select_first: bool,
    work: Option<Task<()>>,
}

#[derive(Default)]
pub struct Listing {
    pub(crate) history: history::History,
    pub(crate) revision: u64,
    pub pending: crate::changes::Pending,
    pub rows: Rows,
    pub field: Option<QueryField>,
    pub filter: Option<Filter>,
    pub search: Option<Search>,
    pub(crate) visit_started: Option<i64>,
    pub reveal: Option<Hit>,
    pub request_id: u64,
    pub displayed_request: u64,
    pub selection: EntrySelection,
    pub sort: Sort,
    pub(crate) folder_key: Vec<u8>,
    pub scroll: UniformListScrollHandle,
    pub scan: Option<Task<()>>,
    pub sorting: Option<Task<()>>,
    pub(crate) column_metrics: std::cell::Cell<Option<crate::view::columns::ColumnMetrics>>,
}

impl Listing {
    pub fn begin_snapshot(&mut self, request_id: u64) {
        if self.displayed_request != request_id && !self.restoring_selection() {
            self.revision += 1;
        }
        // Old rows must never accept a click with a new request's ordinals.
        // A nonempty filter may take another frame to publish the new rows.
        if self.displayed_request != 0
            && let Some(filter) = &mut self.filter
        {
            filter.select_first = false;
        }
        self.rows = Rows::default();
        self.displayed_request = request_id;
        self.column_metrics.set(None);
        self.reset_selection();
    }

    // Keep native paths only for selected items. Never fill in missing hits
    // from another page or pass a partial selection to the shell.
    pub fn selected_targets(
        &self,
        folder: impl FnOnce() -> std::path::PathBuf,
        check_identity: bool,
    ) -> Option<Vec<ItemTarget>> {
        if let Some(search) = &self.search {
            return search.selected_targets();
        }
        self.map_selection(&self.selection, folder, |path, row| {
            if check_identity {
                row.target(&path)
            } else {
                item_target(&path, row.directory)
            }
        })
    }

    pub fn map_selection<T>(
        &self,
        selection: &EntrySelection,
        folder: impl FnOnce() -> std::path::PathBuf,
        item: impl Fn(std::path::PathBuf, &Row) -> T,
    ) -> Option<Vec<T>> {
        let count = selection.ordinals.len();
        if count == 0 || selection.request_id != self.displayed_request {
            return None;
        }
        Self::map_rows(&self.rows, selection, folder(), item)
    }

    pub(crate) fn map_rows<T>(
        rows: &Rows,
        selection: &EntrySelection,
        parent: std::path::PathBuf,
        item: impl Fn(std::path::PathBuf, &Row) -> T,
    ) -> Option<Vec<T>> {
        let count = selection.ordinals.len();
        let items: Vec<_> = rows
            .iter()
            .filter(|row| selection.contains(row.ordinal))
            .take(count)
            .map(|row| item(parent.join(&row.name), row))
            .collect();
        (items.len() == count).then_some(items)
    }

    pub fn begin_filter(&mut self) {
        self.cancel_restore();
        self.reveal = None;
        self.filter = Some(Filter {
            source: self.rows.clone(),
            original_selection: self.selection.clone(),
            original_scroll: self.scroll.clone(),
            ..Default::default()
        });
    }

    pub fn end_filter(&mut self) {
        self.cancel_restore();
        if let Some(filter) = self.filter.take() {
            if !filter.query.is_empty() {
                self.revision += 1;
            }
            self.field = None;
            self.rows = filter.source;
            self.scroll = filter.original_scroll;
            if filter.original_selection.request_id == self.displayed_request {
                self.commit_selection(filter.original_selection);
            } else {
                self.clear_selection();
            }
        }
    }

    pub fn source(&self) -> &Rows {
        self.filter.as_ref().map_or(&self.rows, |f| &f.source)
    }

    pub fn set_rows(&mut self, rows: Rows, id: u64, cx: &mut Context<Explorer>) {
        if let Some(filter) = self.filter.as_mut() {
            filter.source = rows;
            self.apply_filter(id, cx);
        } else {
            self.rows = rows;
        }
    }

    pub fn filter_by(&mut self, text: String, id: u64, cx: &mut Context<Explorer>) {
        let Some(filter) = self.filter.as_mut() else {
            return;
        };
        let query = text.trim().to_lowercase();
        if filter.query != query {
            filter.query = query;
            self.revision += 1;
        }
        filter.awaiting_query = !filter.query.is_empty();
        filter.select_first = true;
        self.scroll = Default::default();
        self.clear_selection();
        // No stale rows to activate while a new filter is being computed.
        self.rows = Rows::default();
        self.apply_filter(id, cx);
    }

    fn apply_filter(&mut self, id: u64, cx: &mut Context<Explorer>) {
        let filter = self.filter.as_mut().unwrap();
        filter.work = None;
        if filter.query.is_empty() {
            self.rows = filter.source.clone();
            return;
        }
        let source = filter.source.clone();
        let query = filter.query.clone();
        let current = self.displayed_request;
        filter.work = Some(cx.spawn(async move |this, cx| {
            let (matches, source, query) = cx
                .background_executor()
                .spawn(async move {
                    let matches = matching(&source, &query);
                    (matches, source, query)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.listings.get_mut(&id) else {
                    return;
                };
                let Some(filter) = &mut view.filter else {
                    return;
                };
                if view.displayed_request != current
                    || filter.query != query
                    || !Arc::ptr_eq(&filter.source, &source)
                {
                    return;
                }
                filter.work = None;
                view.show_matches(matches);
                cx.notify();
            });
        }));
    }

    fn show_matches(&mut self, matches: Rows) {
        self.rows = matches;
        if let Some(filter) = &mut self.filter
            && std::mem::take(&mut filter.awaiting_query)
        {
            self.revision += 1;
        }
        if self.reveal_if_present() {
            return;
        }
        if let Some(filter) = &mut self.filter
            && filter.select_first
            && !filter.query.is_empty()
            && self.selection.ordinals.is_empty()
            && let Some(first) = self.rows.first()
        {
            filter.select_first = false;
            self.select(first.ordinal, false, false);
        }
    }

    pub fn filtering(&self) -> bool {
        self.filter.as_ref().is_some_and(|f| f.work.is_some())
    }

    pub(crate) fn selection_pending(&self) -> bool {
        // Sorting filtered rows also runs the matcher, but the current query
        // and its selected items are still valid during that projection.
        self.displayed_request == 0
            || self.restoring_selection()
            || self.reveal.is_some()
            || self.filter.as_ref().is_some_and(|f| f.awaiting_query)
    }

    pub(crate) fn move_cursor(&mut self, key: &str, extend: bool) -> bool {
        if !matches!(key, "up" | "down" | "home" | "end" | "pageup" | "pagedown") {
            return false;
        }
        let Some(last) = self.rows.len().checked_sub(1) else {
            return true;
        };
        let cursor = self
            .selection
            .cursor
            .and_then(|id| self.rows.iter().position(|r| r.ordinal == id));
        let page = || {
            let handle = self.scroll.0.borrow().base_handle.clone();
            handle
                .bottom_item()
                .saturating_sub(handle.top_item())
                .max(1)
        };
        let index = match (key, cursor) {
            ("end", _) => last,
            ("up", Some(i)) => i.saturating_sub(1),
            ("down", Some(i)) => (i + 1).min(last),
            ("pageup", Some(i)) => i.saturating_sub(page()),
            ("pagedown", Some(i)) => (i + page()).min(last),
            _ => 0,
        };
        self.select(self.rows[index].ordinal, extend, false);
        self.scroll
            .scroll_to_item(index, gpui_kit::ScrollStrategy::Nearest);
        true
    }

    pub(crate) fn reveal_if_present(&mut self) -> bool {
        let Some(target) = &self.reveal else {
            return false;
        };
        let Some(index) = self.rows.iter().position(|row| {
            Some(row.name.as_os_str()) == target.path.file_name()
                && row.directory == target.directory
        }) else {
            return false;
        };
        self.select(self.rows[index].ordinal, false, false);
        self.scroll
            .scroll_to_item(index, gpui_kit::ScrollStrategy::Nearest);
        true
    }

    pub fn select(&mut self, ordinal: u64, range: bool, additive: bool) {
        self.cancel_restore();
        self.reveal = None;
        let mut anchor = ordinal;
        let mut hits = vec![ordinal];
        if range
            && let Some(start) = self.selection.anchor
            && let Some(a) = self.rows.iter().position(|row| row.ordinal == start)
            && let Some(b) = self.rows.iter().position(|row| row.ordinal == ordinal)
        {
            anchor = start;
            hits = self.rows[a.min(b)..=a.max(b)]
                .iter()
                .map(|row| row.ordinal)
                .collect();
        }
        let mode = match (range, additive) {
            (_, false) => Mode::Replace,
            (true, true) => Mode::Add,
            (false, true) => Mode::Toggle,
        };
        if let Some(selection) = self.selection.preview(SelectionInput {
            request_id: self.displayed_request,
            hits,
            anchor: Some(anchor),
            cursor: Some(ordinal),
            mode: mode.into(),
        }) {
            self.commit_selection(selection);
        }
    }

    pub(crate) fn commit_selection(&mut self, selection: EntrySelection) {
        // Anchors and cursors can move without changing membership.
        if self.selection.ordinals != selection.ordinals {
            self.revision += 1;
        }
        self.selection = selection;
    }

    pub fn clear_selection(&mut self) {
        self.reveal = None;
        self.cancel_restore();
        self.reset_selection();
    }

    fn reset_selection(&mut self) {
        self.commit_selection(EntrySelection {
            request_id: self.displayed_request,
            ..Default::default()
        });
    }
}
