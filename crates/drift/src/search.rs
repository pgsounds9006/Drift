//! Global searches have their own index order and native paths. An offset
//! identifies a page, never a file to open after an index change.
mod recent;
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
    SearchAvailability, SearchError, SearchRequest, SearchResult, event::Action, tab::Load,
};
use gpui_kit::{
    AppContext, Context, Entity, ScrollStrategy, Subscription, Task, Window,
    component::input::InputState,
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
    pub hidden: bool,
    pub may_be_placeholder: bool,
}

pub struct Search {
    revision: u64,
    pub query: String,
    pub total: Option<usize>,
    pub(crate) recent: Option<Vec<(SearchRow, i64)>>,
    pub error: Option<SearchError>,
    pub selected: BTreeMap<usize, Hit>,
    cursor: Option<usize>,
    pending_selection: Option<usize>,
    select_first: bool,
    pages: LruCache<usize, Vec<SearchRow>>,
    loading: HashMap<usize, Task<()>>,
    failed_pages: HashSet<usize>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            revision: 0,
            query: String::new(),
            total: None,
            recent: None,
            error: None,
            selected: BTreeMap::new(),
            cursor: None,
            pending_selection: None,
            select_first: true,
            pages: LruCache::new(NonZeroUsize::new(8).unwrap()),
            loading: HashMap::new(),
            failed_pages: HashSet::new(),
        }
    }
}

impl crate::listing::Listing {
    pub(crate) fn context_revision(&self) -> u64 {
        self.search.as_ref().map_or(self.revision, |s| s.revision)
    }

    fn replace_search(&mut self, mut next: Search) {
        // Rebuilding the recent-folders list can move a selected path to another row.
        let changed = self.search.as_ref().is_none_or(|old| {
            old.context_query() != next.context_query()
                || old.recent.is_some() != next.recent.is_some()
                || old.selection_status() != next.selection_status()
                || old.selected.values().collect::<HashSet<_>>()
                    != next.selected.values().collect::<HashSet<_>>()
        });
        next.revision = self.context_revision() + u64::from(changed);
        self.search = Some(next);
    }
}

impl Search {
    pub(crate) fn context_query(&self) -> String {
        if self.recent.is_some() {
            self.query.trim().to_lowercase()
        } else {
            self.query.clone()
        }
    }

    pub(crate) fn selection_status(
        &self,
    ) -> Result<(), drift_core::v1::SelectionUnavailableReason> {
        use drift_core::v1::SelectionUnavailableReason::*;
        if self.error.is_some()
            || self
                .pending_selection
                .is_some_and(|i| self.failed_pages.contains(&(i / PAGE)))
        {
            return Err(Unresolved);
        }
        if self.pending_selection.is_some() || (self.total.is_none() && !self.query.is_empty()) {
            return Err(Pending);
        }
        Ok(())
    }

    pub(crate) fn restored(query: String) -> Self {
        Self {
            query,
            ..Default::default()
        }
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

    fn fail(&mut self, page: usize, error: SearchError) {
        if self.total.is_some()
            && matches!(
                error,
                SearchError::Unavailable | SearchError::Disconnected | SearchError::TimedOut
            )
        {
            self.failed_pages.insert(page);
            return;
        }
        self.revision += 1;
        self.error = Some(error);
        self.loading.clear();
        self.selected.clear();
        self.failed_pages.clear();
    }

    fn selected_hits(&self) -> Option<impl Iterator<Item = &Hit>> {
        if self.selected.is_empty() || self.pending_selection.is_some() || self.error.is_some() {
            return None;
        }
        Some(self.selected.values())
    }

    pub fn selected_targets(&self) -> Option<Vec<drift_core::v1::ItemTarget>> {
        Some(
            self.selected_hits()?
                .map(|hit| crate::filesystem::item_target(&hit.path, hit.directory))
                .collect(),
        )
    }

    pub fn drag_paths(&self, index: usize, hit: &Hit) -> Option<Vec<(PathBuf, bool)>> {
        if self.hit(index).map(|row| &row.item) != Some(hit) {
            return None;
        }
        if self.selected.get(&index) == Some(hit) {
            Some(
                self.selected_hits()?
                    .map(|item| (item.path.clone(), item.directory))
                    .collect(),
            )
        } else {
            Some(vec![(hit.path.clone(), hit.directory)])
        }
    }

    pub fn hit(&self, index: usize) -> Option<&SearchRow> {
        if let Some(rows) = &self.recent {
            return rows.get(index).map(|(row, _)| row);
        }
        self.pages.peek(&(index / PAGE))?.get(index % PAGE)
    }

    pub fn select(&mut self, index: usize, toggle: bool) {
        if toggle
            || self.pending_selection.is_some()
            || self.selected.len() != 1
            || !self.selected.contains_key(&index)
        {
            self.revision += 1;
        }
        self.cursor = Some(index);
        self.pending_selection = None;
        if !toggle {
            self.selected.clear();
        }
        if self.selected.remove(&index).is_some() {
            return;
        }
        if let Some(hit) = self.hit(index) {
            self.selected.insert(index, hit.item.clone());
        } else {
            self.pending_selection = Some(index);
        }
    }

    fn accept(&mut self, page: usize, result: SearchResult) -> Result<(), SearchError> {
        if let Some(code) = result.error {
            return Err(SearchError::try_from(code).unwrap_or_default());
        }
        let total = result.total as usize;
        if result.offset as usize != page * PAGE
            || result.hits.len() != total.saturating_sub(page * PAGE).min(PAGE)
            || self.total.is_some_and(|old| old != total)
        {
            return Err(SearchError::InvalidResult);
        }
        let mut hits = Vec::with_capacity(result.hits.len());
        for hit in result.hits {
            let path = hit
                .path
                .as_ref()
                .and_then(platform::decode)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or(SearchError::InvalidResult)?;
            hits.push(SearchRow {
                item: Hit {
                    path,
                    directory: hit.directory,
                },
                hidden: hit.hidden,
                may_be_placeholder: hit.may_be_placeholder,
            });
        }
        // A live index can change between pages, even with the same count.
        // Never transfer a previous selection to a different file.
        let start = page * PAGE;
        if self
            .selected
            .range(start..start + PAGE)
            .any(|(&i, item)| hits.get(i - start).map(|row| &row.item) != Some(item))
        {
            // Executing on the remaining subset could silently change the user's command.
            self.revision += 1;
            self.selected.clear();
        }
        self.pages.put(page, hits);
        if self.total.is_none() && self.select_first && total > 0 {
            self.select(0, false);
        } else if let Some(i) = self.pending_selection
            && i / PAGE == page
        {
            self.select(i, false);
        }
        if self.total.is_none() && !self.query.is_empty() {
            self.revision += 1;
        }
        self.total = Some(total);
        Ok(())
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
        let global = self.session.active_tab().unwrap().is_virtual();
        let recent = self.is_recent();
        let view = self.listings.get_mut(&id).unwrap();
        if view.field.is_none() {
            let placeholder = if recent {
                self.locale.text(text::HISTORY_FILTER)
            } else {
                query_placeholder(self.locale, global)
            };
            let restored = view.search.as_ref().map(|s| s.query.clone());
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
                    this.start_search_in(id, text, true, cx);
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
                view.request_id = id;
                if recent {
                    self.filter_recents(id, String::new(), cx);
                } else if let Some(text) = restored {
                    self.start_search_in(id, text, false, cx);
                } else {
                    view.search = Some(Search::default());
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
        if self.active().search.is_some() {
            if self.session.tabs.len() == 1 {
                self.dispatch(Action::OpenTab(location(&self.path())), window, cx);
            }
            self.dispatch(Action::CloseTab(id), window, cx);
        } else {
            self.listings.get_mut(&id).unwrap().end_filter();
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub fn refresh_search(&mut self, id: u64, request: u64, cx: &mut Context<Self>) {
        if let Some(view) = self.listings.get(&id)
            && view.displayed_request == request
            && let Some(search) = &view.search
            && search.recent.is_none()
        {
            // A reload, including after a cancelled delete, is not a new user query.
            self.start_search_in(id, search.query.clone(), false, cx);
        }
    }

    fn start_search_in(
        &mut self,
        id: u64,
        text: String,
        select_first: bool,
        cx: &mut Context<Self>,
    ) {
        let view = self.listings.get_mut(&id).unwrap();
        self.next_query += 1;
        view.displayed_request = self.next_query;
        view.scroll = Default::default();
        let query = text.trim().to_owned();
        let empty = query.is_empty();
        view.replace_search(Search {
            query,
            select_first,
            ..Default::default()
        });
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
        let Some(search) = view.search.as_mut() else {
            return;
        };
        if search.recent.is_some() || range.is_empty() || search.error.is_some() {
            return;
        }
        let query_id = view.displayed_request;
        let pages = range.start / PAGE..=(range.end - 1) / PAGE;
        if search.total.is_some() {
            // Measuring row zero is not a request to jump back to the start.
            if range == (0..1) {
                return;
            }
            // A cached frame can render the viewport in several disjoint runs.
            let handle = view.scroll.0.borrow();
            let scroll = &handle.base_handle;
            let visible = scroll.top_item() / PAGE..=scroll.bottom_item() / PAGE;
            let needed = |page: &usize| visible.contains(page) || pages.contains(page);
            search.loading.retain(|page, _| needed(page));
            search.failed_pages.retain(needed);
        }
        for page in pages {
            if search.pages.get(&page).is_some()
                || search.loading.contains_key(&page)
                || search.failed_pages.contains(&page)
            {
                continue;
            }
            let request = SearchRequest {
                query_id,
                query: search.query.clone(),
                offset: (page * PAGE) as u32,
                limit: PAGE as u32,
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
                    Some(provider) => provider.request(request).await,
                    None => Err(SearchError::Unavailable),
                };
                let _ = this.update(cx, |this, cx| {
                    let Some(view) = this.listings.get_mut(&id) else {
                        return;
                    };
                    if view.displayed_request != query_id {
                        return;
                    }
                    let Some(search) = view.search.as_mut() else {
                        return;
                    };
                    search.loading.remove(&page);
                    let result = reply.and_then(|result| {
                        if result.query_id != query_id {
                            return Err(SearchError::InvalidResult);
                        }
                        search.accept(page, result)
                    });
                    if let Err(error) = result {
                        search.fail(page, error);
                    }
                    cx.notify();
                });
            });
            search.loading.insert(page, task);
        }
    }

    pub fn step_result(&mut self, down: bool, cx: &mut Context<Self>) {
        let view = self.listings.get_mut(&self.session.active_tab_id).unwrap();
        let Some(search) = &mut view.search else {
            return;
        };
        let count = search.total.unwrap_or(0);
        if count == 0 {
            return;
        }
        let next = match search.cursor {
            None => 0,
            Some(i) if down => (i + 1).min(count - 1),
            Some(i) => i.saturating_sub(1),
        };
        search.select(next, false);
        view.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub fn open_result(&mut self, reveal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &self.active().search else {
            return;
        };
        if search.selected.len() != 1 || search.error.is_some() {
            return;
        }
        let hit = search.selected.first_key_value().unwrap().1.clone();
        if reveal {
            self.reveal_hit(hit, window, cx);
        } else if search.recent.is_some() {
            self.open_recent_folder(hit.path, window, cx);
        } else {
            self.open_item(hit.path, hit.directory, window, cx);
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
fn reloaded_page_must_not_select_a_replacement_at_the_same_offset() {
    let mut search = Search::default();
    let page = |name: &str, hidden: bool| SearchResult {
        total: 2,
        hits: [name, r"D:\kept"]
            .map(|path| drift_core::v1::SearchHit {
                path: Some(platform::encode(path.as_ref())),
                directory: false,
                hidden,
                ..Default::default()
            })
            .into(),
        ..Default::default()
    };
    search.accept(0, page(r"C:\old", false)).unwrap();
    search.select(1, true);
    search.accept(0, page(r"C:\old", true)).unwrap();
    assert_eq!(search.selected_targets().unwrap().len(), 2);
    search.accept(0, page(r"D:\new", true)).unwrap();
    assert!(search.selected_targets().is_none());
    assert_eq!(
        search.accept(0, page("relative", false)),
        Err(SearchError::InvalidResult)
    );
}
