mod address;
mod analysis;
mod controls;
mod directory;
mod file_action;
mod file_history;
mod list_action;
mod rename;
mod shortcuts;
mod tabs;
mod transfer;
mod trash;
pub(crate) use controls::control_name;
pub(crate) use file_action::FileAction;
use file_history::{Direction, FileHistory};
pub(crate) use list_action::{ListInput, LocalAction};
pub(crate) use tabs::TabMemory;

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

use drift_core::{
    InternalPage, InternalUri, transition,
    v1::{
        ActionError, ActionResult, DirectoryError, DirectoryEvent, Empty, Event, ListDirectory,
        Location, Outcome, SearchAvailability, SessionState, Shortcut, ShortcutDrag, ShortcutEdit,
        ShortcutOutcome, Shortcuts, SnapshotRef, directory_event::Update, effect::Command,
        event::Action, shortcut_edit::Operation,
    },
};
use futures_util::future::{Either, select};
use gpui_kit::{
    AppContext, ClickEvent, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseMoveEvent,
    Pixels, Point, ScrollStrategy, Subscription, Task, UniformListScrollHandle, Window,
    component::input::{InputEvent, InputState},
};

use crate::{
    filesystem::{self, location},
    listing::{self, Column, Listing, ListingOrigin, Rows, ScanId, SnapshotId},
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
        ActionError::TrashUnavailable => text::TRASH_UNAVAILABLE,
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
    pub(crate) placement: Option<crate::window_state::Placement>,
    pub listings: HashMap<u64, Listing>,
    pub tab_scroll: UniformListScrollHandle,
    pub tab_buttons: crate::view::TabButtons,
    pub panes: crate::view::PaneWidths,
    pub(crate) column_drag: Option<crate::view::columns::ColumnDrag>,
    pub page: Option<InternalPage>,
    pub(crate) window_id: String,
    file_history: FileHistory,
    return_focus: Option<FocusHandle>,
    pub category_scroll: UniformListScrollHandle,
    pub(crate) recent: crate::search::Recent,
    pub(crate) add_menu: crate::view::AddMenu,
    pub(crate) folder_sizes: listing::FolderSizes,
    pub settings: Settings,
    pub locale: Locale,
    pub host: filesystem::Host,
    pub search_availability: SearchAvailability,
    pub tree: crate::tree::FolderTree,
    cut_keys: HashSet<Vec<u8>>,
    pub address: Entity<InputState>,
    pub(crate) completion: Option<address::Completion>,
    pub(crate) rename: Option<rename::Edit>,
    created: Option<rename::CreatedFolder>,
    pub focus: FocusHandle,
    pub(crate) type_ahead: crate::view::TypeAhead,
    pub notice: Option<Notice>,
    pub pressed: Option<drift_core::v1::EntryPress>,
    pub area: Option<crate::view::SelectionArea>,
    pub address_pressed: bool,
    pub address_hover: Option<Range<usize>>,
    pub(crate) next_snapshot: u64,
    _input_subscription: Subscription,
    notice_timer: Option<Task<()>>,
    clipboard_reply: Option<Task<()>>,
    queued_paste: Option<PathBuf>,
    open_reply: Option<Task<()>>,
    address_probe: Option<Task<()>>,
    transfers_in_flight: usize,
    deleting: bool,
    pub progress: crate::feedback::Progress,
    /// A second pointing device can indicate a row without moving the OS pointer.
    pub pointer: Option<Point<Pixels>>,
    pub shortcut_drag: Option<ShortcutDrag>,
    pub tab_drop: Option<drift_core::v1::MoveTab>,
    pub insertion: Option<crate::tree::Insertion>,
    pub edge_scroll: Option<Task<()>>,
    pub(crate) hover_tab: Option<(u64, Task<()>)>,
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
        view.restore_folder_sizes(cx);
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
                    this.completion = None;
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
                InputEvent::Change => {
                    this.address_probe = None;
                    this.filter_completion(window, cx);
                }
            },
        );
        Self {
            session: SessionState::default(),
            window_id: uuid::Uuid::new_v4().simple().to_string(),
            tab_memory: None,
            placement: None,
            listings: HashMap::new(),
            tab_scroll: UniformListScrollHandle::new(),
            tab_buttons: Default::default(),
            panes: Default::default(),
            column_drag: None,
            page: None,
            return_focus: None,
            category_scroll: UniformListScrollHandle::new(),
            file_history: FileHistory::default(),
            recent: Default::default(),
            add_menu: Default::default(),
            folder_sizes: Default::default(),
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
            completion: None,
            rename: None,
            created: None,
            focus: cx.focus_handle(),
            type_ahead: Default::default(),
            notice: None,
            pressed: None,
            area: None,
            address_pressed: false,
            address_hover: None,
            next_snapshot: 0,
            _input_subscription: subscription,
            notice_timer: None,
            clipboard_reply: None,
            queued_paste: None,
            open_reply: None,
            address_probe: None,
            transfers_in_flight: 0,
            deleting: false,
            progress: Default::default(),
            pointer: None,
            shortcut_drag: None,
            tab_drop: None,
            menu_session: None,
            insertion: None,
            edge_scroll: None,
            hover_tab: None,
        }
    }

    pub(crate) fn current_path(&self) -> Option<PathBuf> {
        self.session
            .active_tab()
            .and_then(|tab| tab.location())
            .and_then(filesystem::path)
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> PathBuf {
        self.current_path().expect("expected a filesystem location")
    }

    pub fn active(&self) -> &Listing {
        &self.listings[&self.session.active_tab_id]
    }

    // Keep the tab strip at the same fitted width when a page covers this tab.
    pub fn tab_has_tree(&self) -> bool {
        self.session
            .active_tab()
            .and_then(|t| t.navigation())
            .is_some()
    }

    pub fn show_page(
        &mut self,
        page: Option<InternalPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        if page == Some(InternalPage::Settings) {
            self.configure_launch(None, cx);
            self.configure_quick(None, cx);
        }
        self.settings_controls(page, window, cx);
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

    pub(crate) fn transferring(&self) -> bool {
        self.transfers_in_flight > 0
    }

    pub(crate) fn file_work_pending(&self) -> bool {
        self.transferring() || self.queued_paste.is_some() || self.clipboard_reply.is_some()
    }

    pub fn pending(&self) -> bool {
        if self.page.is_some() {
            return false;
        }
        self.transferring()
            || self.open_reply.is_some()
            || self.address_probe.is_some()
            || self.clipboard_reply.is_some()
            || self.active().search().is_some_and(|s| s.pending())
            || (self.tab_has_tree() && self.tree.is_loading())
            || matches!(
                self.session.active_tab().unwrap().directory_load(),
                Some(drift_core::v1::navigation_session::Load::Pending(_))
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
            && !target.is_trash()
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
        let opening = action.is_open_request();
        if refresh && self.active().analysis().is_some() {
            return self.rescan(cx);
        }
        if refresh && self.is_recent() {
            self.sync_recents(cx);
            return;
        }
        if refresh {
            self.host.places.refresh();
            self.tree.retry_failed_checks(cx);
            self.tree.refresh_hints();
        }
        if refresh && self.active().search().is_some() {
            self.menu_session = None;
            self.refresh_search(self.listing_origin(), cx);
            return;
        }
        let active_before = self.session.active_tab_id;
        let closed = if let Action::CloseTab(id) = action {
            Some(id)
        } else {
            None
        };
        let new_visit = matches!(&action, Action::Navigate(location)
            if self.session.active_tab().is_some_and(|tab| tab.location() != Some(location)));
        let visit = new_visit
            || matches!(
                action,
                Action::OpenTab(_) | Action::Back(_) | Action::Forward(_)
            );
        let reveal_tab = opening || matches!(action, Action::ActivateTab(_) | Action::CloseTab(_));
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
        self.listings
            .entry(id)
            .or_insert_with(|| Listing::for_tab(self.session.active_tab().unwrap()))
            .sort
            .folders_first = self.settings.values.folders_first;
        if new_visit && id == active_before {
            self.listings.get_mut(&id).unwrap().discard_forward();
        }
        if !copy {
            self.add_menu = Default::default();
            self.rename = None;
            self.created = None;
            self.page = None;
            self.return_focus = None;
            self.settings_controls(None, window, cx);
            self.type_ahead = Default::default();
            self.notice = None;
            self.open_reply = None;
            self.menu_session = None;
            self.pressed = None;
            self.area = None;
            self.reset_address(window, cx);
            self.focus.focus(window, cx);
            if self.active().is_query_tab() || (self.active().field.is_some() && effects.is_empty())
            {
                self.focus_query(window, cx);
            }
        }
        if remember && !copy {
            self.column_drag = None;
        }
        self.run_effects(id, effects, cx);
        if reveal_tab {
            self.activate_analysis(opening, cx);
        }
        if visit
            && let Some(view) = self.listings.get_mut(&id)
            && view.is_directory()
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
                        if view.scan_id == Some(ScanId(cancelled)) {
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

    pub fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Some(InternalPage::Shortcuts) && self.keyboard_editor_key(event, window, cx)
        {
            return;
        }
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
        if input.is_composing()
            || field.is_some_and(|f| f.is_composing())
            || self.type_ahead.is_composing()
        {
            return;
        }
        let editing = input.focus_handle(cx).is_focused(window);
        let typing = field.is_some_and(|f| f.focus_handle(cx).is_focused(window));
        let has_field = field.is_some();
        let results = !editing && (typing || self.focus.is_focused(window));
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        if editing && self.completion.is_some() && self.completion_key(event, cx) {
            cx.stop_propagation();
            return;
        }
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
            if stroke.key == "backspace"
                && (editing || typing || (self.page.is_some() && !self.focus.is_focused(window)))
            {
                return;
            }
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
            let (command, position) = (binding.command(), binding.position());
            use drift_core::v1::control_binding::Command as Key;
            if (editing || typing) && matches!(command, Key::NewFolder | Key::Undo | Key::Redo) {
                return;
            }
            if let Some(action) = FileAction::for_command(command) {
                if self.page.is_none() && !editing && !typing && self.menu_session.is_none() {
                    self.type_ahead = Default::default();
                    if !event.is_held && self.area.is_none() && !cx.has_active_drag() {
                        self.file_key(action, window, cx);
                    }
                    cx.stop_propagation();
                }
            } else if event.is_held || self.invoke_control(command, position, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if self.page.is_none()
            && self.menu_session.is_none()
            && results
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
            if self.is_recent() {
                self.focus.focus(window, cx);
            }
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
            "escape" if has_field && self.menu_session.is_none() => {
                self.dismiss_query(window, cx);
                cx.stop_propagation();
            }
            "enter" if results => {
                if !event.is_held {
                    self.invoke_selection(ListInput::Activate, window, cx);
                }
                cx.stop_propagation();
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
