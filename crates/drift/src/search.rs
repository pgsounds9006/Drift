//! Global searches have their own index order and native paths. An offset
//! identifies a page, never a file to open after an index change.
mod recent;
use crate::listing::{ListingOrigin, SnapshotId};
pub(crate) use recent::Recent;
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
    EntrySelection, SearchAvailability, SearchError, SearchPage, SearchRequest, SearchResult,
    SearchStatus, StartSearch, event::Action, search_request::Order,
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
    probe: Option<fn() -> SearchAvailability>,
    start: Box<dyn Fn() -> Option<Sender<Job>>>,
    queue: RefCell<Option<Sender<Job>>>,
}

impl Provider {
    #[cfg(any(feature = "everything", test))]
    pub fn new(
        id: &'static str,
        start: impl Fn() -> Option<Sender<Job>> + 'static,
        probe: Option<fn() -> SearchAvailability>,
    ) -> std::rc::Rc<Self> {
        std::rc::Rc::new(Self {
            id,
            probe,
            start: Box::new(start),
            queue: RefCell::new(None),
        })
    }

    pub fn observe(&self, cx: &Context<Explorer>) -> SearchAvailability {
        let Some(probe) = self.probe else {
            return SearchAvailability::Ready;
        };
        let task = cx.spawn(async move |view, cx| {
            loop {
                let next = cx.background_executor().spawn(async move { probe() }).await;
                if view
                    .update(cx, |view, cx| view.set_search_availability(next, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        });
        cx.on_release(move |_, _| drop(task)).detach();
        SearchAvailability::Unspecified
    }

    fn queue(&self) -> Result<Sender<Job>, SearchError> {
        let mut queue = self.queue.borrow_mut();
        if queue.as_ref().is_none_or(Sender::is_closed) {
            *queue = (self.start)();
        }
        queue.clone().ok_or(SearchError::Disconnected)
    }

    pub async fn request(&self, request: SearchRequest) -> Result<SearchResult, SearchError> {
        let queue = self.queue()?;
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

const PAGE: usize = 128;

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
pub struct SearchRow {
    pub item: Hit,
    pub file: std::sync::Arc<crate::listing::Row>,
}

pub(crate) enum SearchStart {
    Input(String),
    Reload,
    Sort(Order),
}

// Reordering is a new index query. Only pages requested by the viewport
// participate, and no partial set of matches is exposed to file commands.
struct SortSelection {
    wanted: HashMap<Hit, Option<usize>>,
    found: BTreeMap<usize, Hit>,
    anchor: Option<Hit>,
    cursor: Option<Hit>,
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
            let Some(index) = self.wanted.get_mut(&row.item) else {
                continue;
            };
            let next = start + offset;
            if index.is_some_and(|old| old != next) {
                return false;
            }
            *index = Some(next);
            self.found.insert(next, row.item.clone());
        }
        total > PAGE || self.found.len() == self.wanted.len()
    }
}

fn changed_page(selected: &BTreeMap<usize, Hit>, start: usize, rows: &[SearchRow]) -> bool {
    selected
        .range(start..start + PAGE)
        .any(|(&i, item)| rows.get(i - start).map(|row| &row.item) != Some(item))
}

pub struct Search {
    revision: u64,
    pub total: Option<usize>,
    pub selected: BTreeMap<usize, Hit>,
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
            revision: 0,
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

impl crate::listing::Listing {
    pub(crate) fn context_revision(&self) -> u64 {
        self.search().map_or(self.revision, |s| s.revision)
    }
}

impl Search {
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

    fn fail(&mut self, page: usize, error: SearchError) -> bool {
        self.sort_selection = None;
        if self.total.is_some()
            && matches!(
                error,
                SearchError::Unavailable | SearchError::Disconnected | SearchError::TimedOut
            )
        {
            self.failed_pages.insert(page);
            return false;
        }
        self.revision += 1;
        self.total = None;
        self.pages.clear();
        self.loading.clear();
        self.selected.clear();
        self.failed_pages.clear();
        true
    }

    fn selected_hits(&self) -> Option<impl Iterator<Item = &Hit>> {
        if self.selected.is_empty() || self.pending_selection.is_some() {
            return None;
        }
        Some(self.selected.values())
    }

    pub(crate) fn single_hit(&self) -> Option<&Hit> {
        self.selection_status().ok()?;
        if self.selected.len() != 1 {
            return None;
        }
        self.selected.values().next()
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
        if selection.contains(index as u64) {
            self.selected_targets()
        } else {
            Some(vec![crate::filesystem::item_target(
                &hit.path,
                hit.directory,
            )])
        }
    }

    pub fn hit(&self, index: usize) -> Option<&SearchRow> {
        self.pages.peek(&(index / PAGE))?.get(index % PAGE)
    }

    // The list owns membership. Retain resolved paths across page eviction,
    // and never execute an action with a partially resolved selection.
    pub(crate) fn resolve_selection(&mut self, selection: &EntrySelection) {
        self.sort_selection = None;
        self.revision += 1;
        self.selected
            .retain(|&index, _| selection.contains(index as u64));
        self.resolve_from(selection, 0);
    }

    // Ordinals are sorted. When a page arrives, skip the already resolved
    // prefix instead of rescanning the entire selection for every page.
    fn resolve_from(&mut self, selection: &EntrySelection, first: usize) {
        self.pending_selection = None;
        let start = selection.ordinals.partition_point(|&id| id < first as u64);
        for &ordinal in &selection.ordinals[start..] {
            let index = ordinal as usize;
            if self.selected.contains_key(&index) {
                continue;
            }
            if let Some(hit) = self.hit(index) {
                self.selected.insert(index, hit.item.clone());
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
        let ordinal = |hit: Hit| {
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
        if stale {
            // Executing on the remaining subset could silently change the user's command.
            self.revision += 1;
            self.selected.clear();
        }
        self.pages.put(page, hits);
        if self.total.is_none() {
            self.revision += 1;
        }
        self.total = Some(total);
        Ok(stale)
    }
}

impl Explorer {
    pub fn set_search_availability(&mut self, state: SearchAvailability, cx: &mut Context<Self>) {
        if self.search_availability == state {
            return;
        }
        self.search_availability = state;
        // The old worker may still point at a previous instance of the indexer.
        if let Some(provider) = &self.host.search {
            provider.queue.borrow_mut().take();
        }
        if matches!(self.notice, Some(crate::explorer::Notice::SearchHint)) {
            self.notice = None;
        }
        cx.notify();
    }

    pub fn focus_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.session.active_tab_id;
        let global = self.active().is_query_tab();
        let recent = self.is_recent();
        let view = self.listings.get_mut(&id).unwrap();
        if view.field.is_none() {
            let placeholder = if recent {
                self.locale.text(text::HISTORY_FILTER)
            } else {
                query_placeholder(self.locale, global)
            };
            let restored = self
                .session
                .active_tab()
                .and_then(|t| t.search())
                .map(|s| s.query.clone());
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
                if this.session.active_tab_id != id || text == &previous {
                    return;
                }
                previous = text.clone();
                let text = text.to_string();
                this.pressed = None;
                this.area = None;
                this.menu_session = None;
                if recent {
                    this.filter_recents(id, text, cx);
                } else if global {
                    this.start_search_in(id, SearchStart::Input(text), cx);
                    this.remember_tabs(cx);
                } else {
                    this.listings.get_mut(&id).unwrap().filter_by(text, id, cx);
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
        self.listings[&id]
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
        let id = self.session.active_tab_id;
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
            if self.session.tabs.len() == 1 {
                self.new_tab(window, cx);
            }
            self.dispatch(Action::CloseTab(id), window, cx);
        } else {
            self.listings.get_mut(&id).unwrap().end_filter();
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub fn refresh_search(&mut self, origin: ListingOrigin, cx: &mut Context<Self>) {
        let id = origin.tab();
        if let Some(view) = self.listings.get(&id)
            && view.displayed == origin.snapshot()
            && view.search().is_some()
        {
            // A reload, including after a cancelled delete, is not a new user query.
            self.start_search_in(id, SearchStart::Reload, cx);
        }
    }

    pub(crate) fn start_search_in(&mut self, id: u64, reason: SearchStart, cx: &mut Context<Self>) {
        let Some(previous) = self.session.tab(id).and_then(|t| t.search()) else {
            return;
        };
        let (query, order, descending) = match &reason {
            SearchStart::Input(text) => {
                (text.trim().to_owned(), previous.order, previous.descending)
            }
            SearchStart::Reload => (previous.query.clone(), previous.order, previous.descending),
            SearchStart::Sort(order) => (
                previous.query.clone(),
                *order as i32,
                previous.order() == *order && !previous.descending,
            ),
        };
        let empty = query.is_empty();
        if self
            .reduce(Action::StartSearch(StartSearch {
                tab_id: id,
                query,
                order,
                descending,
            }))
            .is_none()
        {
            return;
        }
        let view = self.listings.get_mut(&id).unwrap();
        let sort_selection = match reason {
            SearchStart::Sort(_) => {
                SortSelection::capture(view.source.search_mut().unwrap(), &view.selection)
            }
            _ => None,
        };
        view.begin_snapshot(SnapshotId::Query(self.session.last_id));
        view.scroll = Default::default();
        let revision = view.context_revision();
        *view.source.search_mut().unwrap() = Search {
            revision,
            select_first: matches!(reason, SearchStart::Input(_)),
            sort_selection,
            ..Default::default()
        };
        if !empty {
            self.fetch_pages_in(id, 0..1, cx);
        }
        cx.notify();
    }

    pub fn fetch_pages(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.fetch_pages_in(self.session.active_tab_id, range, cx);
    }

    fn fetch_pages_in(&mut self, id: u64, range: Range<usize>, cx: &mut Context<Self>) {
        let view = self.listings.get_mut(&id).unwrap();
        let Some(search) = view.source.search_mut() else {
            return;
        };
        let Some(session) = self.session.tab(id).and_then(|t| t.search()) else {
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
            let provider = self.host.search.clone();
            let debounce = search.total.is_none();
            let task = cx.spawn(async move |this, cx| {
                if debounce {
                    cx.background_executor()
                        .timer(Duration::from_millis(140))
                        .await;
                }
                let reply = match provider {
                    Some(provider) => provider.request(request.clone()).await,
                    None => Err(SearchError::Unavailable),
                };
                let _ = this.update(cx, |this, cx| {
                    let Some(view) = this.listings.get_mut(&id) else {
                        return;
                    };
                    if view.displayed != SnapshotId::Query(query_id) {
                        return;
                    }
                    let Some(search) = view.source.search_mut() else {
                        return;
                    };
                    search.loading.remove(&page);
                    let first_page = search.total.is_none();
                    let initial = first_page && search.select_first;
                    let result =
                        reply.and_then(|result| search.accept(page, request.check_page(&result)?));
                    match result {
                        Err(error) => {
                            if search.fail(page, error) {
                                view.clear_selection();
                                this.reduce(Action::SearchStatus(SearchStatus {
                                    tab_id: id,
                                    query_id,
                                    error: Some(error.into()),
                                }));
                            }
                        }
                        Ok(true) => view.clear_selection(),
                        Ok(false) if initial && search.total != Some(0) => {
                            view.select(0, false, false)
                        }
                        Ok(false) if let Some(selection) = search.sorted_selection(query_id) => {
                            view.commit_selection(selection)
                        }
                        Ok(false)
                            if let Some(first) = search.pending_selection
                                && first / PAGE == page =>
                        {
                            search.revision += 1;
                            search.resolve_from(&view.selection, first)
                        }
                        Ok(false) => {}
                    }
                    if first_page && result.is_ok() {
                        this.reduce(Action::SearchStatus(SearchStatus {
                            tab_id: id,
                            query_id,
                            error: None,
                        }));
                    }
                    cx.notify();
                });
            });
            search.loading.insert(page, task);
        }
    }

    pub fn reveal_hit(&mut self, hit: Hit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = platform::parent(&hit.path) {
            self.dispatch(Action::OpenTab(location(&parent)), window, cx);
            let view = self.listings.get_mut(&self.session.active_tab_id).unwrap();
            if view.scan.is_some() {
                view.reveal = Some(hit);
            }
        } else {
            self.open_item(hit.path, hit.directory, window, cx);
        }
    }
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
    let mut old = Search::default();
    let selection = EntrySelection {
        ordinals: vec![0, PAGE as u64],
        ..Default::default()
    };
    old.accept(0, &page(0, false)).unwrap();
    old.accept(1, &page(1, false)).unwrap();
    for override_selection in [false, true] {
        old.resolve_selection(&selection);
        let mut sorted = Search {
            sort_selection: SortSelection::capture(&mut old, &selection),
            ..Default::default()
        };
        sorted.accept(0, &page(0, true)).unwrap();
        assert!(sorted.sorted_selection(2).is_none() && sorted.selected_targets().is_none());
        if override_selection {
            sorted.resolve_selection(&EntrySelection {
                ordinals: vec![4],
                ..Default::default()
            });
        }
        sorted.pages.clear();
        sorted.accept(1, &page(1, true)).unwrap();
        let rebound = sorted.sorted_selection(2);
        if override_selection {
            assert!(rebound.is_none());
            assert_eq!(sorted.selected.keys().copied().collect::<Vec<_>>(), [4]);
        } else {
            assert_eq!(
                rebound.unwrap().ordinals,
                [(PAGE - 1) as u64, (2 * PAGE - 1) as u64]
            );
            assert_eq!(sorted.selected_targets().unwrap().len(), 2);
        }
    }
}

#[test]
fn reloaded_page_must_not_select_a_replacement_at_the_same_offset() {
    let mut search = Search::default();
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
    search.accept(0, &page(r"C:\old", false)).unwrap();
    search.resolve_selection(&drift_core::v1::EntrySelection {
        ordinals: vec![0, 1],
        ..Default::default()
    });
    search.accept(0, &page(r"C:\old", true)).unwrap();
    assert_eq!(search.selected_targets().unwrap().len(), 2);
    search.accept(0, &page(r"D:\new", true)).unwrap();
    assert!(search.selected_targets().is_none());
    assert_eq!(
        search.accept(0, &page("relative", false)),
        Err(SearchError::InvalidResult)
    );
}
