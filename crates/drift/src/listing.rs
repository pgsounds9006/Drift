pub(crate) mod analysis;
mod changes;
pub(crate) mod details;
mod history;
mod identity;
mod order;
mod sizes;
pub(crate) use identity::{ListingOrigin, ScanId, SnapshotId};
pub(crate) use sizes::{DirectoryOrder, FolderSizes, MeasuredSize, SizeCache, SizeStatus, Sizes};
mod source;
pub(crate) use changes::{Merged, merge};
pub(crate) use source::{ListingSource, Trash};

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
    search::{Hit, QueryField},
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
        let order = a.compare(b, self.column);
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
    pub(crate) modified: Option<i64>,
    pub(crate) size: Option<u64>,
    size_identity: std::sync::OnceLock<Box<sizes::Key>>,
    display: Mutex<Option<Box<RowDisplay>>>,
}

struct RowDisplay {
    locale: Locale,
    date: Option<SharedString>,
    short_date: Option<SharedString>,
    size: SharedString,
    measured: Option<(MeasuredSize, SharedString)>,
}

impl Row {
    fn compare(&self, other: &Self, column: Column) -> Ordering {
        let by_name =
            || natord::compare(&self.key, &other.key).then_with(|| self.name.cmp(&other.name));
        match column {
            Column::Name => by_name(),
            Column::Size => self.size.cmp(&other.size).then_with(by_name),
            Column::Modified => self.modified.cmp(&other.modified).then_with(by_name),
        }
    }

    pub(crate) fn new(name: OsString, record: DirectoryEntry) -> Self {
        let label = name.to_string_lossy();
        Self {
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
            size_identity: Default::default(),
            display: Mutex::new(None),
        }
    }

    pub(crate) fn target(&self, path: &Path) -> ItemTarget {
        ItemTarget {
            expected_identity: self.identity.as_deref().cloned().map(Box::new),
            ..item_target(path, self.directory)
        }
    }

    // Formatting is shared by column sizing and visible cells. Background
    // scans and sort comparisons never format sizes or timestamps.
    fn with_display<T>(&self, locale: Locale, read: impl FnOnce(&mut RowDisplay) -> T) -> T {
        let mut cache = self.display.lock().unwrap();
        let display = cache.get_or_insert_with(|| {
            Box::new(RowDisplay {
                locale,
                date: None,
                short_date: None,
                size: self.size_label(locale),
                measured: None,
            })
        });
        if display.locale != locale {
            display.locale = locale;
            display.size = self.size_label(locale);
            display.measured = None;
        }
        read(display)
    }

    pub fn display(&self, locale: Locale, show_date: bool) -> (SharedString, SharedString) {
        self.with_display(locale, |display| {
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
        })
    }

    pub fn short_date(&self, locale: Locale) -> SharedString {
        self.with_display(locale, |display| {
            display
                .short_date
                .get_or_insert_with(|| {
                    self.modified
                        .and_then(platform::region::date_only)
                        .unwrap_or_default()
                        .into()
                })
                .clone()
        })
    }

    pub(crate) fn modified_since(&self, time: i64) -> bool {
        self.modified.is_some_and(|modified| modified > time)
    }

    pub(crate) fn measured_label(&self, locale: Locale, value: MeasuredSize) -> SharedString {
        self.with_display(locale, |display| {
            if let Some((cached, label)) = &display.measured
                && *cached == value
            {
                return label.clone();
            }
            let label = value.status.label(value.bytes, locale);
            display.measured = Some((value, label.clone()));
            label
        })
    }

    fn size_label(&self, locale: Locale) -> SharedString {
        let Some(size) = self.size else {
            return SharedString::default();
        };
        size_label(size, locale)
    }
}

pub(crate) fn size_label(size: u64, locale: Locale) -> SharedString {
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

pub type Rows = Arc<Vec<Arc<Row>>>;

fn cursor_index(
    key: &str,
    cursor: Option<usize>,
    last: usize,
    scroll: &UniformListScrollHandle,
) -> usize {
    let page = || {
        let handle = scroll.0.borrow().base_handle.clone();
        handle
            .bottom_item()
            .saturating_sub(handle.top_item())
            .max(1)
    };
    match (key, cursor) {
        ("end", _) => last,
        ("up", Some(i)) => i.saturating_sub(1),
        ("down", Some(i)) => (i + 1).min(last),
        ("pageup", Some(i)) => i.saturating_sub(page()),
        ("pagedown", Some(i)) => (i + page()).min(last),
        _ => 0,
    }
}

pub(crate) fn directory_range(rows: &Rows) -> std::ops::Range<usize> {
    if rows.first().is_some_and(|row| row.directory) {
        0..rows.partition_point(|row| row.directory)
    } else {
        rows.partition_point(|row| !row.directory)..rows.len()
    }
}

pub(crate) async fn folders(
    rx: async_channel::Receiver<crate::filesystem::Batch>,
    request_id: u64,
) -> Result<Rows, DirectoryError> {
    let mut entries = Vec::new();
    while let Ok(batch) = rx.recv().await {
        let batch = batch?;
        if batch.request_id != request_id {
            continue;
        }
        entries.extend(batch.entries.into_iter().filter(|entry| entry.directory));
        if batch.complete {
            return append_sorted(Rows::default(), entries, DirectoryOrder::default());
        }
    }
    Err(DirectoryError::Io)
}

pub(crate) fn folder_choices(rows: &Rows, prefix: &str) -> Vec<SharedString> {
    let prefix = prefix.to_lowercase();
    rows[directory_range(rows)]
        .iter()
        .filter(|row| row.key.starts_with(&prefix) && row.name.to_str().is_some())
        .map(|row| row.label.clone())
        .collect()
}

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
pub(crate) fn append_sorted(
    mut rows: Rows,
    entries: Vec<DirectoryEntry>,
    order: DirectoryOrder,
) -> Result<Rows, DirectoryError> {
    let index = Arc::make_mut(&mut rows);
    index.reserve(entries.len());
    for entry in entries
        .into_iter()
        .filter(DirectoryEntry::visible_in_folder)
    {
        index.push(Arc::new(Row::try_from(entry)?));
    }
    Ok(sorted(rows, order))
}

pub(crate) fn sorted(mut rows: Rows, order: impl Into<DirectoryOrder>) -> Rows {
    let order = order.into();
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
    pub(crate) source: ListingSource,
    pub(crate) details: details::Details,
    pub(crate) visit_started: Option<i64>,
    pub reveal: Option<Hit>,
    pub(crate) scan_id: Option<ScanId>,
    pub(crate) displayed: SnapshotId,
    pub selection: EntrySelection,
    // An ordinal is valid only in the current snapshot. User selection and
    // navigation supersede it, but a watcher retiring the deleted rows does not.
    pub(crate) delete_neighbor: Option<u64>,
    pub sort: Sort,
    pub(crate) size_order: Sizes,
    pub(crate) indexed_sizes: Sizes,
    pub(crate) usage_source: Option<crate::index::analysis::usage::Source>,
    pub(crate) usage_read: Option<Task<()>>,
    pub(crate) folder_key: Vec<u8>,
    pub scroll: UniformListScrollHandle,
    pub scan: Option<Task<()>>,
    pub waiting_for_folder: bool,
    pub sorting: Option<Task<()>>,
    pub(crate) column_metrics: std::cell::Cell<Option<crate::view::columns::ColumnMetrics>>,
}

impl Listing {
    pub fn begin_snapshot(&mut self, request_id: SnapshotId) {
        if self.displayed != request_id && !self.restoring_selection() {
            self.revision += 1;
        }
        // Old rows must never accept a click with a new request's ordinals.
        // A nonempty filter may take another frame to publish the new rows.
        if self.displayed != SnapshotId::Empty
            && let Some(filter) = self.source.filter_mut()
        {
            filter.select_first = false;
        }
        self.rows = Rows::default();
        self.displayed = request_id;
        self.column_metrics.set(None);
        self.reset_selection();
    }

    // Keep native paths only for selected items. Never fill in missing hits
    // from another page or pass a partial selection to the shell.
    pub fn selected_targets(
        &self,
        folder: impl FnOnce() -> Option<std::path::PathBuf>,
        check_identity: bool,
    ) -> Option<Vec<ItemTarget>> {
        match &self.source {
            ListingSource::Trash(_) | ListingSource::Analysis(_) => None,
            ListingSource::Collection { .. } => {
                let items = self
                    .rows
                    .iter()
                    .filter(|r| self.selection.contains(r.ordinal))
                    .map(|r| {
                        self.details
                            .entries
                            .get(r.ordinal as usize)
                            .map(|d| item_target(&d.path, r.directory))
                    })
                    .collect::<Option<Vec<_>>>()?;
                (!items.is_empty() && items.len() == self.selection.ordinals.len()).then_some(items)
            }
            ListingSource::History => {
                let items: Vec<_> = self
                    .selected_details()
                    .map(|d| item_target(&d.path, true))
                    .collect();
                (!items.is_empty() && items.len() == self.selection.ordinals.len()).then_some(items)
            }
            ListingSource::Search(search) => search.selected_targets(),
            ListingSource::Directory { .. } => {
                self.map_selection(&self.selection, folder, |path, row| {
                    if check_identity {
                        row.target(&path)
                    } else {
                        item_target(&path, row.directory)
                    }
                })
            }
        }
    }

    pub fn map_selection<T>(
        &self,
        selection: &EntrySelection,
        folder: impl FnOnce() -> Option<std::path::PathBuf>,
        item: impl Fn(std::path::PathBuf, &Row) -> T,
    ) -> Option<Vec<T>> {
        let count = selection.ordinals.len();
        if count == 0 || selection.request_id != self.displayed.sequence() {
            return None;
        }
        Self::map_rows(&self.rows, selection, folder()?, item)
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
            .map(|row| item(row.native_path(&parent), row))
            .collect();
        (items.len() == count).then_some(items)
    }

    pub fn begin_filter(&mut self) {
        self.cancel_restore();
        self.reveal = None;
        let (ListingSource::Directory { filter } | ListingSource::Collection { filter }) =
            &mut self.source
        else {
            return;
        };
        *filter = Some(Box::new(Filter {
            source: self.rows.clone(),
            original_selection: self.selection.clone(),
            original_scroll: self.scroll.clone(),
            ..Default::default()
        }));
    }

    pub fn end_filter(&mut self) {
        self.cancel_restore();
        if let ListingSource::Directory { filter } | ListingSource::Collection { filter } =
            &mut self.source
            && let Some(filter) = filter.take()
        {
            if !filter.query.is_empty() {
                self.revision += 1;
            }
            self.field = None;
            self.rows = filter.source;
            self.scroll = filter.original_scroll;
            if filter.original_selection.request_id == self.displayed.sequence() {
                self.commit_selection(filter.original_selection);
            } else {
                self.clear_selection();
            }
        }
    }

    pub fn unfiltered_rows(&self) -> &Rows {
        self.filter().map_or(&self.rows, |f| &f.source)
    }

    pub fn set_rows(&mut self, rows: Rows, id: u64, cx: &mut Context<Explorer>) {
        if let Some(filter) = self.source.filter_mut() {
            filter.source = rows;
            self.apply_filter(id, cx);
        } else {
            self.rows = rows;
        }
    }

    pub fn filter_by(&mut self, text: String, id: u64, cx: &mut Context<Explorer>) {
        let Some(filter) = self.source.filter_mut() else {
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
        let filter = self.source.filter_mut().unwrap();
        filter.work = None;
        if filter.query.is_empty() {
            self.rows = filter.source.clone();
            return;
        }
        let source = filter.source.clone();
        let query = filter.query.clone();
        if self.is_collection() {
            self.show_matches(matching(&source, &query));
            return;
        }
        let filter = self.source.filter_mut().unwrap();
        let current = self.displayed;
        filter.work = Some(cx.spawn(async move |this, cx| {
            let (matches, source, query) = cx
                .background_executor()
                .spawn(async move {
                    let matches = matching(&source, &query);
                    (matches, source, query)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.tabs.listing_mut(id) else {
                    return;
                };
                let Some(filter) = view.source.filter_mut() else {
                    return;
                };
                if view.displayed != current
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
        if let Some(filter) = self.source.filter_mut()
            && std::mem::take(&mut filter.awaiting_query)
        {
            self.revision += 1;
        }
        if self.reveal_if_present() {
            return;
        }
        if let Some(filter) = self.source.filter_mut()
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
        self.filter().is_some_and(|f| f.work.is_some())
    }

    pub(crate) fn selection_pending(&self) -> bool {
        // Sorting filtered rows also runs the matcher, but the current query
        // and its selected items are still valid during that projection.
        self.displayed == SnapshotId::Empty
            || self.restoring_selection()
            || self.reveal.is_some()
            || self.filter().is_some_and(|f| f.awaiting_query)
    }

    pub(crate) fn move_cursor(&mut self, key: &str, extend: bool) -> bool {
        if !matches!(key, "up" | "down" | "home" | "end" | "pageup" | "pagedown") {
            return false;
        }
        let order = self.row_order();
        let Some(last) = order.len().checked_sub(1) else {
            return true;
        };
        let cursor = self.selection.cursor.and_then(|id| order.position(id));
        let index = cursor_index(key, cursor, last, &self.scroll);
        self.select(order.ordinal(index), extend, false);
        self.scroll
            .scroll_to_item(index, gpui_kit::ScrollStrategy::Nearest);
        true
    }

    pub(crate) fn prepare_delete(&mut self) {
        self.delete_neighbor = None;
        if !self.is_directory() || self.selection_pending() {
            return;
        }
        let selected = |row: &Arc<Row>| self.selection.contains(row.ordinal);
        let Some(first) = self.rows.iter().position(selected) else {
            return;
        };
        self.delete_neighbor = self.rows[first..]
            .iter()
            .find(|row| !selected(row))
            .or_else(|| first.checked_sub(1).map(|i| &self.rows[i]))
            .map(|row| row.ordinal);
    }

    pub(crate) fn finish_delete(&mut self, completed: bool) {
        if let Some(id) = self.delete_neighbor.take()
            && completed
            && let Some(index) = self.rows.iter().position(|row| row.ordinal == id)
        {
            self.select(id, false, false);
            self.scroll
                .scroll_to_item(index, gpui_kit::ScrollStrategy::Nearest);
        }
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
        let order = self.row_order();
        if range
            && let Some(start) = self.selection.anchor
            && let Some(a) = order.position(start)
            && let Some(b) = order.position(ordinal)
        {
            anchor = start;
            hits = order.ordinals(a.min(b)..a.max(b) + 1);
        }
        let mode = match (range, additive) {
            (_, false) => Mode::Replace,
            (true, true) => Mode::Add,
            (false, true) => Mode::Toggle,
        };
        if let Some(selection) = self.selection.preview(SelectionInput {
            request_id: self.displayed.sequence(),
            hits,
            anchor: Some(anchor),
            cursor: Some(ordinal),
            mode: mode.into(),
        }) {
            self.commit_selection(selection);
        }
    }

    pub(crate) fn commit_selection(&mut self, selection: EntrySelection) {
        if let Some(search) = self.source.search_mut() {
            search.resolve_selection(&selection);
        }
        self.delete_neighbor = None;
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
            request_id: self.displayed.sequence(),
            ..Default::default()
        });
    }
}
