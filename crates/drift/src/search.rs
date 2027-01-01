//! Global searches have their own index order and native paths. An offset
//! identifies a page, never a file to open after an index change.
mod pages;
mod selection;
pub(crate) use selection::HitIdentity;

use crate::listing::{Listing, ListingOrigin, SnapshotId};
use std::{cell::RefCell, ops::Range, path::PathBuf, time::Duration};

use async_channel::Sender;
#[cfg(test)]
use drift_core::v1::SearchPage;
use drift_core::v1::{
    Outcome, SearchError, SearchRequest, SearchResult, SearchStatus, StartSearch, TabRun,
    event::Action, search_request::Order,
};
use gpui_kit::{
    AppContext, Context, Entity, Subscription, Task, Window, component::input::InputState,
};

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

pub struct SearchRow {
    pub item: Hit,
    object: Vec<u8>,
    pub file: std::sync::Arc<crate::listing::Row>,
    pub icon_scan: crate::icons::Scan,
}

enum SearchStart {
    Input(String),
    Reload,
    Observation,
    Sort(Order),
}

#[derive(Default)]
struct PageUpdate {
    load: Option<Result<usize, SearchError>>,
    selection: SelectionChange,
}

#[derive(Default, PartialEq, Eq)]
enum SelectionChange {
    #[default]
    Unchanged,
    Cleared,
    Restored,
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
    pages: pages::Pages,
    selection: selection::Selection,
    select_first: bool,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            first_result: None,
            revision: 0,
            icon_epoch: 0,
            pages: Default::default(),
            selection: Default::default(),
            select_first: true,
        }
    }
}

impl Listing {
    pub(crate) fn context_revision(&self) -> u64 {
        self.search().map_or(self.revision, |s| s.revision)
    }

    fn begin_search(&mut self, snapshot: SnapshotId, reason: SearchStart) {
        let selection = self
            .source
            .search_mut()
            .unwrap()
            .selection
            .restart(&self.selection, &reason);
        let observing = matches!(reason, SearchStart::Observation);
        let select_first = matches!(reason, SearchStart::Input(_))
            || (observing
                && self
                    .search()
                    .is_some_and(|s| s.total().is_none() && s.select_first));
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
            selection,
            ..Default::default()
        };
    }

    // Only the first accepted page or a terminal error changes the session's
    // load state. Subsequent pages can still change the listing selection.
    fn accept_search_page(
        &mut self,
        request: &SearchRequest,
        reply: Result<SearchResult, SearchError>,
    ) -> PageUpdate {
        let page = request.offset as usize / PAGE;
        let search = self.source.search_mut().expect("search snapshot");
        let pages::Accepted {
            first: first_page,
            total,
            invalidated,
        } = match search.receive_page(request, reply) {
            Ok(accepted) => accepted,
            Err(error) => {
                let Some(terminal) = search.fail_page(page, error) else {
                    return PageUpdate::default();
                };
                self.clear_selection();
                return PageUpdate {
                    load: Some(Err(terminal)),
                    selection: SelectionChange::Cleared,
                };
            }
        };
        let mut update = PageUpdate {
            load: first_page.then_some(Ok(total)),
            ..Default::default()
        };
        if invalidated {
            // Never run a command on a surviving subset of the selection.
            self.clear_selection();
            update.selection = SelectionChange::Cleared;
        } else if first_page && search.select_first && total != 0 {
            self.select(0, false, false);
        } else if let Some(selection) = search.selection.restored(request.query_id) {
            self.commit_selection(selection);
            update.selection = SelectionChange::Restored;
        } else if let Some(first) = search.selection.pending()
            && first / PAGE == page
        {
            search.resolve_from(&self.selection, first);
        }
        update
    }
}

impl Search {
    fn first_result(&mut self, original_query_id: u64) -> async_channel::Receiver<FirstPage> {
        let (sender, rx) = async_channel::bounded(1);
        self.first_result = Some(FirstPageListener {
            original_query_id,
            sender,
        });
        rx
    }
}

pub(crate) enum PageDemand {
    Viewport(Range<usize>),
    Selection(usize),
}

enum PageRead {
    Debounced,
    Immediate,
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
            let _ = self.start_search_in(id, start, cx);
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
            // The first focus may follow a background query. Only a dormant
            // saved session still needs a request when its field is mounted.
            let resume = tab
                .search()
                .is_some_and(|s| s.query_id == 0 && !s.query.is_empty());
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
                this.menu.retire();
                if recent {
                    this.filter_recents(id, text, cx);
                } else if global {
                    let _ = this.edit_query(id, text, cx);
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
                } else if resume {
                    let _ = self.start_search_in(id, SearchStart::Reload, cx);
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
            let _ = self.start_search_in(id, SearchStart::Reload, cx);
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
        search.pages.cancel();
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

    pub(crate) fn set_search_query(
        &mut self,
        id: u64,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(TabRun, async_channel::Receiver<FirstPage>), Outcome> {
        if self.host.search.is_none() {
            return Err(Outcome::SearchUnavailable);
        }
        let run = self.edit_query(id, query.to_owned(), cx)?;
        let listing = self.tabs.listing_mut(id).ok_or(Outcome::InvalidState)?;
        // A restored background tab may have no field yet. Its first focus
        // will build the field from the committed query.
        if let Some(field) = &listing.field {
            field.input.update(cx, |input, cx| {
                input.set_value(query.to_owned(), window, cx)
            });
        }
        let first = listing
            .source
            .search_mut()
            .ok_or(Outcome::InvalidState)?
            .first_result(run.generation);
        Ok((run, first))
    }

    fn edit_query(
        &mut self,
        id: u64,
        query: String,
        cx: &mut Context<Self>,
    ) -> Result<TabRun, Outcome> {
        let run = self.start_search_in(id, SearchStart::Input(query), cx)?;
        self.remember_tabs(cx);
        Ok(run)
    }

    pub(crate) fn sort_search(&mut self, order: Order, cx: &mut Context<Self>) {
        let _ = self.start_search_in(self.tabs.active_id(), SearchStart::Sort(order), cx);
    }

    fn start_search_in(
        &mut self,
        id: u64,
        reason: SearchStart,
        cx: &mut Context<Self>,
    ) -> Result<TabRun, Outcome> {
        let previous = self
            .tabs
            .state()
            .tab(id)
            .ok_or(Outcome::TabNotFound)?
            .search()
            .ok_or(Outcome::InvalidEvent)?;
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
        let active = self.tabs.active_id() == id;
        let (session, view) = self.tabs.start_search(StartSearch {
            tab_id: id,
            query,
            order,
            descending,
        })?;
        let snapshot = SnapshotId::Query(session.query_id);
        let run = TabRun {
            tab_id: id,
            generation: session.query_id,
        };
        // A new observation keeps the visible page until its replacement
        // arrives. If the first page is still pending, don't debounce it again.
        let read = match reason {
            SearchStart::Observation if view.search().is_some_and(|s| s.total().is_some()) => {
                PageRead::Replace
            }
            SearchStart::Observation => PageRead::Immediate,
            _ => PageRead::Debounced,
        };
        if !empty && matches!(read, PageRead::Replace) {
            let top = view.scroll.0.borrow().base_handle.top_item();
            let origin = ListingOrigin::new(id, view.displayed);
            let search = view.source.search_mut().unwrap();
            search.pages.replace_at(session, top, |request| {
                Self::load_search_page(origin, request, self.host.search.clone(), read, cx)
            });
            return Ok(run);
        }
        view.begin_search(snapshot, reason);
        if !empty {
            let origin = ListingOrigin::new(id, snapshot);
            view.source
                .search_mut()
                .unwrap()
                .pages
                .load(session, 0, |request| {
                    Self::load_search_page(origin, request, self.host.search.clone(), read, cx)
                });
        }
        if active {
            self.retire_listing_inputs();
        }
        cx.notify();
        Ok(run)
    }

    pub(crate) fn retry_search_pages(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = self.tabs.active_mut().source.search_mut() {
            search.retry_pages();
            self.request_selected_page(cx);
            cx.notify();
        }
    }

    // A selection can span pages outside the viewport. Resume it on input,
    // page completion, retry or return to the tab, never on a repaint.
    pub(crate) fn request_selected_page(&mut self, cx: &mut Context<Self>) {
        if self.page.is_none()
            && let Some(first) = self.active().search().and_then(|s| s.selection.pending())
        {
            self.fetch_pages(PageDemand::Selection(first), cx);
        }
    }

    pub(crate) fn fetch_pages(&mut self, demand: PageDemand, cx: &mut Context<Self>) {
        let id = self.tabs.active_id();
        let Some((tab, view)) = self.tabs.pair_mut(id) else {
            return;
        };
        let Some(session) = tab.search() else { return };
        if session.error().is_some()
            || session.query.is_empty()
            || view.displayed != SnapshotId::Query(session.query_id)
        {
            return;
        }
        let origin = ListingOrigin::new(id, view.displayed);
        let Some(search) = view.source.search_mut() else {
            return;
        };
        let start = |request| {
            Self::load_search_page(
                origin,
                request,
                self.host.search.clone(),
                PageRead::Immediate,
                cx,
            )
        };
        match demand {
            PageDemand::Viewport(rows) => {
                let pending = search.selection.pending();
                let handle = view.scroll.0.borrow();
                let scroll = &handle.base_handle;
                let visible = scroll.top_item()..=scroll.bottom_item();
                search
                    .pages
                    .viewport(session, rows, visible, pending, start);
            }
            PageDemand::Selection(index) => {
                search.pages.load(session, index, start);
            }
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
            if matches!(read, PageRead::Debounced) {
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
                let active = id == this.tabs.active_id();
                let replacing_active = replace && active;
                let Some(view) = this.tabs.at_mut(origin) else {
                    return;
                };
                let menu_rows = if replacing_active {
                    this.menu.selected_rows(&view.selection.ordinals)
                } else {
                    None
                };
                if replace {
                    view.begin_search(SnapshotId::Query(query_id), SearchStart::Observation);
                    if reset_scroll {
                        view.scroll = Default::default();
                    }
                }
                let update = view.accept_search_page(&request, reply);
                if let Some(result) = update.load {
                    let listener = view.source.search_mut().and_then(|s| s.first_result.take());
                    this.tabs.search_status(SearchStatus {
                        tab_id: id,
                        query_id,
                        error: result.err().map(Into::into),
                    });
                    if let Some(listener) = listener {
                        let _ = listener.sender.try_send(FirstPage { query_id, result });
                    }
                }
                if active && update.selection == SelectionChange::Cleared {
                    this.retire_listing_inputs();
                } else if replacing_active {
                    // An observation restores only a complete, identity-checked
                    // selection. Keep the open menu and its original commands.
                    let restored = &this.tabs.active().selection.ordinals;
                    if update.selection == SelectionChange::Restored
                        && menu_rows.is_some_and(|rows| rows.restore(restored))
                    {
                        this.retire_row_interactions();
                    } else {
                        this.retire_listing_inputs();
                    }
                }
                if active {
                    this.request_selected_page(cx);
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
    listing
        .accept_search_page(&request, Ok(request.reply(Ok(result))))
        .load
        .map(|load| load.map(|_| ()))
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
        listing.source.search_mut().unwrap().pages.evict_all();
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
fn search_pickup_rejects_a_new_object_at_the_same_path() {
    let mut listing = query_listing();
    let page = |object| SearchPage {
        total: 1,
        hits: vec![drift_core::v1::SearchHit {
            path: Some(platform::encode(r"C:\reports\same.txt".as_ref())),
            object_id: vec![object],
            ..Default::default()
        }],
    };
    deliver_page(&mut listing, 0, page(1));
    let selection = listing.selection.clone();
    let pressed = listing.search().unwrap().hit(0).unwrap().identity();
    let drag = |listing: &Listing| {
        listing
            .search()
            .unwrap()
            .drag_items(0, &pressed, &selection)
    };
    assert!(drag(&listing).is_some());
    deliver_page(&mut listing, 0, page(1));
    assert!(drag(&listing).is_some());
    deliver_page(&mut listing, 0, page(2));
    assert!(drag(&listing).is_none());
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
