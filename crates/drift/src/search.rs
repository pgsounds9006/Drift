//! Global searches have their own index order and native paths. An offset
//! identifies a page, never a file to open after an index change.
use crate::listing::{Listing, ListingOrigin, SnapshotId};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    num::NonZeroUsize,
    ops::Range,
    path::PathBuf,
    time::Duration,
};

use async_channel::Sender;
use drift_core::v1::{
    EntrySelection, SearchError, SearchPage, SearchRequest, SearchResult, SearchStatus,
    StartSearch, event::Action, search_request::Order,
};
use gpui_kit::{
    AppContext, Context, Entity, Subscription, Task, Window, component::input::InputState,
};
use lru::LruCache;

use crate::{
    explorer::Explorer,
    filesystem::location,
    localization::{Locale, text},
    platform,
};

pub type Job = (SearchRequest, Sender<SearchResult>);

pub struct Provider {
    pub(crate) id: &'static str,

    start: Box<dyn Fn() -> Option<Sender<Job>>>,
    queue: RefCell<Option<Sender<Job>>>,
}

impl Provider {
    pub fn new(
        id: &'static str,
        start: impl Fn() -> Option<Sender<Job>> + 'static,
    ) -> std::rc::Rc<Self> {
        std::rc::Rc::new(Self {
            id,
            start: Box::new(start),
            queue: RefCell::new(None),
        })
    }

    pub(crate) fn queue(&self) -> Result<Sender<Job>, SearchError> {
        let mut queue = self.queue.borrow_mut();
        if queue.as_ref().is_none_or(Sender::is_closed) {
            *queue = (self.start)();
        }
        queue.clone().ok_or(SearchError::Disconnected)
    }

    pub async fn request(&self, request: SearchRequest) -> Result<SearchResult, SearchError> {
        Self::request_on(self.queue()?, request).await
    }

    pub(crate) async fn request_on(
        queue: Sender<Job>,
        request: SearchRequest,
    ) -> Result<SearchResult, SearchError> {
        let (reply, rx) = async_channel::bounded(1);
        // The page task owns both waits. Dropping it cancels a blocked send
        // or closes the reply channel so the worker can skip an obsolete job.
        queue
            .send((request, reply))
            .await
            .map_err(|_| SearchError::Disconnected)?;
        rx.recv().await.map_err(|_| SearchError::Disconnected)
    }
}

pub(crate) const PAGE: usize = 128;

pub struct QueryField {
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

pub fn query_placeholder(locale: Locale, global: bool) -> &'static str {
    locale.text(if global {
        text::SEARCH_GLOBAL
    } else {
        text::SEARCH_FILTER_PLACEHOLDER
    })
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Hit {
    pub path: PathBuf,
    pub directory: bool,
}

// Presentation metadata is deliberately excluded from Hit equality.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct SelectedHit {
    pub item: Hit,
    object: Vec<u8>,
}

pub struct SearchRow {
    pub item: Hit,
    object: Vec<u8>,
    pub file: std::sync::Arc<crate::listing::Row>,
    pub icon_scan: crate::icons::Scan,
}

impl SearchRow {
    pub(crate) fn matches_selection(&self, selected: &SelectedHit) -> bool {
        self.item == selected.item && self.object == selected.object
    }

    fn selected(&self) -> SelectedHit {
        SelectedHit {
            item: self.item.clone(),
            object: self.object.clone(),
        }
    }
}

pub(crate) enum SearchStart {
    Input(String),
    Reload,
    Observation,
    Sort(Order),
}

// Reordering is a new index query. Only pages requested by the viewport
// participate, and no partial set of matches is exposed to file commands.
struct SortSelection {
    wanted: HashMap<SelectedHit, Option<usize>>,
    found: BTreeMap<usize, SelectedHit>,
    anchor: Option<SelectedHit>,
    cursor: Option<SelectedHit>,
}

impl SortSelection {
    fn capture(search: &mut Search, selection: &EntrySelection) -> Option<Self> {
        if let Some(mut pending) = search.sort_selection.take() {
            pending.found.clear();
            pending.wanted.values_mut().for_each(|index| *index = None);
            return Some(pending);
        }
        if search.selected.is_empty()
            || search.selected.len() != selection.ordinals.len()
            || search.selection_status().is_err()
        {
            return None;
        }
        let at = |i: u64| search.selected.get(&(i as usize)).cloned();
        let anchor = selection.anchor.and_then(at);
        let cursor = selection.cursor.and_then(at);
        let wanted: HashMap<_, _> = std::mem::take(&mut search.selected)
            .into_values()
            .map(|hit| (hit, None))
            .collect();
        (wanted.len() == selection.ordinals.len()).then(|| Self {
            wanted,
            found: BTreeMap::new(),
            anchor,
            cursor,
        })
    }

    fn observe(&mut self, start: usize, rows: &[SearchRow], total: usize) -> bool {
        if total < self.wanted.len() || changed_page(&self.found, start, rows) {
            return false;
        }
        for (offset, row) in rows.iter().enumerate() {
            let key = row.selected();
            let Some(index) = self.wanted.get_mut(&key) else {
                continue;
            };
            let next = start + offset;
            if index.is_some_and(|old| old != next) {
                return false;
            }
            *index = Some(next);
            self.found.insert(next, key);
        }
        total > PAGE || self.found.len() == self.wanted.len()
    }
}

fn changed_page(selected: &BTreeMap<usize, SelectedHit>, start: usize, rows: &[SearchRow]) -> bool {
    selected.range(start..start + PAGE).any(|(&i, item)| {
        rows.get(i - start)
            .is_none_or(|row| !row.matches_selection(item))
    })
}

pub(crate) struct FirstPage {
    pub query_id: u64,
    pub result: Result<usize, SearchError>,
}

struct FirstPageListener {
    original_query_id: u64,
    sender: Sender<FirstPage>,
}

pub struct Search {
    first_result: Option<FirstPageListener>,
    revision: u64,
    // Observation changes the query ID, but not the user's search.
    icon_epoch: u64,
    replacement: Option<Task<()>>,
    pub total: Option<usize>,
    pub(crate) selected: BTreeMap<usize, SelectedHit>,
    pending_selection: Option<usize>,
    sort_selection: Option<SortSelection>,
    select_first: bool,
    pages: LruCache<usize, Vec<SearchRow>>,
    loading: HashMap<usize, Task<()>>,
    failed_pages: HashSet<usize>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            first_result: None,
            revision: 0,
            icon_epoch: 0,
            replacement: None,
            total: None,
            selected: BTreeMap::new(),
            pending_selection: None,
            sort_selection: None,
            select_first: true,
            pages: LruCache::new(NonZeroUsize::new(8).unwrap()),
            loading: HashMap::new(),
            failed_pages: HashSet::new(),
        }
    }
}

impl Listing {
    pub(crate) fn context_revision(&self) -> u64 {
        self.search().map_or(self.revision, |s| s.revision)
    }

    fn begin_search(&mut self, snapshot: SnapshotId, reason: SearchStart) {
        let sort_selection = match reason {
            SearchStart::Sort(_) | SearchStart::Observation => {
                SortSelection::capture(self.source.search_mut().unwrap(), &self.selection)
            }
            _ => None,
        };
        let observing = matches!(reason, SearchStart::Observation);
        let select_first = matches!(reason, SearchStart::Input(_))
            || (observing
                && self
                    .search()
                    .is_some_and(|s| s.total.is_none() && s.select_first));
        let sort_selection = sort_selection.filter(|selection| {
            !observing || selection.wanted.keys().all(|hit| !hit.object.is_empty())
        });
        self.begin_snapshot(snapshot);
        if !observing {
            self.scroll = Default::default();
        }
        let revision = self.context_revision();
        let icon_epoch = self
            .search()
            .filter(|_| observing)
            .map_or(snapshot.sequence(), |s| s.icon_epoch);
        // A new index revision may replace the provider request while the
        // same input is pending. Edits, sorts and explicit reloads supersede it.
        let search = self.source.search_mut().unwrap();
        let first_result = if observing {
            search.first_result.take()
        } else {
            None
        };
        *search = Search {
            first_result,
            revision,
            icon_epoch,
            select_first,
            sort_selection,
            ..Default::default()
        };
    }

    // Only the first accepted page or a terminal error changes the session's
    // load state. Subsequent pages can still change the listing selection.
    fn accept_search_page(
        &mut self,
        request: &SearchRequest,
        reply: Result<SearchResult, SearchError>,
    ) -> Option<Result<(), SearchError>> {
        let page = request.offset as usize / PAGE;
        let search = self.source.search_mut()?;
        search.loading.remove(&page);
        let first_page = search.total.is_none();
        let result = reply.and_then(|result| search.accept(page, request.check_page(&result)?));
        let invalidated = match result {
            Ok(invalidated) => invalidated,
            Err(error) => {
                let terminal = search.fail_page(page, error)?;
                self.clear_selection();
                return Some(Err(terminal));
            }
        };
        if invalidated {
            // Never run a command on a surviving subset of the selection.
            self.clear_selection();
        } else if first_page && search.select_first && search.total != Some(0) {
            self.select(0, false, false);
        } else if let Some(selection) = search.sorted_selection(request.query_id) {
            self.commit_selection(selection);
        } else if let Some(first) = search.pending_selection
            && first / PAGE == page
        {
            search.resolve_from(&self.selection, first);
        }
        first_page.then_some(Ok(()))
    }
}

impl Search {
    pub(crate) fn first_result(
        &mut self,
        original_query_id: u64,
    ) -> async_channel::Receiver<FirstPage> {
        let (sender, rx) = async_channel::bounded(1);
        self.first_result = Some(FirstPageListener {
            original_query_id,
            sender,
        });
        rx
    }

    pub(crate) fn selection_status(
        &self,
    ) -> Result<(), drift_core::v1::SelectionUnavailableReason> {
        use drift_core::v1::SelectionUnavailableReason::*;
        if self
            .pending_selection
            .is_some_and(|i| self.failed_pages.contains(&(i / PAGE)))
        {
            return Err(Unresolved);
        }
        if self.pending_selection.is_some() {
            return Err(Pending);
        }
        Ok(())
    }

    pub fn pending(&self) -> bool {
        !self.loading.is_empty()
    }

    pub fn has_failed_pages(&self) -> bool {
        !self.failed_pages.is_empty()
    }

    pub fn retry_pages(&mut self) {
        self.failed_pages.clear();
    }

    // A retryable page failure leaves the query and its other pages usable.
    fn fail_page(&mut self, page: usize, error: SearchError) -> Option<SearchError> {
        self.sort_selection = None;
        if self.total.is_some()
            && matches!(
                error,
                SearchError::Unavailable | SearchError::Disconnected | SearchError::TimedOut
            )
        {
            self.failed_pages.insert(page);
            return None;
        }
        self.total = None;
        self.pages.clear();
        self.loading.clear();
        self.failed_pages.clear();
        Some(error)
    }

    fn selected_hits(&self) -> Option<impl Iterator<Item = &Hit>> {
        if self.selected.is_empty() || self.pending_selection.is_some() {
            return None;
        }
        Some(self.selected.values().map(|key| &key.item))
    }

    pub(crate) fn single_hit(&self) -> Option<&Hit> {
        self.selection_status().ok()?;
        if self.selected.len() != 1 {
            return None;
        }
        self.selected.values().next().map(|key| &key.item)
    }

    pub fn selected_targets(&self) -> Option<Vec<drift_core::v1::ItemTarget>> {
        Some(
            self.selected_hits()?
                .map(|hit| crate::filesystem::item_target(&hit.path, hit.directory))
                .collect(),
        )
    }

    pub fn drag_items(
        &self,
        index: usize,
        hit: &Hit,
        selection: &drift_core::v1::EntrySelection,
    ) -> Option<Vec<drift_core::v1::ItemTarget>> {
        if self.hit(index).map(|row| &row.item) != Some(hit) {
            return None;
        }
        match selection.ordinals.as_slice() {
            [only] if *only == index as u64 => Some(vec![crate::filesystem::item_target(
                &hit.path,
                hit.directory,
            )]),
            // Selected search hits may outlive their page. Never substitute a
            // different group of cached hits for the captured selection.
            ids if self
                .selected
                .keys()
                .map(|&index| index as u64)
                .eq(ids.iter().copied()) =>
            {
                self.selected_targets()
            }
            _ => None,
        }
    }

    pub fn hit(&self, index: usize) -> Option<&SearchRow> {
        self.pages.peek(&(index / PAGE))?.get(index % PAGE)
    }

    // The list owns membership. Retain resolved paths across page eviction,
    // and never execute an action with a partially resolved selection.
    pub(crate) fn resolve_selection(&mut self, selection: &EntrySelection) {
        self.sort_selection = None;
        if selection.ordinals.is_empty() {
            self.selected.clear();
        } else {
            self.selected
                .retain(|&index, _| selection.contains(index as u64));
        }
        self.resolve_from(selection, 0);
    }

    // Ordinals are sorted. When a page arrives, skip the already resolved
    // prefix instead of rescanning the entire selection for every page.
    fn resolve_from(&mut self, selection: &EntrySelection, first: usize) {
        self.revision += 1;
        self.pending_selection = None;
        let start = selection.ordinals.partition_point(|&id| id < first as u64);
        for &ordinal in &selection.ordinals[start..] {
            let index = ordinal as usize;
            if self.selected.contains_key(&index) {
                continue;
            }
            if let Some(hit) = self.hit(index) {
                self.selected.insert(index, hit.selected());
            } else {
                self.pending_selection = Some(index);
                break;
            }
        }
    }

    fn sorted_selection(&mut self, request_id: u64) -> Option<EntrySelection> {
        let pending = self.sort_selection.as_ref()?;
        if pending.found.len() != pending.wanted.len() {
            return None;
        }
        let pending = self.sort_selection.take()?;
        let ordinal = |hit: SelectedHit| {
            pending
                .wanted
                .get(&hit)
                .copied()
                .flatten()
                .map(|i| i as u64)
        };
        self.selected = pending.found;
        Some(EntrySelection {
            request_id,
            ordinals: self.selected.keys().map(|&i| i as u64).collect(),
            anchor: pending.anchor.and_then(ordinal),
            cursor: pending.cursor.and_then(ordinal),
        })
    }

    fn accept(&mut self, page: usize, result: &SearchPage) -> Result<bool, SearchError> {
        let total = result.total as usize;
        if self.total.is_some_and(|old| old != total) {
            return Err(SearchError::InvalidResult);
        }
        let mut hits = Vec::with_capacity(result.hits.len());
        for hit in &result.hits {
            let path = hit
                .path
                .as_ref()
                .and_then(platform::decode)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or(SearchError::InvalidResult)?;
            hits.push(SearchRow {
                icon_scan: crate::icons::Scan::Search {
                    epoch: self.icon_epoch,
                    object: hit.object_id.clone().into(),
                    modified: hit.modified_unix_ms,
                    size: hit.size_bytes,
                },
                object: hit.object_id.clone(),
                file: std::sync::Arc::new(crate::listing::Row::new(
                    platform::folder_name(&path).to_owned(),
                    drift_core::v1::DirectoryEntry {
                        ordinal: (page * PAGE + hits.len()) as u64,
                        directory: hit.directory,
                        hidden: hit.hidden,
                        may_be_placeholder: hit.may_be_placeholder,
                        size_bytes: hit.size_bytes,
                        modified_unix_ms: hit.modified_unix_ms,
                        ..Default::default()
                    },
                )),
                item: Hit {
                    path,
                    directory: hit.directory,
                },
            });
        }
        // A live index can change between pages, even with the same count.
        // Never transfer a previous selection to a different file.
        let start = page * PAGE;
        let stale = changed_page(&self.selected, start, &hits);
        if let Some(pending) = &mut self.sort_selection
            && !pending.observe(start, &hits, total)
        {
            self.sort_selection = None;
        }
        self.pages.put(page, hits);
        if self.total.is_none() {
            self.revision += 1;
        }
        self.total = Some(total);
        Ok(stale)
    }
}

enum PageRead {
    First,
    More,
    Replace,
}

impl Explorer {
    pub fn index_changed(&mut self, same_sources: bool, cx: &mut Context<Self>) {
        let Some(provider) = &self.host.search else {
            return;
        };
        provider.queue.borrow_mut().take();
        let tabs: Vec<_> = self
            .tabs
            .ordered()
            .iter()
            .filter_map(|tab| {
                tab.search()
                    .filter(|session| {
                        !session.query.is_empty() && session.error() != Some(SearchError::Cancelled)
                    })
                    .map(|_| tab.id)
            })
            .collect();
        for id in tabs {
            let start = if same_sources {
                SearchStart::Observation
            } else {
                SearchStart::Reload
            };
            self.start_search_in(id, start, cx);
        }
        if self.active().is_query_tab() {
            cx.notify();
        }
    }

    pub fn focus_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.tabs.active_id();
        let view = self.active();
        if view.field.is_none() {
            let global = view.is_query_tab();
            let recent = view.is_history();
            let (tab, view) = self.tabs.pair_mut(id).unwrap();
            let placeholder = if recent {
                self.locale.text(text::HISTORY_FILTER)
            } else {
                query_placeholder(self.locale, global)
            };
            let restored = tab.search().map(|s| s.query.clone());
            let input = cx.new(|cx| {
                let mut field = InputState::new(window, cx).placeholder(placeholder);
                if let Some(text) = &restored {
                    field.set_value(text.clone(), window, cx);
                }
                field
            });
            platform::redraw_on_change(&input, window, cx);
            // InputEvent::Change waits for IME commit. Track the visible text
            // so committing an unchanged syllable keeps the current results.
            let mut previous = input.read(cx).text().clone();
            let subscription = cx.observe(&input, move |this, input, cx| {
                let text = input.read(cx).text();
                if text == &previous {
                    return;
                }
                previous = text.clone();
                let text = text.to_string();
                if this.tabs.active_id() != id
                    || this
                        .tabs
                        .state()
                        .tab(id)
                        .and_then(|t| t.search())
                        .is_some_and(|s| s.query == text.trim())
                {
                    return;
                }
                this.gesture.cancel();
                this.menu_session = None;
                if recent {
                    this.filter_recents(id, text, cx);
                } else if global {
                    this.start_search_in(id, SearchStart::Input(text), cx);
                    this.remember_tabs(cx);
                } else {
                    this.tabs.listing_mut(id).unwrap().filter_by(text, id, cx);
                }
                cx.notify();
            });
            view.field = Some(QueryField {
                input,
                _subscription: subscription,
            });
            if global {
                if recent {
                    self.filter_recents(id, String::new(), cx);
                } else if restored.is_some_and(|s| !s.is_empty()) {
                    self.start_search_in(id, SearchStart::Reload, cx);
                }
            } else {
                view.begin_filter();
            }
        }
        self.tabs
            .listing(id)
            .unwrap()
            .field
            .as_ref()
            .unwrap()
            .input
            .update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        cx.notify();
    }

    pub fn dismiss_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.tabs.active_id();
        if self.is_recent()
            && let Some(field) = &self.active().field
            && field.input.read(cx).text().len() > 0
        {
            field
                .input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.focus_query(window, cx);
            return;
        }
        if self.active().is_query_tab() {
            if self.tabs.ordered().len() == 1 {
                self.new_tab(window, cx);
            }
            self.dispatch(Action::CloseTab(id), window, cx);
        } else {
            self.tabs.listing_mut(id).unwrap().end_filter();
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub fn refresh_search(&mut self, origin: ListingOrigin, cx: &mut Context<Self>) {
        let id = origin.tab();
        if let Some(view) = self.tabs.listing(id)
            && view.displayed == origin.snapshot()
            && view.search().is_some()
        {
            // A reload, including after a cancelled delete, is not a new user query.
            self.start_search_in(id, SearchStart::Reload, cx);
        }
    }

    pub(crate) fn cancel_search(&mut self, tab_id: u64, query_id: u64, cx: &mut Context<Self>) {
        let Some((tab, listing)) = self.tabs.pair_mut(tab_id) else {
            return;
        };
        let Some(search) = listing.source.search_mut() else {
            return;
        };
        // An automatic index refresh can advance the provider ID without
        // changing the call. A finished or replaced call has no such listener.
        if search
            .first_result
            .as_ref()
            .is_none_or(|l| l.original_query_id != query_id)
        {
            return;
        }
        let query_id = tab.search().expect("search session").query_id;
        let listener = search.first_result.take().unwrap();
        search.loading.clear();
        self.tabs.search_status(SearchStatus {
            tab_id,
            query_id,
            error: Some(SearchError::Cancelled.into()),
        });
        let _ = listener.sender.try_send(FirstPage {
            query_id,
            result: Err(SearchError::Cancelled),
        });
        cx.notify();
    }

    pub(crate) fn start_search_in(&mut self, id: u64, reason: SearchStart, cx: &mut Context<Self>) {
        let Some(previous) = self.tabs.state().tab(id).and_then(|t| t.search()) else {
            return;
        };
        let (query, order, descending) = match &reason {
            SearchStart::Input(text) => {
                (text.trim().to_owned(), previous.order, previous.descending)
            }
            SearchStart::Reload | SearchStart::Observation => {
                (previous.query.clone(), previous.order, previous.descending)
            }
            SearchStart::Sort(order) => (
                previous.query.clone(),
                *order as i32,
                previous.order() == *order && !previous.descending,
            ),
        };
        let empty = query.is_empty();
        let observe = matches!(reason, SearchStart::Observation) && !empty;
        let active = self.tabs.active_id() == id;
        let Some((snapshot, view)) = self.tabs.start_search(StartSearch {
            tab_id: id,
            query: query.clone(),
            order,
            descending,
        }) else {
            return;
        };
        // Keep the previous, still authorized frame until its visible page
        // is ready. A policy change, lost source, edit or F5 never takes this path.
        if observe && view.search().is_some_and(|s| s.total.is_some()) {
            let page = view.scroll.0.borrow().base_handle.top_item() / PAGE;
            let request = SearchRequest {
                query_id: snapshot.sequence(),
                query,
                order,
                descending,
                offset: (page * PAGE) as u32,
                limit: PAGE as u32,
            };
            let origin = ListingOrigin::new(id, view.displayed);
            let search = view.source.search_mut().unwrap();
            search.loading.clear();
            let task = Self::load_search_page(
                origin,
                request,
                self.host.search.clone(),
                PageRead::Replace,
                cx,
            );
            search.replacement = Some(task);
            return;
        }
        view.begin_search(snapshot, reason);
        if active {
            self.retire_listing_inputs();
        }
        if !empty {
            self.fetch_pages_in(id, 0..1, !observe, cx);
        }
        cx.notify();
    }

    pub fn fetch_pages(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.fetch_pages_in(self.tabs.active_id(), range, false, cx);
    }

    fn fetch_pages_in(
        &mut self,
        id: u64,
        range: Range<usize>,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((tab, view)) = self.tabs.pair_mut(id) else {
            return;
        };
        let Some(search) = view.source.search_mut() else {
            return;
        };
        let Some(session) = tab.search() else {
            return;
        };
        if range.is_empty() || session.error().is_some() || session.query.is_empty() {
            return;
        }
        let SnapshotId::Query(query_id) = view.displayed else {
            return;
        };
        if query_id != session.query_id {
            return;
        }
        let pages = range.start / PAGE..=(range.end - 1) / PAGE;
        let resolving = search.pending_selection.map(|i| i / PAGE);
        if search.total.is_some() {
            // Measuring row zero is not a request to jump back to the start.
            if range == (0..1) {
                return;
            }
            // A cached frame can render the viewport in several disjoint runs.
            let handle = view.scroll.0.borrow();
            let scroll = &handle.base_handle;
            let visible = scroll.top_item() / PAGE..=scroll.bottom_item() / PAGE;
            let needed = |page: &usize| {
                visible.contains(page) || pages.contains(page) || Some(*page) == resolving
            };
            search.loading.retain(|page, _| needed(page));
            search.failed_pages.retain(needed);
        }
        for page in pages.chain(resolving) {
            if search.pages.get(&page).is_some()
                || search.loading.contains_key(&page)
                || search.failed_pages.contains(&page)
            {
                continue;
            }
            let request = SearchRequest {
                query_id,
                query: session.query.clone(),
                offset: (page * PAGE) as u32,
                limit: PAGE as u32,
                order: session.order,
                descending: session.descending,
            };
            let read = if debounce {
                PageRead::First
            } else {
                PageRead::More
            };
            let origin = ListingOrigin::new(id, SnapshotId::Query(query_id));
            let task = Self::load_search_page(origin, request, self.host.search.clone(), read, cx);
            search.loading.insert(page, task);
        }
    }

    fn load_search_page(
        origin: ListingOrigin,
        mut request: SearchRequest,
        provider: Option<std::rc::Rc<Provider>>,
        read: PageRead,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            if matches!(read, PageRead::First) {
                cx.background_executor()
                    .timer(Duration::from_millis(140))
                    .await;
            }
            let replace = matches!(read, PageRead::Replace);
            let mut reset_scroll = false;
            let reply = if let Some(provider) = provider {
                let reply = provider.request(request.clone()).await;
                // A removed tail can put the old viewport past the last hit.
                if replace
                    && request.offset != 0
                    && reply.as_ref().is_ok_and(|r| {
                        use drift_core::v1::search_result::Outcome;
                        r.query_id == request.query_id
                            && r.offset == request.offset
                            && match &r.outcome {
                                Some(Outcome::Error(code)) => {
                                    *code == SearchError::InvalidResult as i32
                                }
                                Some(Outcome::Page(page)) => {
                                    page.total <= request.offset && page.hits.is_empty()
                                }
                                None => false,
                            }
                    })
                {
                    request.offset = 0;
                    reset_scroll = true;
                    provider.request(request.clone()).await
                } else {
                    reply
                }
            } else {
                Err(SearchError::Unavailable)
            };
            let _ = this.update(cx, |this, cx| {
                let id = origin.tab();
                let query_id = request.query_id;
                if this
                    .tabs
                    .state()
                    .tab(id)
                    .and_then(|t| t.search())
                    .is_none_or(|s| s.query_id != query_id)
                {
                    return;
                }
                let replacing_active = replace && id == this.tabs.active_id();
                let Some(view) = this.tabs.at_mut(origin) else {
                    return;
                };
                let menu_rows = this
                    .menu_session
                    .as_mut()
                    .filter(|_| replacing_active)
                    .and_then(|menu| menu.rows_matching_selection(&view.selection.ordinals));
                if replace {
                    view.begin_search(SnapshotId::Query(query_id), SearchStart::Observation);
                    if reset_scroll {
                        view.scroll = Default::default();
                    }
                }
                if let Some(load) = view.accept_search_page(&request, reply) {
                    let listener = view.source.search_mut().and_then(|s| s.first_result.take());
                    let result = load.and_then(|_| {
                        view.search()
                            .and_then(|s| s.total)
                            .ok_or(SearchError::InvalidResult)
                    });
                    this.tabs.search_status(SearchStatus {
                        tab_id: id,
                        query_id,
                        error: load.err().map(Into::into),
                    });
                    if let Some(listener) = listener {
                        let _ = listener.sender.try_send(FirstPage { query_id, result });
                    }
                }
                if replacing_active {
                    // An observation restores only a complete, identity-checked
                    // selection. Keep the open menu and its original commands.
                    let restored = &this.tabs.active().selection.ordinals;
                    if let Some(rows) = menu_rows.filter(|rows| rows.len() == restored.len()) {
                        rows.copy_from_slice(restored);
                        this.retire_row_interactions();
                    } else {
                        this.retire_listing_inputs();
                    }
                }
                cx.notify();
            });
        })
    }

    pub fn reveal_hit(&mut self, hit: Hit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = platform::parent(&hit.path) {
            self.dispatch(Action::OpenTab(location(&parent)), window, cx);
            let view = self.tabs.active_mut();
            if view.scan.is_some() {
                view.reveal = Some(hit);
            }
        } else {
            self.open_item(hit.path, hit.directory, window, cx);
        }
    }
}

#[cfg(test)]
fn query_listing() -> Listing {
    let mut listing = Listing {
        source: crate::listing::ListingSource::Search(Box::default()),
        ..Default::default()
    };
    listing.begin_search(SnapshotId::Query(1), SearchStart::Input("reports".into()));
    listing
}

#[cfg(test)]
fn deliver_page(
    listing: &mut Listing,
    page: usize,
    result: SearchPage,
) -> Option<Result<(), SearchError>> {
    let request = SearchRequest {
        query_id: listing.displayed.sequence(),
        offset: (page * PAGE) as u32,
        limit: PAGE as u32,
        ..Default::default()
    };
    listing.accept_search_page(&request, Ok(request.reply(Ok(result))))
}

#[test]
fn sort_waits_for_all_native_hits_and_a_new_selection_wins() {
    let page = |number: usize, reversed: bool| SearchPage {
        total: (2 * PAGE) as u32,
        hits: (number * PAGE..(number + 1) * PAGE)
            .map(|i| {
                let n = if reversed { 2 * PAGE - 1 - i } else { i };
                drift_core::v1::SearchHit {
                    path: Some(platform::encode(format!(r"C:\reports\{n}").as_ref())),
                    ..Default::default()
                }
            })
            .collect(),
    };
    for override_selection in [false, true] {
        let mut listing = query_listing();
        assert_eq!(deliver_page(&mut listing, 0, page(0, false)), Some(Ok(())));
        assert_eq!(listing.selection.ordinals, [0]);
        // Select a second result before its page arrives.
        listing.select(PAGE as u64, false, true);
        assert!(listing.search().unwrap().selected_targets().is_none());
        assert_eq!(deliver_page(&mut listing, 1, page(1, false)), None);
        assert_eq!(
            listing.search().unwrap().selected_targets().unwrap().len(),
            2
        );

        listing.begin_search(SnapshotId::Query(2), SearchStart::Sort(Order::Name));
        assert_eq!(deliver_page(&mut listing, 0, page(0, true)), Some(Ok(())));
        assert!(listing.selection.ordinals.is_empty());
        assert!(listing.search().unwrap().selected_targets().is_none());
        if override_selection {
            listing.select(4, false, false);
        }
        listing.source.search_mut().unwrap().pages.clear();
        assert_eq!(deliver_page(&mut listing, 1, page(1, true)), None);
        let expected = if override_selection {
            vec![4]
        } else {
            vec![(PAGE - 1) as u64, (2 * PAGE - 1) as u64]
        };
        assert_eq!(listing.selection.ordinals, expected);
        assert_eq!(
            listing.search().unwrap().selected_targets().unwrap().len(),
            expected.len()
        );
    }
}

#[test]
fn reloaded_page_must_not_select_a_replacement_at_the_same_offset() {
    let mut listing = query_listing();
    let page = |name: &str, hidden: bool| SearchPage {
        total: 2,
        hits: [name, r"D:\kept"]
            .map(|path| drift_core::v1::SearchHit {
                path: Some(platform::encode(path.as_ref())),
                directory: false,
                hidden,
                ..Default::default()
            })
            .into(),
    };
    assert_eq!(
        deliver_page(&mut listing, 0, page(r"C:\old", false)),
        Some(Ok(()))
    );
    listing.select(1, false, true);
    assert_eq!(deliver_page(&mut listing, 0, page(r"C:\old", true)), None);
    assert_eq!(listing.selection.ordinals, [0, 1]);
    assert_eq!(
        listing.search().unwrap().selected_targets().unwrap().len(),
        2
    );
    assert_eq!(deliver_page(&mut listing, 0, page(r"D:\new", true)), None);
    assert!(listing.selection.ordinals.is_empty());
    assert!(listing.search().unwrap().selected_targets().is_none());

    listing.select(1, false, false);
    assert_eq!(
        deliver_page(&mut listing, 0, page("relative", false)),
        Some(Err(SearchError::InvalidResult))
    );
    assert!(listing.selection.ordinals.is_empty());
    assert!(listing.search().unwrap().selected_targets().is_none());
}
