//! Drift owns the popup. Providers supply presentation data and session-bound actions.
mod artwork;
mod layout;
mod locations;
mod panel;
mod render;
mod surface;
pub(crate) use artwork::RowIcon;
use layout::{MenuSize, Wrap};
use panel::Panel;
#[cfg(feature = "onboarding")]
pub(crate) use render::removal_demo;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use drift_core::v1::{
    ActionError, Empty, ItemTarget, MenuBitmap, MenuChoice, MenuItem, MenuKind, MenuPage,
    MenuRequest, event::Action,
};
use futures_util::future::{Either, select};
use gpui_kit::{
    App, AppContext, Context, CursorStyle, DismissEvent, Entity, FocusHandle, Focusable,
    MouseDownEvent, ParentElement, Pixels, Point, Styled, Subscription, Task, WeakEntity, Window,
    base::{
        TestSupportExt,
        actions::{Confirm, SelectDown, SelectUp},
    },
    component::{
        Disableable, Icon, Side,
        button::{Button, ButtonVariants},
        menu::{PopupMenu, PopupMenuItem},
    },
    div, px,
};

use crate::{
    explorer::{Explorer, FileAction},
    filesystem::{OpenReply, item_target, location},
    localization::{Locale, Message, text},
    platform,
    theme::tokens::{INSET, ROW_HEIGHT, TIGHT_GAP, Typography, scaled, zoom},
};

#[derive(Clone)]
pub enum Target {
    Entry(Arc<crate::listing::Row>),
    Result(Arc<crate::listing::Row>),
    Place {
        root: bool,
        id: gpui_kit::SharedString,
    },
    Background,
}

// The port owns resources. Only protocol values cross it as query or action data.
pub trait MenuActions: Send + Sync {
    // Optional, presentation-only lookup. Run on a background executor.
    fn icon(&self, _choice: MenuChoice) -> Option<MenuBitmap> {
        None
    }
    fn invoke(&self, choice: MenuChoice) -> Result<OpenReply, ActionError>;
    fn expand(self: Arc<Self>, choice: MenuChoice) -> async_channel::Receiver<MenuPage>;
}

pub struct MenuContent {
    pub immediate: MenuPage,
    pub sections: Vec<Section>,
    pub actions: Arc<dyn MenuActions>,
}

// Each update replaces the previous snapshot. Only a terminal page completes
// the section. Stalled extensions must not leave the popup busy indefinitely.
pub(crate) const LOOKUP_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
pub struct Section {
    pub preview: MenuPage,
    pub additional: async_channel::Receiver<MenuPage>,
}

// Local gestures never become external command identifiers.
#[derive(Clone, Copy)]
enum Command {
    Open,
    OpenTab,
    Reveal,
    Analyze,
    NewFolder,
    File(FileAction),
    Refresh,
    Pin,
    Unpin,
    Wrap { id: u64, section: bool },
    Run(MenuChoice),
}

pub(crate) fn builtin_icon(message: Message) -> RowIcon {
    artwork::builtin_icon(message)
}

// Loading and editing preferences both keep the keys sorted. An ambiguous
// shell command has no key and must always remain visible.
pub(crate) fn command_visible(hidden: &[String], key: &str) -> bool {
    key.is_empty() || hidden.binary_search_by(|id| id.as_str().cmp(key)).is_err()
}

// Shared by settings and the popup. Stable message IDs survive language changes.
pub(crate) fn builtins() -> impl Iterator<Item = Message> {
    FileAction::ALL
        .into_iter()
        .map(|action| action.binding().0)
        .chain([
            text::MENU_NEW_FOLDER,
            text::MENU_OPEN,
            text::MENU_OPEN_TAB,
            text::MENU_OPEN_WITH,
            text::MENU_REVEAL,
            text::MENU_REFRESH,
            text::MENU_ANALYZE,
            text::MENU_ANALYZE_HERE,
            text::MENU_PIN,
            text::MENU_UNPIN,
            text::WRAP_SECTION,
            text::WRAP_GROUP,
            text::MENU_PROPERTIES,
        ])
}

fn local_actions(
    kind: MenuKind,
    pinned: Option<bool>,
    directory: bool,
    result: Option<&std::path::Path>,
    targets: &[ItemTarget],
) -> Vec<(Message, Command)> {
    let mut actions = Vec::new();
    match kind {
        MenuKind::Folder | MenuKind::File => {
            actions.push((text::MENU_OPEN, Command::Open));
            if let Some(path) = result {
                if platform::parent(path).is_some() {
                    actions.push((text::MENU_REVEAL, Command::Reveal));
                }
            } else if kind == MenuKind::Folder {
                actions.push((text::MENU_OPEN_TAB, Command::OpenTab));
            }
            if kind == MenuKind::Folder && directory {
                actions.push((text::MENU_ANALYZE, Command::Analyze));
            }
        }
        MenuKind::Background => actions.push((text::MENU_REFRESH, Command::Refresh)),
        MenuKind::Selection => {
            if targets
                .iter()
                .any(|t| t.kind() == drift_core::v1::ItemKind::Folder)
            {
                actions.push((text::MENU_ANALYZE, Command::Analyze));
            }
        }
        MenuKind::Unspecified => return actions,
    }
    if let Some(pinned) = pinned {
        actions.push(if pinned {
            (text::MENU_UNPIN, Command::Unpin)
        } else {
            (text::MENU_PIN, Command::Pin)
        });
    }
    if kind == MenuKind::Background && directory {
        actions.push((text::MENU_ANALYZE_HERE, Command::Analyze));
    }
    actions
}

pub(crate) fn popup(window: &Window, cx: &App, menu: PopupMenu) -> PopupMenu {
    MenuSize::root(window, cx, px(0.), std::iter::empty()).apply(menu)
}

// Only this module installs a popup or grants access to its actions.
// Retiring the session drops its provider subscriptions and pending reads.
#[derive(Default)]
pub(crate) struct WindowMenu {
    current: Option<MenuSession>,
}

impl WindowMenu {
    pub(crate) fn active(&self) -> Option<&MenuSession> {
        self.current.as_ref()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.current.is_some()
    }

    fn owns(&self, id: gpui_kit::EntityId) -> bool {
        self.active().is_some_and(|s| s.view.entity_id() == id)
    }

    pub(crate) fn retire(&mut self) {
        self.current = None;
    }

    pub(crate) fn retire_rows(&mut self, removed: impl Fn(u64) -> bool) {
        if self.active().is_some_and(|m| m.targets_row(removed)) {
            self.retire();
        }
    }

    // A search observation may move all targets together. Only a menu
    // bound to the complete prior selection can follow that restoration.
    pub(crate) fn selected_rows(&mut self, selection: &[u64]) -> Option<MenuRows<'_>> {
        self.current
            .as_mut()?
            .row_targets
            .as_deref_mut()
            .filter(|rows| !rows.is_empty() && *rows == selection)
            .map(MenuRows)
    }
}

pub(crate) struct MenuRows<'a>(&'a mut [u64]);

impl MenuRows<'_> {
    pub(crate) fn restore(self, ordinals: &[u64]) -> bool {
        if self.0.len() != ordinals.len() {
            return false;
        }
        self.0.copy_from_slice(ordinals);
        true
    }
}

pub(crate) struct MenuSession {
    pub view: gpui_kit::AnyView,
    pub position: Point<Pixels>,
    row_targets: Option<Vec<u64>>,
    focus: gpui_kit::FocusHandle,
    return_focus: FocusHandle,
    _dismiss: Subscription,
    _load: Vec<Task<()>>,
    contents: Contents,
}

impl MenuSession {
    pub(crate) fn targets_row(&self, matches: impl Fn(u64) -> bool) -> bool {
        self.row_targets
            .as_ref()
            .is_some_and(|rows| rows.iter().copied().any(matches))
    }

    #[cfg(test)]
    pub(crate) fn measurement(&self) -> (usize, bool, bool) {
        let content = &self.contents;
        (content.shown.len(), content.pending > 0, content.failed)
    }

    pub fn is_loading(&self) -> bool {
        self.contents.pending > 0
    }

    pub fn waiting_for_first_command(&self) -> bool {
        self.is_loading() && self.contents.shown.is_empty()
    }
}

#[derive(Clone)]
struct Selection {
    keymap: Rc<drift_core::v1::Keymap>,
    owner: WeakEntity<Explorer>,
    locale: Locale,
    menu: WeakEntity<Panel>,
    path: Rc<PathBuf>,
    items: Rc<Vec<ItemTarget>>,
    tree_item: Option<gpui_kit::SharedString>,
    detail: gpui_kit::SharedString,
    icon_probe: crate::icons::Probe,
    kind: MenuKind,
    actions: Option<Arc<dyn MenuActions>>,
    icons: Rc<RefCell<artwork::MissingIcons>>,
    // Disabled layout slots can acquire a new button when a real row arrives.
    // The original choice never becomes executable.
    live_slots: Rc<RefCell<Vec<MenuItem>>>,
}

impl Selection {
    fn listen(
        &self,
        index: usize,
        additional: async_channel::Receiver<MenuPage>,
        window: &mut Window,
        cx: &mut Context<Explorer>,
    ) -> Task<()> {
        let selection = self.clone();
        let timeout = cx.background_executor().timer(LOOKUP_LIMIT);
        cx.spawn_in(window, async move |view, cx| {
            let mut deadline = std::pin::pin!(timeout);
            loop {
                let page = match select(std::pin::pin!(additional.recv()), deadline.as_mut()).await
                {
                    Either::Left((Ok(page), _))
                        if page.valid_for(selection.menu.entity_id().as_u64()) =>
                    {
                        Some(page)
                    }
                    _ => None,
                };
                let finished = page.as_ref().is_none_or(|page| !page.is_pending());
                let received = view.update_in(cx, |view, window, cx| {
                    view.receive_menu_page(&selection, index, page, window, cx)
                });
                if finished || received.is_err() {
                    break;
                }
            }
        })
    }

    fn run(&self, command: Command, window: &mut Window, cx: &mut App) {
        let _ = self.owner.update(cx, |this, cx| {
            if !this.menu.owns(self.menu.entity_id()) {
                return;
            }
            // Enqueue a preview click before releasing the menu's reply receiver.
            if let Command::Run(choice) = command
                && let Some(actions) = &self.actions
            {
                this.feedback
                    .watch_action(actions.invoke(choice), window, cx);
            }
            this.close_menu(window, cx);
            match command {
                Command::Open => this.open_item(
                    (*self.path).clone(),
                    self.kind == MenuKind::Folder,
                    window,
                    cx,
                ),
                Command::OpenTab => {
                    this.dispatch(Action::OpenTab(location(&self.path)), window, cx)
                }
                Command::Reveal => this.reveal_hit(
                    crate::search::Hit {
                        path: (*self.path).clone(),
                        directory: self.kind == MenuKind::Folder,
                    },
                    window,
                    cx,
                ),
                Command::NewFolder => this.create_folder(&self.path, window, cx),
                Command::Analyze => this.analyze_folders(&self.items, window, cx),
                Command::File(FileAction::Paste) => this.paste_into(&self.path, window, cx),
                Command::File(action) => this.run_items(
                    action,
                    (*self.items).clone(),
                    self.tree_item.clone(),
                    window,
                    cx,
                ),
                Command::Pin => this.put_shortcut(&self.path, this.tree.shortcut_count(), cx),
                Command::Unpin => {
                    if let Some(id) = self
                        .tree_item
                        .as_ref()
                        .and_then(|item| this.tree.shortcut_id(item))
                    {
                        this.unpin(id, cx);
                    }
                }
                Command::Wrap { id, section } => {
                    if let Some(item) = this.tree.shortcut_state().entry(id) {
                        this.create_group(item.parent, section, vec![id], window, cx);
                    }
                }
                Command::Refresh => this.dispatch(Action::Refresh(Empty {}), window, cx),
                Command::Run(_) => {}
            }
        });
    }
}

#[derive(Clone, Copy)]
struct ToolbarAction {
    label: Message,
    command: Command,
    enabled: bool,
}

impl ToolbarAction {
    fn edit(&self) -> bool {
        matches!(
            self.command,
            Command::File(FileAction::Rename | FileAction::Delete | FileAction::DeletePermanently)
        )
    }

    fn file(action: FileAction, enabled: bool) -> Self {
        Self {
            label: action.binding().0,
            command: Command::File(action),
            enabled,
        }
    }
}

#[derive(Default)]
struct Contents {
    toolbar: Vec<ToolbarAction>,
    first: Vec<(Message, Command)>,
    groups: Vec<MenuPage>,
    pending: usize,
    // Provider pages are replaceable snapshots. The visible extension rows
    // keep their original choices and order for the lifetime of the popup.
    shown: Vec<MenuItem>,
    last_group: Option<usize>,
    failed: bool,
    hidden: Vec<String>,
}

impl Contents {
    fn status(&self) -> Option<Message> {
        (self.pending == 0 && self.failed && self.shown.is_empty()).then_some(text::MENU_PARTIAL)
    }

    fn update(&mut self, index: usize, page: MenuPage) {
        if !page.is_pending() {
            self.pending -= 1;
        }
        self.failed |= page.failure().is_some();
        self.groups[index] = page;
    }

    // The transport cannot report success. On interruption keep the last
    // visible confirmations and retire only the unresolved hints.
    fn interrupt(&mut self, index: usize) {
        let page = &self.groups[index];
        let failed = MenuPage::finished(
            page.request_id,
            page.items
                .iter()
                .filter(|row| !row.provisional)
                .cloned()
                .collect(),
            Some(ActionError::Interrupted),
        );
        self.update(index, failed);
    }

    // Discovery and display share the same top-level rows. Deduplicate before
    // filtering so hiding a command cannot expose a second provider's copy.
    fn provider_rows(&self, index: usize) -> impl Iterator<Item = &MenuItem> {
        // The app and Shell can use different languages. A command already
        // promoted to the toolbar may arrive as either a leaf or a submenu.
        self.groups[index].items.iter().filter(move |item| {
            !self.toolbar.iter().any(|action| {
                Locale::all()
                    .any(|locale| item.label.eq_ignore_ascii_case(locale.text(action.label)))
            }) && !self.groups[..index]
                .iter()
                .flat_map(|group| &group.items)
                .any(|other| (!other.provisional || item.provisional) && same_command(item, other))
        })
    }

    fn publish(&mut self, index: usize, preview: bool) {
        let mut separator = self.last_group != Some(index);
        let mut additions = Vec::new();
        for row in self.provider_rows(index) {
            if !preview
                && (row.provisional
                    || self
                        .shown
                        .iter()
                        .any(|old| old.choice == row.choice || same_command(old, row)))
            {
                continue;
            }
            separator |= row.separator_before;
            if command_visible(&self.hidden, &row.visibility_key) {
                let mut row = row.clone();
                row.separator_before = std::mem::take(&mut separator);
                additions.push(row);
            }
        }
        if !additions.is_empty() {
            self.last_group = Some(index);
            self.shown.extend(additions);
        }
    }
}

// Only for presentation. A click always carries its original MenuChoice.
fn same_command(item: &MenuItem, other: &MenuItem) -> bool {
    (!item.visibility_key.is_empty() && item.visibility_key == other.visibility_key)
        || (item.label == other.label && item.submenu == other.submenu)
}

impl Explorer {
    fn receive_menu_page(
        &mut self,
        selection: &Selection,
        index: usize,
        page: Option<MenuPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self
            .menu
            .current
            .as_mut()
            .filter(|s| s.view.entity_id() == selection.menu.entity_id())
        else {
            return;
        };
        let Some(panel) = selection.menu.upgrade() else {
            return;
        };
        let contents = &mut session.contents;
        match page {
            Some(page) => contents.update(index, page),
            None => contents.interrupt(index),
        }
        // A different provider may still be busy when the user closes the
        // menu. Remember confirmations independently of the display schedule.
        self.settings.context_menu.observe(
            "",
            contents.provider_rows(index),
            selection.actions.as_ref(),
            cx,
        );
        let previous = contents.shown.len();
        if previous != 0 && !selection.icons.borrow().is_empty() {
            panel.update(cx, |_, cx| {
                selection.icons.borrow_mut().confirm(
                    &contents.groups[index].items,
                    selection.actions.as_ref(),
                    cx,
                );
            });
        }
        contents.publish(index, false);
        // Only the wait cursor depends on the first visible extension.
        if previous == 0 && (!contents.shown.is_empty() || contents.pending == 0) {
            cx.notify();
        }
        if contents.pending == 0 && contents.shown.is_empty() {
            panel.update(cx, |menu, cx| {
                contents.render(
                    selection,
                    &self.settings.values.pinned_menu_commands,
                    menu,
                    window,
                    cx,
                );
                cx.notify();
            });
            return;
        }

        let mut slots = selection.live_slots.borrow_mut();
        let old_len = slots.len();
        for row in contents.provider_rows(index) {
            if row.preview_slot != 0
                && !row.provisional
                && command_visible(&contents.hidden, &row.visibility_key)
                && !slots.iter().any(|old| old.preview_slot == row.preview_slot)
            {
                slots.push(row.clone());
            }
        }
        let activated = old_len != slots.len();
        drop(slots);
        if previous < contents.shown.len() {
            self.settings
                .context_menu
                .restore_icons(&mut contents.shown[previous..]);
            contents.append_to(&panel, previous, selection, window, cx);
        } else if activated {
            panel.update(cx, |_, cx| cx.notify());
        }
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.menu.current.take() {
            if session.focus.contains_focused(window, cx) || window.focused(cx).is_none() {
                session.return_focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    pub fn menu_for(
        &self,
        path: PathBuf,
        target: Target,
        probe: crate::icons::Probe,
        cx: &Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        let scan = self.active().scan_id;
        let origin = self.tabs.origin();
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            let targets_row = matches!(target, Target::Entry(_) | Target::Result(_));
            if this.tabs.active_id() != origin.tab()
                || this.active().scan_id != scan
                || (targets_row && this.tabs.origin() != origin)
            {
                return;
            }
            let occurrence = match &target {
                Target::Place { id, .. } => this.tree.shortcut_id(id),
                _ => None,
            };
            if let Some(id) = occurrence
                && this.tree.members_for(id).len() > 1
            {
                this.location_menu(Some(id), event.position, window, cx);
                return;
            }
            this.tree.clear_marks();
            let return_focus = if occurrence.is_some() {
                this.tree.select_shortcut(occurrence, cx);
                this.tree.state.read(cx).focus_handle(cx)
            } else {
                this.focus.clone()
            };
            let view = this.tabs.listing_mut(origin.tab()).unwrap();
            let kind = match target {
                Target::Entry(ref row) => {
                    let ordinal = row.ordinal;
                    if !view.selection.contains(ordinal) {
                        view.select(ordinal, false, false);
                    }
                    if view.selection.ordinals.len() > 1 {
                        MenuKind::Selection
                    } else if row.directory {
                        MenuKind::Folder
                    } else {
                        MenuKind::File
                    }
                }
                Target::Result(ref row) => {
                    if let Some(search) = view.search()
                        && !search.displays(row)
                    {
                        return;
                    }
                    let Some(hit) = view.result_hit(row.ordinal).filter(|hit| hit.path == path)
                    else {
                        return;
                    };
                    let single = if hit.directory {
                        MenuKind::Folder
                    } else {
                        MenuKind::File
                    };
                    if !view.selection.contains(row.ordinal) {
                        view.select(row.ordinal, false, false);
                    }
                    if view.selection.ordinals.len() > 1 {
                        MenuKind::Selection
                    } else {
                        single
                    }
                }
                Target::Place { .. } => MenuKind::Folder,
                Target::Background => {
                    view.clear_selection();
                    MenuKind::Background
                }
            };
            let row_targets = targets_row.then(|| view.selection.ordinals.clone());
            let items = if kind == MenuKind::Selection {
                let Some(items) = this.active().selected_targets(|| this.current_path(), true)
                else {
                    return;
                };
                items
            } else {
                Vec::new()
            };
            this.gesture.cancel_press();
            let position = event.position;
            let popup = cx.new(Panel::root);
            platform::redraw_on_change(&popup, window, cx);
            let id = popup.entity_id();
            let single = items.is_empty().then(|| platform::encode(path.as_os_str()));
            let targets = if items.is_empty() {
                vec![match &target {
                    Target::Entry(row) => row.target(&path),
                    Target::Place { id, .. } => this.tree.target(id, &path),
                    _ => item_target(&path, kind != MenuKind::File),
                }]
            } else {
                items.clone()
            };
            let response = (this.host.menu)(
                MenuRequest {
                    request_id: id.as_u64(),
                    path: single,
                    items,
                    kind: kind.into(),
                    extended: event.modifiers.shift,
                },
                this.locale,
            );
            let mut groups = vec![];
            let mut replies = vec![];
            let mut failed = response.is_err();
            let actions = response.ok().map(|content| {
                if content.immediate.valid_for(id.as_u64()) && !content.immediate.is_pending() {
                    failed |= content.immediate.failure().is_some();
                    groups.push(content.immediate);
                } else {
                    failed = true;
                    groups.push(MenuPage::failed(id.as_u64(), ActionError::Interrupted));
                }
                for section in content.sections {
                    if !section.preview.is_pending() || !section.preview.valid_for(id.as_u64()) {
                        failed = true;
                        continue;
                    }
                    replies.push((groups.len(), section.additional));
                    groups.push(section.preview);
                }
                content.actions
            });
            let pinned = (matches!(kind, MenuKind::Folder | MenuKind::Background)
                && this.tree.can_pin(&path))
            .then_some(occurrence.is_some());
            let directory = path.is_absolute() && platform::server(&path).is_none();
            let result = matches!(target, Target::Result(_)).then_some(path.as_path());
            let mut first = local_actions(kind, pinned, directory, result, &targets);
            if let Some(id) = occurrence
                && let Some(item) = this.tree.shortcut_state().entry(id)
                && this.tree.shortcut_state().can_group(item.parent, &[id])
            {
                if item.parent == 0 {
                    first.push((text::WRAP_SECTION, Command::Wrap { id, section: true }));
                }
                first.push((text::WRAP_GROUP, Command::Wrap { id, section: false }));
            }
            let can_cut = kind != MenuKind::Background && platform::mutable_items(&targets);
            let mutable = can_cut && !matches!(target, Target::Place { root: true, .. });
            let can_paste = matches!(kind, MenuKind::Folder | MenuKind::Background)
                && directory
                && this.can_paste();
            let toolbar = if kind == MenuKind::Background {
                vec![
                    ToolbarAction {
                        label: text::MENU_NEW_FOLDER,
                        command: Command::NewFolder,
                        enabled: directory,
                    },
                    ToolbarAction::file(FileAction::Paste, can_paste),
                    ToolbarAction::file(FileAction::CopyPath, true),
                ]
            } else {
                let delete = if event.modifiers.shift {
                    FileAction::DeletePermanently
                } else {
                    FileAction::Delete
                };
                let mut buttons = vec![
                    ToolbarAction::file(FileAction::Copy, true),
                    ToolbarAction::file(FileAction::Cut, can_cut),
                    ToolbarAction::file(FileAction::CopyPath, true),
                ];
                if kind == MenuKind::Folder {
                    buttons.push(ToolbarAction::file(FileAction::Paste, can_paste));
                }
                buttons.push(ToolbarAction::file(
                    FileAction::Rename,
                    mutable && kind != MenuKind::Selection,
                ));
                buttons.push(ToolbarAction::file(delete, mutable));
                buttons
            };
            let selection = Selection {
                keymap: this.settings.keyboard.map.clone(),
                owner: cx.weak_entity(),
                locale: this.locale,
                menu: popup.downgrade(),
                path: Rc::new(path.clone()),
                items: Rc::new(targets),
                tree_item: match &target {
                    Target::Place { id, .. } => Some(id.clone()),
                    _ => None,
                },
                icon_probe: if matches!(kind, MenuKind::Folder | MenuKind::Background) {
                    this.host.places.folder_probe(&path, probe.clone())
                } else {
                    probe.clone()
                },
                detail: match &target {
                    Target::Entry(row) if kind == MenuKind::File => {
                        row.display(this.locale, false).1
                    }
                    _ => Default::default(),
                },
                kind,
                actions,
                icons: Default::default(),
                live_slots: Default::default(),
            };
            let mut contents = Contents {
                toolbar,
                first,
                groups,
                pending: replies.len(),
                failed,
                hidden: this.settings.values.hidden_menu_commands.clone(),
                ..Default::default()
            };
            for index in 1..contents.groups.len() {
                contents.publish(index, true);
            }
            this.settings
                .context_menu
                .restore_icons(&mut contents.shown);
            if !contents.groups.is_empty() {
                this.settings.context_menu.observe(
                    "",
                    contents.provider_rows(0),
                    selection.actions.as_ref(),
                    cx,
                );
            }
            popup.update(cx, |menu, cx| {
                contents.render(
                    &selection,
                    &this.settings.values.pinned_menu_commands,
                    menu,
                    window,
                    cx,
                )
            });
            let dismiss = cx.subscribe_in(
                &popup,
                window,
                |this, view, _: &DismissEvent, window, cx| {
                    if this.menu.owns(view.entity_id()) {
                        this.close_menu(window, cx);
                    }
                },
            );
            let load = replies
                .into_iter()
                .map(|(index, additional)| selection.listen(index, additional, window, cx))
                .collect();
            let focus = popup.read(cx).focus_handle(cx);
            focus.focus(window, cx);
            this.menu.current = Some(MenuSession {
                view: popup.into(),
                position,
                row_targets,
                focus,
                return_focus,
                _dismiss: dismiss,
                _load: load,
                contents,
            });
            cx.notify();
        })
    }
}

#[test]
fn timeout_retires_unconfirmed_rows_only_from_the_live_list() {
    let item = |token, provisional| MenuItem {
        choice: Some(MenuChoice {
            request_id: 1,
            token,
        }),
        label: format!("Command {token}"),
        provisional,
        enabled: true,
        ..Default::default()
    };
    let mut page = MenuPage::progress(1, vec![item(1, true), item(2, true)]);
    let mut contents = Contents {
        toolbar: vec![],
        first: vec![],
        groups: vec![page.clone()],
        pending: 1,
        shown: page.items.clone(),
        failed: false,
        ..Default::default()
    };
    assert_eq!(contents.status(), None);
    page.items[0].provisional = false;
    contents.update(0, page);
    contents.interrupt(0);
    assert_eq!(contents.groups[0].items, [item(1, false)]);
    assert_eq!(contents.status(), None);
}

#[test]
fn toolbar_owns_new_folder_across_cached_and_live_menu_groups() {
    let command = |label: &str, submenu, provisional| MenuItem {
        label: label.into(),
        submenu,
        provisional,
        ..Default::default()
    };
    let page = |items| MenuPage::finished(13, items, None);
    let mut contents = Contents {
        toolbar: vec![ToolbarAction {
            label: text::MENU_NEW_FOLDER,
            command: Command::NewFolder,
            enabled: true,
        }],
        first: vec![],
        groups: vec![
            page(vec![]),
            page(vec![command("새 폴더", true, true)]),
            page(vec![
                command("New folder", false, true),
                command("새로 만들기", true, false),
            ]),
        ],
        pending: 2,
        failed: false,
        ..Default::default()
    };
    contents.publish(1, true);
    contents.publish(2, true);
    assert_eq!(
        contents
            .shown
            .iter()
            .map(|r| r.label.as_str())
            .collect::<Vec<_>>(),
        ["새로 만들기"]
    );
    contents.update(1, page(vec![command("새 폴더", true, false)]));
    contents.update(
        2,
        page(vec![
            command("새 폴더", false, false),
            command("새로 만들기", true, false),
        ]),
    );
    contents.publish(1, false);
    contents.publish(2, false);
    let rows = contents.shown;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "새로 만들기");
    assert!(rows[0].submenu);
}
