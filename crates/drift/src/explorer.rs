mod address;
mod analysis;
mod clipboard;
mod controls;
mod directory;
mod file_action;
mod files;
mod keyboard;
mod list_action;
mod rename;
mod session;
mod shortcuts;
mod tabs;
mod transfer;
mod trash;
mod usage;
pub(crate) use controls::control_name;
pub(crate) use file_action::FileAction;
pub(crate) use list_action::{ListInput, LocalAction};
pub(crate) use session::TabExecution;
#[cfg(feature = "onboarding")]
pub(crate) use tabs::TabMemory;

use crate::{
    feedback::Notice,
    filesystem::{self, location},
    listing::{self, Listing},
    localization::Locale,
    settings::Settings,
};
use drift_core::{
    InternalPage,
    v1::{Shortcuts, event::Action},
};
use gpui_kit::{
    Context, FocusHandle, Focusable, KeyDownEvent, Pixels, Point, ScrollStrategy,
    UniformListScrollHandle, Window,
};
use std::path::{Path, PathBuf};

pub struct Explorer {
    pub(crate) tabs: tabs::Tabs,
    pub(crate) placement: Option<crate::window_state::Placement>,
    pub tab_scroll: UniformListScrollHandle,
    pub tab_buttons: crate::view::TabButtons,
    pub panes: crate::view::PaneWidths,
    pub(crate) column_drag: Option<crate::view::columns::ColumnDrag>,
    pub page: Option<InternalPage>,
    pub(crate) window_id: String,
    files: files::FileOperations,
    return_focus: Option<FocusHandle>,
    pub category_scroll: UniformListScrollHandle,
    pub(crate) recent: crate::recent::Recent,
    pub(crate) add_menu: crate::view::AddMenu,
    pub(crate) folder_sizes: listing::FolderSizes,
    pub settings: Settings,
    pub locale: Locale,
    pub host: filesystem::Host,
    pub tree: crate::tree::FolderTree,
    pub address: address::AddressBar,
    pub(crate) rename: rename::Rename,
    pub focus: FocusHandle,
    pub(crate) type_ahead: crate::view::TypeAhead,
    pub(crate) gesture: crate::view::RowGesture,
    pub(crate) feedback: crate::feedback::Feedback,
    /// A second pointing device can indicate a row without moving the OS pointer.
    pub pointer: Option<Point<Pixels>>,
    pub(crate) drag: crate::view::DragSession,
    pub(crate) menu: crate::menu::WindowMenu,
}

// Window-bound consequences of completed model changes. A tab may have
// been hidden or closed by the time GPUI delivers its event.
pub(crate) enum ListingEvent {
    DirectoryPublished(u64),
    AnalysisLocation(u64),
}

impl gpui_kit::EventEmitter<ListingEvent> for Explorer {}

impl Explorer {
    pub fn new(
        folders: Vec<PathBuf>,
        mut host: filesystem::Host,
        recent: crate::recent::Recent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shortcuts = shortcuts::load(host.shortcuts.as_mut());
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
        if let Some(notice) = read_error {
            view.notify(notice, cx);
        }
        view.apply_appearance(window, cx);
        let mut last = cx
            .try_global::<crate::index::manager::Service>()
            .map_or(0, |s| s.state().search_revision);
        cx.observe_global::<crate::index::manager::Service>(move |this, cx| {
            this.sync_usage_sources(cx);
            let (current, retired_through) = cx
                .try_global::<crate::index::manager::Service>()
                .map_or((0, last), |service| {
                    let state = service.state();
                    (state.search_revision, state.retired_through)
                });
            if current != last {
                this.index_changed(last > retired_through, cx);
                last = current;
            } else if this.active().is_query_tab() {
                cx.notify();
            }
            if this.page == Some(InternalPage::Index) {
                this.watch_index_progress(cx);
                cx.notify();
            }
        })
        .detach();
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
        Self::observe_window(window, cx);
        let address = address::AddressBar::new(window, cx);
        let tree = crate::tree::FolderTree::new(&host.places, shortcuts, cx);
        cx.on_blur(
            &tree.state.read(cx).focus_handle(cx),
            window,
            |view, _, cx| {
                if !view.menu.is_open() && view.tree.clear_marks() {
                    cx.notify();
                }
            },
        )
        .detach();
        Self {
            tabs: Default::default(),
            window_id: uuid::Uuid::new_v4().simple().to_string(),
            placement: None,
            tab_scroll: UniformListScrollHandle::new(),
            tab_buttons: Default::default(),
            panes: Default::default(),
            column_drag: None,
            page: None,
            return_focus: None,
            category_scroll: UniformListScrollHandle::new(),
            files: files::FileOperations::default(),
            recent: Default::default(),
            add_menu: Default::default(),
            folder_sizes: Default::default(),
            settings: Settings::default(),
            locale: Locale::english(),
            tree,
            host,
            address,
            rename: Default::default(),
            focus: cx.focus_handle(),
            type_ahead: Default::default(),
            gesture: Default::default(),
            feedback: Default::default(),
            pointer: None,
            drag: Default::default(),
            menu: Default::default(),
        }
    }

    fn observe_window(window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        cx.subscribe_in(
            &entity,
            window,
            |view, _, event: &ListingEvent, window, cx| match *event {
                ListingEvent::DirectoryPublished(tab) if view.tabs.active_id() == tab => {
                    view.edit_created(window, cx);
                }
                ListingEvent::AnalysisLocation(tab) if view.tabs.active_id() == tab => {
                    view.sync_analysis_address(window, cx);
                }
                _ => {}
            },
        )
        .detach();

        // Busy feedback aggregates unrelated, overlapping jobs. Tree hints
        // run only when their roots are dirty and the tree is visible.
        cx.observe_in(&entity, window, |view, _, window, cx| {
            let Some(tab) = view.tabs.active_tab() else {
                return;
            };
            if view.page.is_none()
                && tab.navigation().is_some()
                && !view.settings.values.hide_tree_paths
            {
                view.tree.request_hints(&view.host, cx);
            }
            view.feedback.update(view.pending(), window, cx);
        })
        .detach();
    }

    pub(crate) fn current_path(&self) -> Option<PathBuf> {
        self.tabs
            .active_tab()
            .and_then(|tab| tab.location())
            .and_then(filesystem::path)
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> PathBuf {
        self.current_path().expect("expected a filesystem location")
    }

    pub fn active(&self) -> &Listing {
        self.tabs.active()
    }

    // Keep the tab strip at the same fitted width when a page covers this tab.
    pub fn tab_has_tree(&self) -> bool {
        self.tabs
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
        self.recent.cancel_clear();
        self.tree.number_parent = 0;
        self.tree.hide_location_hints = false;
        self.type_ahead = Default::default();
        self.menu.retire();
        self.gesture.cancel();
        self.clear_drag();
        self.feedback.dismiss();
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
        match page {
            None => self.request_selected_page(cx),
            Some(InternalPage::Settings) => {
                self.configure_launch(None, cx);
                self.configure_quick(None, cx);
            }
            _ => {}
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
        self.files.transferring()
    }

    pub(crate) fn file_work_pending(&self) -> bool {
        self.files.pending()
    }

    pub fn pending(&self) -> bool {
        if self.page.is_some() {
            return false;
        }
        self.files.pending()
            || self.feedback.launching()
            || self.address.pending()
            || self.active().search().is_some_and(|s| s.pending())
            || (self.tab_has_tree() && self.tree.is_loading())
            || matches!(
                self.tabs.active_tab().unwrap().directory_load(),
                Some(drift_core::v1::navigation_session::Load::Pending(_))
            )
            || self
                .menu
                .active()
                .is_some_and(|m| m.waiting_for_first_command())
    }

    pub fn notify(&mut self, notice: Notice, cx: &mut Context<Self>) {
        self.feedback.notify(notice, cx);
    }

    pub fn icon_opacity(&self, path: &Path, hidden: bool) -> f32 {
        if hidden || self.files.clipboard.is_cut(path) {
            0.5
        } else {
            1.0
        }
    }

    pub fn replace_cut_items(&mut self, items: drift_core::v1::CutItems, cx: &mut Context<Self>) {
        if self.files.clipboard.observe(items) {
            cx.notify();
        }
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
            self.feedback.watch_action(reply, window, cx);
        }
    }

    pub(crate) fn retire_row_interactions(&mut self) {
        self.gesture.cancel();
        self.rename.retire_rows(|_| true);
    }

    // A new snapshot can reuse every ordinal. Tree commands and a file
    // drag already carrying its own targets survive a listing replacement.
    pub(crate) fn retire_listing_inputs(&mut self) {
        self.retire_row_interactions();
        self.menu.retire_rows(|_| true);
    }

    fn focus_listing(
        &mut self,
        preserve_filter: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_menu = Default::default();
        self.rename.cancel();
        self.tree.number_parent = 0;
        self.tree.clear_marks();
        self.page = None;
        self.return_focus = None;
        self.settings_controls(None, window, cx);
        self.type_ahead = Default::default();
        self.feedback.reset();
        self.menu.retire();
        self.gesture.cancel();
        self.reset_address(window, cx);
        self.focus.focus(window, cx);
        if self.active().is_query_tab() || (self.active().field.is_some() && preserve_filter) {
            self.focus_query(window, cx);
        }
    }

    pub fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A virtual editor can leave the focus path while scrolled out.
        // It must not intercept the next key sent to another control.
        if self
            .tree
            .group_edit
            .as_ref()
            .is_some_and(|edit| !edit.input.read(cx).focus_handle(cx).is_focused(window))
        {
            self.finish_group_name(true, false, window, cx);
        }
        if let Some(edit) = &self.tree.group_edit {
            if event.keystroke.key == "escape" && !edit.input.read(cx).is_composing() {
                self.finish_group_name(false, true, window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.key == "escape"
            && !self.menu.is_open()
            && !cx.has_active_drag()
            && (self.tree.number_parent != 0 || self.location_numbers_visible(window))
        {
            self.tree.number_parent = 0;
            self.tree.hide_location_hints = true;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.keystroke.key == "escape"
            && !self.menu.is_open()
            && !cx.has_active_drag()
            && self.tree.state.read(cx).focus_handle(cx).is_focused(window)
            && self.tree.clear_marks()
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(search) = &self.settings.command_search
            && let input = search.input.read(cx)
            && input.focus_handle(cx).is_focused(window)
        {
            if event.keystroke.key == "escape"
                && event.keystroke.modifiers == Default::default()
                && !input.is_composing()
            {
                self.focus.focus(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.page == Some(InternalPage::Shortcuts) && self.keyboard_editor_key(event, window, cx)
        {
            return;
        }
        if self.page.is_none() && event.keystroke.key == "escape" && self.recent.cancel_clear() {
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
        if let Some(edit) = self.rename.edit() {
            if event.keystroke.key == "escape" && !edit.input.read(cx).is_composing() {
                self.finish_rename(window, cx);
                cx.stop_propagation();
            }
            // Text shortcuts, Enter and IME composition belong to the editor.
            return;
        }
        if event.keystroke.key == "escape" && self.gesture.selecting() {
            self.gesture.cancel();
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
        let keys = keyboard::KeyScope {
            focus: if input.focus_handle(cx).is_focused(window) {
                keyboard::Focus::Address
            } else if field.is_some_and(|f| f.focus_handle(cx).is_focused(window)) {
                keyboard::Focus::Query
            } else if self.focus.is_focused(window) {
                keyboard::Focus::Listing
            } else {
                keyboard::Focus::Other
            },
            has_query: field.is_some(),
            page: self.page.is_some(),
            menu: self.menu.is_open(),
        };
        if keys.focus == keyboard::Focus::Address && self.address.completion_key(event, cx) {
            cx.stop_propagation();
            return;
        }

        let stroke = &event.keystroke;
        self.type_ahead.interrupt(stroke);
        use keyboard::Route;
        match keys.route(stroke, &self.settings.keyboard.map) {
            Route::Pass => return,
            Route::File(action) => {
                self.type_ahead = Default::default();
                if !event.is_held && !self.gesture.selecting() && !cx.has_active_drag() {
                    self.file_key(action, window, cx);
                }
            }
            Route::Control(command, position) => {
                if !event.is_held && !self.invoke_control(command, position, window, cx) {
                    return;
                }
            }
            Route::ListKey => {
                if !self.analysis_cursor(&stroke.key, window, cx)
                    && !self
                        .tabs
                        .active_mut()
                        .move_cursor(&stroke.key, stroke.modifiers.shift)
                {
                    return;
                }
                self.type_ahead = Default::default();
                if self.is_recent() {
                    self.focus.focus(window, cx);
                }
                self.request_selected_page(cx);
                cx.notify();
            }
            Route::RevertAddress => {
                self.reset_address(window, cx);
                self.focus.focus(window, cx);
                cx.notify();
            }
            Route::ClosePage => self.show_page(None, window, cx),
            Route::DismissQuery => self.dismiss_query(window, cx),
            Route::Activate => {
                if !event.is_held {
                    if self.active().analysis().is_some() {
                        self.analysis_enter(false, window, cx);
                    } else {
                        self.invoke_selection(ListInput::Activate, window, cx);
                    }
                }
            }
            Route::ClearSelection => {
                let view = self.tabs.active_mut();
                view.reveal = None;
                view.clear_selection();
                if let Some(analysis) = view.analysis_mut() {
                    analysis.clear_selection();
                }
                cx.notify();
            }
        }
        cx.stop_propagation();
    }
}
