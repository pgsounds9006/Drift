mod controls;
mod file_action;
mod rename;
mod tabs;
mod transfer;
pub(crate) use controls::control_name;
pub(crate) use file_action::FileAction;
pub(crate) use tabs::TabMemory;

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

use drift_core::{
    InternalUri, transition,
    v1::{
        ActionError, ActionResult, DirectoryError, DirectoryEvent, Empty, Event, ListDirectory,
        Outcome, SearchAvailability, SessionState, Shortcut, ShortcutDrag, ShortcutEdit,
        ShortcutOutcome, Shortcuts, SnapshotRef, directory_event::Update, effect::Command,
        event::Action, shortcut_edit::Operation,
    },
};
use gpui_kit::{
    AppContext, ClickEvent, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseMoveEvent,
    Pixels, Point, ScrollStrategy, Subscription, Task, UniformListScrollHandle, Window,
    component::input::{InputEvent, InputState},
};

use crate::{
    filesystem::{self, location},
    listing::{self, Column, Listing, Rows},
    localization::{Locale, Message, text},
    settings::Settings,
};

#[derive(Clone)]
pub enum Notice {
    SearchHint,
    Copied,
    Message(Message),
    Error(Message),
}

fn action_message(error: ActionError) -> Message {
    match error {
        ActionError::InvalidInput => text::ACTION_INVALID,
        ActionError::NotFound => text::ACTION_NOT_FOUND,
        ActionError::AccessDenied => text::ACTION_DENIED,
        ActionError::NoAssociation => text::ACTION_NO_ASSOCIATION,
        ActionError::Unavailable => text::ACTION_UNAVAILABLE,
        ActionError::ExpiredChoice => text::ACTION_EXPIRED,
        ActionError::Disabled => text::ACTION_DISABLED,
        ActionError::NoSubmenu => text::ACTION_NO_SUBMENU,
        ActionError::Interrupted => text::ACTION_INTERRUPTED,
        _ => text::ACTION_FAILED,
    }
}

fn storage_notice(error: ActionError) -> Notice {
    let message = match error {
        ActionError::InvalidData => text::SHORTCUTS_INVALID_DATA,
        ActionError::AccessDenied => text::SHORTCUTS_DENIED,
        ActionError::Conflict => text::SHORTCUTS_CONFLICT,
        _ => text::SHORTCUTS_SAVE_FAILED,
    };
    Notice::Error(message)
}

pub struct Explorer {
    pub session: SessionState,
    pub(crate) tab_memory: Option<TabMemory>,
    pub listings: HashMap<u64, Listing>,
    pub tab_scroll: UniformListScrollHandle,
    pub tab_buttons: crate::view::TabButtons,
    pub panes: crate::view::PaneWidths,
    pub(crate) column_drag: Option<crate::view::columns::ColumnDrag>,
    pub page: Option<InternalUri>,
    return_focus: Option<FocusHandle>,
    pub category_scroll: UniformListScrollHandle,
    pub(crate) recent: crate::search::Recent,
    pub(crate) add_menu: crate::view::AddMenu,
    pub settings: Settings,
    pub locale: Locale,
    pub host: filesystem::Host,
    pub search_availability: SearchAvailability,
    pub tree: crate::tree::FolderTree,
    cut_keys: HashSet<Vec<u8>>,
    pub address: Entity<InputState>,
    pub(crate) rename: Option<rename::Edit>,
    pub focus: FocusHandle,
    pub(crate) type_ahead: crate::view::TypeAhead,
    pub notice: Option<Notice>,
    pub pressed: Option<drift_core::v1::EntryPress>,
    pub area: Option<crate::view::SelectionArea>,
    pub address_pressed: bool,
    pub address_hover: Option<Range<usize>>,
    pub(crate) next_snapshot: u64,
    pub(crate) next_query: u64,
    _input_subscription: Subscription,
    notice_timer: Option<Task<()>>,
    clipboard_reply: Option<Task<()>>,
    queued_paste: Option<PathBuf>,
    open_reply: Option<Task<()>>,
    transfers_in_flight: usize,
    deleting: bool,
    pub progress: crate::feedback::Progress,
    /// A second pointing device can indicate a row without moving the OS pointer.
    pub pointer: Option<Point<Pixels>>,
    pub shortcut_drag: Option<ShortcutDrag>,
    pub tab_drop: Option<drift_core::v1::MoveTab>,
    pub insertion: Option<crate::tree::Insertion>,
    pub edge_scroll: Option<Task<()>>,
    pub menu_session: Option<crate::menu::MenuSession>,
}

impl Explorer {
    pub fn new(
        folders: Vec<PathBuf>,
        mut host: filesystem::Host,
        recent: crate::search::Recent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shortcuts = match host.shortcuts.as_mut() {
            Some(file) => file.load(),
            None => Ok(Default::default()),
        };
        let settings = Settings::load(host.shortcuts.as_ref());
        settings.configure_updates(cx);
        let read_error = shortcuts.as_ref().err().copied();
        let mut view = Self::from_snapshot(host, shortcuts.unwrap_or_default(), window, cx);
        view.settings = settings;
        view.locale = Locale::from_preference(&view.settings.values.ui_language);
        view.locale.activate_components();
        view.recent = recent;
        view.open_tabs(folders, window, cx);
        if let Some(error) = read_error {
            let notice = match error {
                ActionError::InvalidData | ActionError::AccessDenied => storage_notice(error),
                _ => Notice::Error(text::SHORTCUTS_READ_FAILED),
            };
            view.notify(notice, cx);
        }
        view.apply_appearance(window, cx);
        cx.observe_global_in::<crate::theme::SystemAppearance>(window, |this, window, cx| {
            this.apply_appearance(window, cx);
        })
        .detach();
        view
    }

    pub fn from_snapshot(
        host: filesystem::Host,
        shortcuts: Shortcuts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(
            &address,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = input.read(cx).value();
                    this.submit_address(&text, window, cx);
                }
                InputEvent::Focus => {
                    this.address_hover = None;
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.reset_address(window, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        Self {
            session: SessionState::default(),
            tab_memory: None,
            listings: HashMap::new(),
            tab_scroll: UniformListScrollHandle::new(),
            tab_buttons: Default::default(),
            panes: Default::default(),
            column_drag: None,
            page: None,
            return_focus: None,
            category_scroll: UniformListScrollHandle::new(),
            recent: Default::default(),
            add_menu: Default::default(),
            settings: Settings::default(),
            locale: Locale::english(),
            tree: crate::tree::FolderTree::new(&host.places, shortcuts, cx),
            cut_keys: HashSet::new(),
            search_availability: host
                .search
                .as_ref()
                .map_or(SearchAvailability::Disabled, |provider| {
                    provider.observe(cx)
                }),
            host,
            address,
            rename: None,
            focus: cx.focus_handle(),
            type_ahead: Default::default(),
            notice: None,
            pressed: None,
            area: None,
            address_pressed: false,
            address_hover: None,
            next_snapshot: 0,
            next_query: 0,
            _input_subscription: subscription,
            notice_timer: None,
            clipboard_reply: None,
            queued_paste: None,
            open_reply: None,
            transfers_in_flight: 0,
            deleting: false,
            progress: Default::default(),
            pointer: None,
            shortcut_drag: None,
            tab_drop: None,
            menu_session: None,
            insertion: None,
            edge_scroll: None,
        }
    }

    pub fn path(&self) -> PathBuf {
        self.session
            .active_tab()
            .and_then(|tab| tab.location())
            .and_then(filesystem::path)
            .expect("Drift opens filesystem locations")
    }

    pub fn active(&self) -> &Listing {
        &self.listings[&self.session.active_tab_id]
    }

    // Keep the tab strip at the same fitted width when a page covers this tab.
    pub fn tab_has_tree(&self) -> bool {
        self.active().search.is_none()
    }

    pub fn show_page(
        &mut self,
        page: Option<InternalUri>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if page == Some(InternalUri::History) {
            self.dispatch(Action::OpenRecent(Empty {}), window, cx);
            return;
        }
        self.add_menu = Default::default();
        self.recent.confirm_clear = false;
        self.type_ahead = Default::default();
        self.menu_session = None;
        self.area = None;
        self.pressed = None;
        self.clear_drag();
        self.address_pressed = false;
        self.notice = None;
        if let Some(index) = page.and_then(crate::view::category_index) {
            self.category_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        // Only the first page covers the tab. Retain its keyboard target across
        // category changes so a selected file still owns Ctrl+C/X on return.
        if self.page.is_none() && page.is_some() {
            let tree = self.tree.state.read(cx).focus_handle(cx);
            let query = self
                .active()
                .field
                .as_ref()
                .map(|field| field.input.read(cx).focus_handle(cx));
            self.return_focus = Some(
                query
                    .into_iter()
                    .chain([tree])
                    .find(|handle| handle.is_focused(window))
                    .unwrap_or_else(|| self.focus.clone()),
            );
        }
        self.page = page;
        if page == Some(InternalUri::Settings) {
            self.configure_launch(None, cx);
            self.configure_quick(None, cx);
        }
        self.appearance_controls(page, window, cx);
        self.reset_address(window, cx);
        if page.is_none()
            && let Some(focus) = self.return_focus.take()
        {
            focus.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub fn submit_address(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let entered = crate::platform::address_input(text);
        if InternalUri::has_scheme(entered) {
            if let Some(page) = InternalUri::parse(entered) {
                self.show_page(Some(page), window, cx);
            } else {
                self.notify(Notice::Error(text::ADDRESS_INVALID), cx);
            }
            return;
        }
        if entered.is_empty() {
            self.notify(Notice::Error(text::PATH_REQUIRED), cx);
            return;
        }
        let current = self.path();
        // An unchanged, lossy display label must never replace a native name.
        if self.active().search.is_none() && text == current.to_string_lossy() {
            if self.page.is_some() {
                self.show_page(None, window, cx);
            } else {
                self.dispatch(Action::Refresh(Empty {}), window, cx);
            }
            return;
        }
        let path = crate::platform::resolve(Some(&current), Path::new(entered));
        self.dispatch(Action::Navigate(location(&path)), window, cx);
    }

    fn reset_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address_hover = None;
        let text = match self.page {
            Some(page) => page.as_str().to_owned(),
            None => self.path().to_string_lossy().into_owned(),
        };
        self.address.update(cx, |input, cx| {
            let end = text.len();
            input.set_value(text, window, cx);
            input.set_selected_range(end..end, cx);
        });
    }

    fn edit_address(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.address.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    pub fn address_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.address.read(cx);
        let hover = if self.page.is_none()
            && event.pressed_button.is_none()
            && !input.focus_handle(cx).is_focused(window)
            && input.selected_range().is_empty()
        {
            ancestor_at(&self.path(), input, event.position).map(|(_, range)| range)
        } else {
            None
        };
        if hover != self.address_hover {
            self.address_hover = hover;
            cx.notify();
        }
    }

    pub fn address_click(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !std::mem::take(&mut self.address_pressed) {
            return;
        }
        if let ClickEvent::Mouse(click) = event {
            let delta = click.up.position - click.down.position;
            if delta.x.abs() >= gpui_kit::px(3.) || delta.y.abs() >= gpui_kit::px(3.) {
                return;
            }
        }
        let input = self.address.read(cx);
        if !input.selected_range().is_empty() {
            return;
        }
        if self.page.is_none()
            && let Some((target, _)) = ancestor_at(&self.path(), input, event.position())
        {
            self.dispatch(Action::Navigate(location(&target)), window, cx);
        } else {
            self.edit_address(window, cx);
        }
    }

    pub fn pending(&self) -> bool {
        if self.page.is_some() {
            return false;
        }
        self.transfers_in_flight > 0
            || self.open_reply.is_some()
            || self.clipboard_reply.is_some()
            || self.active().search.as_ref().is_some_and(|s| s.pending())
            || (self.tab_has_tree() && self.tree.is_loading())
            || matches!(
                self.session.active_tab().unwrap().load,
                Some(drift_core::v1::tab::Load::Pending(_))
            )
            || self.menu_session.as_ref().is_some_and(|m| m.is_loading())
    }

    pub fn notify(&mut self, notice: Notice, cx: &mut Context<Self>) {
        self.notice = Some(notice.clone());
        let duration = match notice {
            Notice::Copied | Notice::Message(_) => Duration::from_millis(1800),
            Notice::SearchHint => Duration::from_secs(4),
            Notice::Error(_) => Duration::from_secs(5),
        };
        self.notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn icon_opacity(&self, path: &Path, hidden: bool) -> f32 {
        if hidden
            || (!self.cut_keys.is_empty()
                && self.cut_keys.contains(&crate::platform::path_key(path)))
        {
            0.5
        } else {
            1.0
        }
    }

    pub fn replace_cut_items(&mut self, items: drift_core::v1::CutItems, cx: &mut Context<Self>) {
        let keys = items.keys.into_iter().collect();
        if self.cut_keys != keys {
            self.cut_keys = keys;
            cx.notify();
        }
    }

    pub fn put_shortcut(&mut self, path: &Path, gap: usize, cx: &mut Context<Self>) {
        self.apply_shortcut(
            ShortcutEdit {
                target: Some(crate::tree::shortcut(path)),
                operation: Some(Operation::Put(gap as u64)),
            },
            cx,
        );
    }

    pub fn unpin(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.apply_shortcut(
            ShortcutEdit {
                target: Some(crate::tree::shortcut(path)),
                operation: Some(Operation::Remove(Empty {})),
            },
            cx,
        );
    }

    pub fn apply_shortcut(&mut self, edit: ShortcutEdit, cx: &mut Context<Self>) {
        let pin = match edit.operation {
            Some(Operation::Put(_)) if self.settings.values.pin_in_system_favorites => {
                edit.target.clone()
            }
            _ => None,
        };
        let Some(outcome) = self.edit_shortcut(edit, cx) else {
            return;
        };
        self.save_with_pin(pin.filter(|_| outcome == ShortcutOutcome::Added), cx);
    }

    pub fn edit_shortcut(
        &mut self,
        edit: ShortcutEdit,
        cx: &mut Context<Self>,
    ) -> Option<ShortcutOutcome> {
        let outcome = self.tree.edit(edit, &self.host.places, cx);
        let message = match outcome {
            ShortcutOutcome::Added => text::SHORTCUT_ADDED,
            ShortcutOutcome::Moved => text::SHORTCUT_MOVED,
            ShortcutOutcome::Removed => text::SHORTCUT_REMOVED,
            _ => return None,
        };
        self.notify(Notice::Message(message), cx);
        Some(outcome)
    }

    #[cfg(feature = "onboarding")]
    pub fn save_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.save_with_pin(None, cx);
    }

    fn save_with_pin(&mut self, pin: Option<Shortcut>, cx: &mut Context<Self>) {
        let Some(store) = self.host.shortcuts.as_mut() else {
            return;
        };
        let reply = match store.save(self.tree.snapshot()) {
            Ok(reply) => reply,
            Err(error) => return self.notify(storage_notice(error), cx),
        };
        // Each successful edit owns its reply. Immediately adding a second
        // folder must not cancel the first one's pending pin.
        cx.spawn(async move |view, cx| {
            if let Some(error) = reply.recv().await.unwrap_or_default().failure() {
                let _ = view.update(cx, |this, cx| this.notify(storage_notice(error), cx));
                return;
            }
            let Some(Shortcut {
                folder: Some(folder),
                key,
            }) = pin
            else {
                return;
            };
            let task = view.read_with(cx, |this, _| {
                (this.settings.values.pin_in_system_favorites
                    && this.tree.shortcut_state().pinned(&key))
                .then(|| (this.host.pin_favorite)(folder))
            });
            if let Ok(Some(task)) = task
                && task.await.is_err()
            {
                let _ = view.update(cx, |this, cx| {
                    this.notify(Notice::Error(text::PIN_FAVORITE_FAILED), cx)
                });
            }
        })
        .detach();
    }

    pub(crate) fn watch_action(
        &mut self,
        reply: Result<filesystem::OpenReply, ActionError>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.open_reply = None;
        self.notice = None;
        cx.notify();
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => return self.notify(Notice::Error(action_message(error)), cx),
        };
        // Start the timer alongside the shell request. Only successful, fast
        // handoffs need extra time on screen. Never delay errors or input.
        self.progress.show(window);
        let minimum = cx
            .background_executor()
            .timer(crate::feedback::LAUNCH_MINIMUM);
        self.open_reply = Some(cx.spawn(async move |this, cx| {
            let result = reply.recv().await.unwrap_or_default();
            if result == ActionResult::completed() {
                minimum.await;
            }
            let _ = this.update(cx, |this, cx| {
                this.open_reply = None;
                if let Some(error) = result.failure() {
                    this.notify(Notice::Error(action_message(error)), cx);
                }
                cx.notify();
            });
        }));
    }

    pub fn open_item(
        &mut self,
        path: PathBuf,
        directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if directory {
            self.dispatch(Action::Navigate(location(&path)), window, cx);
        } else {
            let reply = (self.host.open)(crate::platform::encode(path.as_os_str()));
            self.watch_action(reply, window, cx);
        }
    }

    pub(crate) fn reduce(&mut self, action: Action) -> Option<Vec<drift_core::v1::Effect>> {
        let result = transition(
            std::mem::take(&mut self.session),
            Event {
                action: Some(action),
            },
        );
        let applied = result.outcome() == Outcome::Applied;
        self.session = result.state.expect("transition returns a session");
        applied.then_some(result.effects)
    }

    pub(crate) fn reload_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(effects) = self.reduce(Action::RefreshTab(id)) {
            self.run_effects(id, effects, cx);
            cx.notify();
        }
    }

    pub fn dispatch(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(action, Action::OpenSearch(_))
            && self.search_availability != SearchAvailability::Ready
        {
            self.notify(Notice::SearchHint, cx);
            return;
        }
        if let Action::OpenTab(target) | Action::Navigate(target) = &action
            && filesystem::path(target).is_none()
        {
            self.notify(Notice::Error(text::FOLDER_UNSUPPORTED), cx);
            return;
        }
        if let Action::RefreshTab(id) = action {
            return self.reload_tab(id, cx);
        }
        let copy = matches!(action, Action::CopyPath(_));
        let reorder = matches!(action, Action::MoveTab(_));
        let refresh = matches!(action, Action::Refresh(_));
        if refresh && self.is_recent() {
            self.sync_recents(cx);
            return;
        }
        if refresh {
            self.host.places.refresh();
            self.tree.retry_failed_checks(cx);
        }
        if refresh && self.active().search.is_some() {
            self.menu_session = None;
            self.refresh_search(
                self.session.active_tab_id,
                self.active().displayed_request,
                cx,
            );
            return;
        }
        let active_before = self.session.active_tab_id;
        let closed = if let Action::CloseTab(id) = action {
            Some(id)
        } else {
            None
        };
        let new_visit = matches!(&action, Action::Navigate(location)
            if self.session.active_tab().is_some_and(|tab| tab.is_virtual() || tab.location() != Some(location)));
        let visit = new_visit
            || matches!(
                action,
                Action::OpenTab(_) | Action::Back(_) | Action::Forward(_)
            );
        let reveal_tab = matches!(
            action,
            Action::OpenTab(_)
                | Action::OpenSearch(_)
                | Action::OpenRecent(_)
                | Action::ActivateTab(_)
                | Action::CloseTab(_)
        );
        let remember = reveal_tab
            || matches!(
                action,
                Action::Navigate(_) | Action::Back(_) | Action::Forward(_)
            );
        let Some(effects) = self.reduce(action) else {
            return;
        };
        if refresh {
            self.tree.forget_empty_branches(cx);
        }
        if reorder {
            self.remember_tabs(cx);
            // The tab identities and active location have not changed.
            // Keep the address draft, focus and outstanding work intact.
            cx.notify();
            return;
        }

        let id = self.session.active_tab_id;
        let search = self.session.active_tab().unwrap().is_virtual();
        if reveal_tab || id != active_before {
            self.recent.activated(id, closed);
            self.recent.clock = None;
        }
        if (reveal_tab || id != active_before)
            && let Some(index) = self.session.tabs.iter().position(|tab| tab.id == id)
        {
            self.tab_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        self.listings
            .retain(|id, _| self.session.tabs.iter().any(|tab| tab.id == *id));
        self.listings.entry(id).or_default().sort.folders_first =
            self.settings.values.folders_first;
        if new_visit && id == active_before {
            self.listings.get_mut(&id).unwrap().discard_forward();
        }
        if !copy {
            self.add_menu = Default::default();
            self.rename = None;
            self.page = None;
            self.return_focus = None;
            self.appearance_controls(None, window, cx);
            self.type_ahead = Default::default();
            self.notice = None;
            self.open_reply = None;
            self.menu_session = None;
            self.pressed = None;
            self.area = None;
            self.reset_address(window, cx);
            self.focus.focus(window, cx);
            if search || (self.active().field.is_some() && effects.is_empty()) {
                self.focus_query(window, cx);
            }
        }
        if remember && !copy {
            self.column_drag = None;
        }
        self.run_effects(id, effects, cx);
        if visit
            && !search
            && let Some(view) = self.listings.get_mut(&id)
            && view.scan.is_some()
        {
            view.visit_started = Some(self.recent.timestamp());
        }
        if reveal_tab && self.is_recent() {
            self.recent.tick(cx);
            self.sync_recents(cx);
        }
        if !copy {
            self.prune_watches(cx);
            self.flush_directory(cx);
            self.plan_checks(cx);
        }
        if remember {
            self.remember_tabs(cx);
        }
        cx.notify();
    }

    fn run_effects(
        &mut self,
        id: u64,
        effects: Vec<drift_core::v1::Effect>,
        cx: &mut Context<Self>,
    ) {
        for effect in effects {
            match effect.command.unwrap() {
                Command::ListDirectory(request) => self.load(id, request, cx),
                Command::CancelDirectory(cancelled) => {
                    for view in self.listings.values_mut() {
                        if view.request_id == cancelled {
                            view.scan = None;
                        }
                    }
                }
                Command::CopyPath(path) => self.copy_text(
                    filesystem::ClipboardText::Paths(&drift_core::v1::CopyPaths {
                        paths: vec![path],
                    }),
                    cx,
                ),
            }
        }
    }

    fn load(&mut self, id: u64, request: ListDirectory, cx: &mut Context<Self>) {
        let request_id = request.request_id;
        let key = request
            .location
            .as_ref()
            .and_then(filesystem::path)
            .map(|path| {
                self.tree.opening(&path);
                crate::platform::path_key(&path)
            })
            .unwrap_or_default();
        let view = self.listings.get_mut(&id).unwrap();
        let tab = self.session.tabs.iter().find(|tab| tab.id == id).unwrap();
        view.start_request(request_id, tab.cursor, tab.snapshot.is_none(), cx);
        view.folder_key = key;
        view.sort = self.settings.sort_for(&view.folder_key);
        view.visit_started = None;
        let rx = match self.host.read(request) {
            Ok(rx) => rx,
            Err(error) => return self.receive(id, request_id, 1, Err(error), cx),
        };

        view.scan = Some(cx.spawn(async move |this, cx| {
            let mut rows = Rows::default();
            let mut sequence = 0;
            loop {
                sequence += 1;
                let batch = rx.recv().await.unwrap_or(Err(DirectoryError::Io));
                let batch = match batch {
                    Ok(batch) if batch.request_id == request_id => batch,
                    Ok(_) => continue,
                    Err(error) => {
                        let _ = this.update(cx, |this, cx| {
                            this.receive(id, request_id, sequence, Err(error), cx)
                        });
                        break;
                    }
                };
                let mut entries = batch.entries;
                loop {
                    let Ok(Some(order)) = this.read_with(cx, |this, _| {
                        this.listings
                            .get(&id)
                            .filter(|v| v.request_id == request_id)
                            .map(|v| v.sort)
                    }) else {
                        return;
                    };
                    let next = cx
                        .background_executor()
                        .spawn(async move { listing::append_sorted(rows, entries, order) })
                        .await;
                    rows = match next {
                        Ok(rows) => rows,
                        Err(error) => {
                            let _ = this.update(cx, |this, cx| {
                                this.receive(id, request_id, sequence, Err(error), cx)
                            });
                            return;
                        }
                    };
                    let published = this.update(cx, |this, cx| {
                        if this.listings.get(&id).is_some_and(|v| v.sort != order) {
                            return false;
                        }
                        this.receive(
                            id,
                            request_id,
                            sequence,
                            Ok((rows.clone(), batch.complete)),
                            cx,
                        );
                        true
                    });
                    if !matches!(published, Ok(false)) {
                        break;
                    }
                    entries = Vec::new();
                }
                if batch.complete {
                    break;
                }
            }
        }));
    }

    fn receive(
        &mut self,
        id: u64,
        request_id: u64,
        sequence: u64,
        payload: Result<(Rows, bool), DirectoryError>,
        cx: &mut Context<Self>,
    ) {
        let update = match &payload {
            Ok((rows, complete)) => {
                self.next_snapshot += 1;
                let snapshot = SnapshotRef {
                    id: self.next_snapshot,
                    entry_count: rows.len() as u64,
                };
                if *complete {
                    Update::Completed(snapshot)
                } else {
                    Update::Progress(snapshot)
                }
            }
            Err(error) => Update::Failed((*error).into()),
        };
        let reply = DirectoryEvent {
            request_id,
            sequence,
            update: Some(update),
        };
        let accepted = self.reduce(Action::Directory(reply)).is_some();
        if accepted
            && payload.is_ok()
            && let Some(started) = self
                .listings
                .get_mut(&id)
                .and_then(|view| view.visit_started.take())
        {
            self.record_visit(id, started, cx);
        }
        if accepted && let Some(view) = self.listings.get_mut(&id) {
            view.sorting = None;
            if view.displayed_request != request_id || payload.is_err() {
                view.begin_snapshot(request_id);
                if self.session.active_tab_id == id {
                    self.area = None;
                    if self
                        .rename
                        .as_ref()
                        .is_some_and(|edit| edit.tree_item.is_none())
                    {
                        self.rename = None;
                    }
                }
                if self.session.active_tab_id == id
                    && self
                        .menu_session
                        .as_ref()
                        .is_some_and(|menu| menu.row_targets.is_some())
                {
                    self.menu_session = None;
                }
            }
            let complete = matches!(payload, Ok((_, true)));
            let finished = complete || payload.is_err();
            if payload.is_err() {
                view.cancel_restore();
            }
            view.set_rows(payload.map(|(rows, _)| rows).unwrap_or_default(), id, cx);
            if complete && view.reveal.is_none() {
                view.finish_request(id, cx);
            }
            if complete && !view.filtering() && view.reveal.is_some() && !view.reveal_if_present() {
                view.reveal = None;
                if self.session.active_tab_id == id && view.filter.is_none() {
                    self.notify(Notice::Error(text::SEARCH_HIT_MISSING), cx);
                }
            }
            if complete && id == self.session.active_tab_id {
                self.flush_directory(cx);
            }
            if finished {
                self.plan_checks(cx);
            }
            cx.notify();
        }
    }

    pub fn sort(&mut self, column: Column, cx: &mut Context<Self>) {
        let id = self.session.active_tab_id;
        let view = self.listings.get_mut(&id).unwrap();
        view.sort.toggle(column);
        self.settings.folders.set_sort(&view.folder_key, view.sort);
        self.resort(id, cx);
    }

    pub(crate) fn resort(&mut self, id: u64, cx: &mut Context<Self>) {
        let view = self.listings.get_mut(&id).unwrap();
        let order = view.sort;
        let rows = view.source().clone();
        let source = self
            .session
            .tabs
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .snapshot;
        view.sorting = Some(cx.spawn(async move |this, cx| {
            let sorted = cx
                .background_executor()
                .spawn(async move { listing::sorted(rows, order) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let current = this.session.tabs.iter().find(|tab| tab.id == id);
                if current.is_some_and(|tab| tab.snapshot == source)
                    && let Some(view) = this.listings.get_mut(&id)
                    && view.sort == order
                {
                    view.sorting = None;
                    view.set_rows(sorted, id, cx);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.recent.confirm_clear && self.page.is_none() && event.keystroke.key == "escape" {
            self.recent.confirm_clear = false;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.add_menu.visible() && event.keystroke.key == "escape" {
            self.add_menu = Default::default();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(edit) = &self.rename {
            if event.keystroke.key == "escape" && !edit.input.read(cx).is_composing() {
                self.finish_rename(window, cx);
                cx.stop_propagation();
            }
            // Text shortcuts, Enter and IME composition belong to the editor.
            return;
        }
        if event.keystroke.key == "escape" && self.area.take().is_some() {
            self.pressed = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.keystroke.key == "escape" && cx.stop_active_drag(window) {
            self.clear_drag();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let input = self.address.read(cx);
        let field = self
            .active()
            .field
            .as_ref()
            .filter(|_| self.page.is_none())
            .map(|field| field.input.read(cx));
        if input.is_composing() || field.is_some_and(|f| f.is_composing()) {
            return;
        }
        let editing = input.focus_handle(cx).is_focused(window);
        let typing = field.is_some_and(|f| f.focus_handle(cx).is_focused(window));
        let results = !editing && (typing || self.focus.is_focused(window));
        let global = self.active().search.is_some();
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        if modifiers.control
            || modifiers.alt
            || modifiers.platform
            || matches!(
                stroke.key.as_str(),
                "escape" | "enter" | "up" | "down" | "left" | "right" | "tab"
            )
        {
            self.type_ahead = Default::default();
        }
        if !modifiers.platform
            && !modifiers.function
            && let Some(binding) = self.settings.keyboard.map.lookup(
                &stroke.key,
                modifiers.control,
                modifiers.alt,
                modifiers.shift,
            )
        {
            // A remap of an application command must not steal editing keys
            // from the address or search field.
            if (editing || typing)
                && !modifiers.alt
                && (matches!(
                    stroke.key.as_str(),
                    "delete" | "insert" | "left" | "right" | "home" | "end"
                ) || modifiers.control
                    && matches!(stroke.key.as_str(), "a" | "c" | "v" | "x" | "z" | "y"))
            {
                return;
            }
            let (command, tab) = (binding.command(), binding.tab_index);
            if let Some(action) = FileAction::for_command(command) {
                if self.page.is_none() && !editing && !typing && self.menu_session.is_none() {
                    self.type_ahead = Default::default();
                    if !event.is_held && self.area.is_none() && !cx.has_active_drag() {
                        self.file_key(action, window, cx);
                    }
                    cx.stop_propagation();
                }
            } else if event.is_held || self.invoke_control(command, tab, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if self.page.is_none()
            && self.menu_session.is_none()
            && results
            && !global
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && (!typing || !modifiers.shift && matches!(stroke.key.as_str(), "up" | "down"))
            && self
                .listings
                .get_mut(&self.session.active_tab_id)
                .unwrap()
                .move_cursor(&stroke.key, modifiers.shift)
        {
            self.type_ahead = Default::default();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if modifiers != Default::default() {
            return;
        }
        let shortcut = stroke.key.as_str();
        if shortcut == "escape" && editing {
            self.reset_address(window, cx);
            self.focus.focus(window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.page.is_some() {
            if shortcut == "escape" {
                self.show_page(None, window, cx);
                cx.stop_propagation();
            }
            // Text editing and page controls own all other keys. Hidden file
            // selections must never respond to Enter, Ctrl+X or tab shortcuts.
            return;
        }
        match shortcut {
            "escape" if field.is_some() && self.menu_session.is_none() => {
                self.dismiss_query(window, cx);
                cx.stop_propagation();
            }
            "up" | "down" if results && global => {
                self.step_result(stroke.key == "down", cx);
                if self.is_recent() {
                    self.focus.focus(window, cx);
                }
                cx.stop_propagation();
            }
            "enter" if results && global => {
                if !event.is_held {
                    self.open_result(false, window, cx);
                }
                cx.stop_propagation();
            }
            "enter" if results && !event.is_held => {
                let view = self.active();
                let Some(selected) = view.selection.single() else {
                    return;
                };
                if let Some(row) = view.rows.iter().find(|row| row.ordinal == selected) {
                    cx.stop_propagation();
                    self.open_item(self.path().join(&row.name), row.directory, window, cx);
                }
            }
            "escape" if self.focus.is_focused(window) => {
                let view = self.listings.get_mut(&self.session.active_tab_id).unwrap();
                view.reveal = None;
                view.clear_selection();
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

// GPUI measures the displayed UTF-8 range, while navigation keeps the native path.
fn ancestor_at<'a>(
    current: &'a Path,
    input: &InputState,
    position: Point<Pixels>,
) -> Option<(std::borrow::Cow<'a, Path>, Range<usize>)> {
    let (offset, _) = input.index_for_mouse_position(position);
    let (target, range) = crate::platform::address_link(current, offset)?;
    let bounds = input.range_to_bounds(&range)?;
    (position.x >= bounds.left() && position.x <= bounds.right()).then_some((target, range))
}

#[cfg(test)]
impl Explorer {
    // Deliver one final snapshot before the test executor runs the filter.
    pub(crate) fn receive_test_snapshot(
        &mut self,
        request: u64,
        rows: Rows,
        cx: &mut Context<Self>,
    ) {
        self.receive(self.session.active_tab_id, request, 1, Ok((rows, true)), cx);
    }
}
