//! Drift owns the popup. Providers supply presentation data and session-bound actions.
mod artwork;
mod layout;
pub(crate) use artwork::RowIcon;
use layout::{MenuSize, Wrap};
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
    App, Context, CursorStyle, DismissEvent, Entity, EntityId, FocusHandle, Focusable,
    InteractiveElement, MouseDownEvent, ParentElement, Pixels, Point, Styled, Subscription, Task,
    WeakEntity, Window,
    base::{
        TestSupportExt,
        actions::{Confirm, SelectDown, SelectUp},
    },
    component::{
        Disableable, Icon, Side,
        button::{Button, ButtonVariants},
        menu::{PopupMenu, PopupMenuItem},
    },
    div,
    prelude::FluentBuilder,
    px,
};

use crate::{
    explorer::{Explorer, FileAction},
    filesystem::{OpenReply, Transfer, item_target, location},
    localization::{Locale, Message, text},
    platform,
    theme::tokens::{
        BODY_LINE, BODY_SIZE, FONT_FAMILY, ICON_GAP, ICON_SIZE, INSET, ROW_HEIGHT, TIGHT_GAP,
        Typography,
    },
};

#[derive(Clone)]
pub enum Target {
    Entry(Arc<crate::listing::Row>),
    Search(usize),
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
const LOOKUP_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
pub struct Section {
    pub preview: MenuPage,
    pub additional: async_channel::Receiver<MenuPage>,
}

// Local gestures never become external command identifiers.
#[derive(Clone, Copy)]
pub(crate) enum Command {
    Open,
    OpenTab,
    Reveal,
    NewFolder,
    File(FileAction),
    Refresh,
    Pin,
    Unpin,
    Run(MenuChoice),
}

pub(crate) fn local_actions(
    kind: MenuKind,
    pinned: Option<bool>,
    mutable: bool,
    extended: bool,
) -> Vec<(Message, Command)> {
    let mut actions = match kind {
        MenuKind::Background => vec![(text::MENU_REFRESH, Command::Refresh)],
        MenuKind::Folder => vec![
            (text::MENU_OPEN, Command::Open),
            (text::MENU_OPEN_TAB, Command::OpenTab),
        ],
        MenuKind::File => vec![(text::MENU_OPEN, Command::Open)],
        MenuKind::Selection => vec![],
        MenuKind::Unspecified => return Vec::new(),
    };
    if let Some(pinned) = pinned {
        actions.push(if pinned {
            (text::MENU_UNPIN, Command::Unpin)
        } else {
            (text::MENU_PIN, Command::Pin)
        });
    }
    for action in FileAction::ALL {
        let visible = match action {
            FileAction::Copy | FileAction::Cut => kind != MenuKind::Background,
            FileAction::Paste => matches!(kind, MenuKind::Background | MenuKind::Folder),
            FileAction::CopyPath => true,
            FileAction::Rename => mutable && matches!(kind, MenuKind::Folder | MenuKind::File),
            FileAction::Delete => mutable && !extended,
            FileAction::DeletePermanently => mutable && extended,
        };
        if visible {
            actions.push((action.binding().0, Command::File(action)));
        }
    }
    actions
}

pub(crate) fn popup(window: &Window, cx: &App, menu: PopupMenu) -> PopupMenu {
    MenuSize::measure(window, cx, px(264.), std::iter::empty()).apply(menu)
}

pub(crate) fn command_row(
    label: String,
    enabled: bool,
    checked: bool,
    icon: RowIcon,
    wrap: Option<Wrap>,
    decorate: impl Fn(gpui_kit::Div, &App) -> gpui_kit::Div + 'static,
) -> PopupMenuItem {
    let name = label.clone();
    PopupMenuItem::element(move |window, cx| {
        let height = wrap.map_or(ROW_HEIGHT * crate::theme::tokens::zoom(window), |w| {
            w.height
        });
        let row = div()
            .flex()
            .items_center()
            .flex_1()
            .min_w(px(0.))
            .min_h(height)
            .gap(ICON_GAP)
            .cursor(if enabled {
                CursorStyle::Arrow
            } else {
                CursorStyle::OperationNotAllowed
            })
            .child(icon.render(enabled))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .when_some(wrap, |el, w| el.max_w(w.limit))
                    .font_family(FONT_FAMILY)
                    .body_text()
                    .whitespace_normal()
                    .child(name.clone()),
            );
        decorate(row, cx)
    })
    // The kit's normal slot accepts single-color SVGs only. Use the row's
    // own fixed slot for both full-color artwork and themed symbols.
    .icon(Icon::empty().size(px(1.)).invisible())
    .accessibility_label(label)
    .checked(checked)
    .disabled(!enabled)
}

pub struct MenuSession {
    pub view: Entity<PopupMenu>,
    pub position: Point<Pixels>,
    pub row_targets: Option<Vec<u64>>,
    focus: gpui_kit::FocusHandle,
    _dismiss: Subscription,
    _load: Vec<Task<()>>,
    contents: Rc<RefCell<Contents>>,
}

impl MenuSession {
    pub fn is_loading(&self) -> bool {
        self.contents.borrow().loading()
    }
}

#[derive(Clone)]
struct Selection {
    keymap: Rc<drift_core::v1::Keymap>,
    owner: WeakEntity<Explorer>,
    locale: Locale,
    menu: EntityId,
    path: Rc<PathBuf>,
    items: Rc<Vec<ItemTarget>>,
    tree_item: Option<gpui_kit::SharedString>,
    can_paste: bool,
    kind: MenuKind,
    actions: Option<Arc<dyn MenuActions>>,
    icons: Rc<RefCell<std::collections::HashMap<u64, RowIcon>>>,
}

impl Selection {
    fn run(&self, command: Command, window: &mut Window, cx: &mut App) {
        let _ = self.owner.update(cx, |this, cx| {
            if !this
                .menu_session
                .as_ref()
                .is_some_and(|m| m.view.entity_id() == self.menu)
            {
                return;
            }
            // Enqueue a preview click before releasing the menu's reply receiver.
            if let Command::Run(choice) = command
                && let Some(actions) = &self.actions
            {
                this.watch_action(actions.invoke(choice), window, cx);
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
                Command::NewFolder => this.transfer(
                    Transfer::CreateFolder(drift_core::v1::CreateFolder {
                        destination: Some(platform::encode(self.path.as_os_str())),
                        name: self.locale.text(text::MENU_NEW_FOLDER).into(),
                    }),
                    window,
                    cx,
                ),
                Command::File(FileAction::Paste) => this.paste_into(&self.path, window, cx),
                Command::File(action) => this.run_items(
                    action,
                    (*self.items).clone(),
                    self.tree_item.clone(),
                    window,
                    cx,
                ),
                Command::Pin => this.put_shortcut(&self.path, this.tree.shortcut_count(), cx),
                Command::Unpin => this.unpin(&self.path, cx),
                Command::Refresh => this.dispatch(Action::Refresh(Empty {}), window, cx),
                Command::Run(_) => {}
            }
        });
    }

    fn row(
        &self,
        label: String,
        enabled: bool,
        checked: bool,
        command: Command,
        icon: RowIcon,
        wrap: Option<Wrap>,
    ) -> PopupMenuItem {
        let selection = self.clone();
        let shortcut = self.shortcut(command);
        command_row(label, enabled, checked, icon, wrap, move |row, _| {
            if let Some(shortcut) = &shortcut {
                row.child(div().secondary_text().opacity(0.65).child(shortcut.clone()))
            } else {
                row
            }
        })
        .on_click(move |_, window, cx| selection.run(command, window, cx))
    }

    fn shortcut(&self, command: Command) -> Option<String> {
        let key = match command {
            Command::File(action) => action.binding().1,
            Command::Refresh => drift_core::v1::control_binding::Command::Refresh,
            Command::Reveal => drift_core::v1::control_binding::Command::RevealResult,
            _ => return None,
        };
        Some(self.keymap.primary(key)?.chord())
    }

    fn toolbar(
        &self,
        actions: &[ToolbarAction],
        width: Pixels,
        menu_focus: FocusHandle,
    ) -> PopupMenuItem {
        let selection = self.clone();
        let actions = actions.to_vec();
        PopupMenuItem::element(move |_, _| {
            div()
                .id("menu-toolbar")
                .test_support()
                .flex()
                .flex_1()
                .min_w_0()
                .max_w(width)
                .gap(TIGHT_GAP)
                .children(actions.iter().enumerate().map(|(index, action)| {
                    let ToolbarAction {
                        label,
                        command,
                        enabled,
                    } = *action;
                    let label = selection.locale.text(label);
                    let icon = RowIcon::local(command, selection.kind);
                    let selection = selection.clone();
                    Button::new(("menu-action", index))
                        .ghost()
                        .flex_grow_1()
                        .min_w_0()
                        .h_auto()
                        .px(INSET)
                        .py(INSET)
                        .cursor(CursorStyle::Arrow)
                        .disabled(!enabled)
                        .tab_stop(enabled)
                        .accessibility_label(label)
                        .when_some(selection.shortcut(command), |button, shortcut| {
                            button.tooltip(format!("{label}  {shortcut}"))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(TIGHT_GAP)
                                .min_w_0()
                                .font_family(FONT_FAMILY)
                                .secondary_text()
                                .text_center()
                                .whitespace_normal()
                                .child(icon.render(enabled))
                                .child(label),
                        )
                        .when(enabled, |button| {
                            let keyboard = selection.clone();
                            let up = menu_focus.clone();
                            let down = menu_focus.clone();
                            button
                                .on_action(move |_: &SelectUp, window, cx| {
                                    up.focus(window, cx);
                                    cx.propagate();
                                })
                                .on_action(move |_: &SelectDown, window, cx| {
                                    down.focus(window, cx);
                                    cx.propagate();
                                })
                                .on_action(move |_: &Confirm, window, cx| {
                                    keyboard.run(command, window, cx);
                                })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    selection.run(command, window, cx);
                                })
                        })
                }))
        })
        // A hidden icon opts this row out of the popup's shared leading column.
        .icon(Icon::empty().hidden())
        .disabled(true)
    }

    fn child_popup(
        &self,
        menu: PopupMenu,
        choice: MenuChoice,
        heading: Option<String>,
        window: &Window,
        cx: &Context<PopupMenu>,
    ) -> PopupMenu {
        let selection = self.clone();
        let child = cx.weak_entity();
        let started = Cell::new(false);
        let load = PopupMenuItem::element(move |window, cx| {
            if !started.replace(true) {
                let selection = selection.clone();
                let child = child.clone();
                let heading = heading.clone();
                let rx = selection.actions.clone().unwrap().expand(choice);
                let timeout = cx.background_executor().timer(LOOKUP_LIMIT);
                window
                    .spawn(cx, async move |cx| {
                        let page = match select(std::pin::pin!(rx.recv()), std::pin::pin!(timeout))
                            .await
                        {
                            Either::Left((Ok(page), _))
                                if page.request_id == choice.request_id
                                    && !page.pending
                                    && !page.items.is_empty() =>
                            {
                                Some(page)
                            }
                            _ => None,
                        };
                        let _ = child.update_in(cx, |popup, window, cx| {
                            popup.rebuild(window, cx, |menu, window, cx| {
                                let items = page.as_ref().map_or(&[][..], |p| p.items.as_slice());
                                let labels = items
                                    .iter()
                                    .map(|item| item.label.as_str())
                                    .chain(heading.as_deref());
                                let size = MenuSize::measure(window, cx, px(220.), labels);
                                let mut menu = size.apply(menu);
                                if let Some(title) = heading {
                                    let wrap = size.wrap(window, &title);
                                    menu = menu.item(command_row(
                                        title,
                                        false,
                                        false,
                                        RowIcon::Empty,
                                        wrap,
                                        |row, _| row,
                                    ));
                                }
                                let Some(page) = page else {
                                    return menu
                                        .label(selection.locale.text(text::MENU_UNAVAILABLE));
                                };
                                selection.append(menu, &page.items, &size, window, cx)
                            });
                        });
                    })
                    .detach();
            }
            div().child(selection.locale.text(text::MENU_LOADING))
        });
        MenuSize::measure(window, cx, px(220.), std::iter::empty())
            .apply(menu)
            .item(load.disabled(true))
    }

    fn append(
        &self,
        mut menu: PopupMenu,
        items: &[MenuItem],
        size: &MenuSize,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        for item in items {
            let Some(choice) = item.choice.filter(|c| c.request_id == self.menu.as_u64()) else {
                continue;
            };
            let label = item.label.clone();
            let wrap = size.wrap(window, &label);
            if item.separator_before {
                menu = menu.separator()
            }
            if item.submenu && item.enabled && self.actions.is_some() {
                // The child is constructed now but first rendered only when its row opens.
                let selection = self.clone();
                let icon = artwork::submenu_icon(item);
                // The kit keeps submenu triggers on a single line. For an
                // oversized trigger expose the full caption inside the child.
                let heading = wrap.map(|_| label.clone());
                menu = menu.submenu_with_icon(
                    Some(icon),
                    label,
                    window,
                    cx,
                    move |menu, window, cx| {
                        platform::redraw_on_change(&cx.entity(), window, cx);
                        selection.child_popup(menu, choice, heading.clone(), window, cx)
                    },
                );
            } else {
                // Partial snapshots retain their original token. Reuse a live
                // row's artwork instead of decoding it again on every rebuild.
                let icon = if cx.entity_id() == self.menu {
                    self.icons
                        .borrow_mut()
                        .entry(choice.token)
                        .or_insert_with(|| {
                            RowIcon::provided(item, choice, self.actions.as_ref(), cx)
                        })
                        .clone()
                } else {
                    RowIcon::provided(item, choice, self.actions.as_ref(), cx)
                };
                menu = menu.item(self.row(
                    label,
                    item.enabled,
                    item.checked,
                    Command::Run(choice),
                    icon,
                    wrap,
                ));
            }
        }
        menu
    }
}

#[derive(Clone, Copy)]
struct ToolbarAction {
    label: Message,
    command: Command,
    enabled: bool,
}

impl ToolbarAction {
    fn file(action: FileAction, enabled: bool) -> Self {
        Self {
            label: action.binding().0,
            command: Command::File(action),
            enabled,
        }
    }
}

struct Contents {
    toolbar: Vec<ToolbarAction>,
    first: Vec<(Message, Command)>,
    groups: Vec<MenuPage>,
    pending: usize,
    previewed: bool,
    failed: bool,
}

impl Contents {
    fn loading(&self) -> bool {
        self.pending > 0 && !self.previewed
    }

    fn status(&self) -> Option<Message> {
        if self.loading() {
            Some(text::MENU_LOADING_MORE)
        } else if self.failed {
            Some(text::MENU_PARTIAL)
        } else {
            None
        }
    }

    // PopupMenu::rebuild resets keyboard selection and closes submenus.
    // A confirmation with an unchanged popup token needs no layout update.
    fn update(&mut self, index: usize, mut page: MenuPage) -> bool {
        let previous = self.status();
        if !page.pending {
            self.pending -= 1;
            page.items.retain(|row| !row.provisional);
        }
        self.failed |= page.failure.is_some();
        let group = &mut self.groups[index];
        for (old, new) in group.items.iter_mut().zip(&page.items) {
            old.provisional = new.provisional;
        }
        let changed = group.items != page.items;
        *group = page;
        changed || self.status() != previous
    }

    // The transport cannot report success. On interruption keep the last
    // visible confirmations and retire only the unresolved hints.
    fn interrupt(&mut self, index: usize) -> bool {
        let mut page = self.groups[index].clone();
        page.pending = false;
        page.failure = Some(ActionError::Interrupted.into());
        self.update(index, page)
    }

    fn render(
        &self,
        selection: &Selection,
        mut menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let mut rows: Vec<MenuItem> = Vec::new();
        // Prefer an earlier provider for matching presentations. Never use text to invoke.
        for (index, page) in self.groups.iter().enumerate() {
            if page.request_id != selection.menu.as_u64() {
                continue;
            }
            let previous = rows.len();
            for item in &page.items {
                if rows[..previous]
                    .iter()
                    .any(|other| item.label == other.label && item.submenu == other.submenu)
                {
                    continue;
                }
                let mut row = item.clone();
                row.separator_before |= index != 0 && rows.len() == previous;
                rows.push(row);
            }
        }
        let labels = self
            .first
            .iter()
            .map(|(name, _)| selection.locale.text(*name))
            .chain(rows.iter().map(|i| i.label.as_str()));
        let status = self.status().map(|message| selection.locale.text(message));
        let toolbar_labels = self
            .toolbar
            .iter()
            .map(|action| selection.locale.text(action.label));
        let toolbar_width = layout::toolbar_width(window, toolbar_labels);
        // The menu adds 0.25rem of list padding and 0.5rem of row padding per side.
        let minimum = (toolbar_width + window.rem_size() * 1.5).max(px(264.));
        let size = MenuSize::measure(window, cx, minimum, labels.chain(status));
        let focus = menu.focus_handle(cx);
        menu = size
            .apply(menu)
            .item(selection.toolbar(&self.toolbar, toolbar_width, focus))
            .separator();
        for &(message, command) in &self.first {
            let label = selection.locale.text(message);
            let enabled = match command {
                Command::File(FileAction::Paste) => selection.can_paste,
                _ => true,
            };
            menu = menu.item(selection.row(
                label.into(),
                enabled,
                false,
                command,
                RowIcon::local(command, selection.kind),
                size.wrap(window, label),
            ));
        }
        let menu = selection.append(menu, &rows, &size, window, cx);
        if let Some(label) = status {
            menu.separator().item(command_row(
                label.into(),
                false,
                false,
                RowIcon::Empty,
                size.wrap(window, label),
                |row, _| row,
            ))
        } else {
            menu
        }
    }
}

impl Explorer {
    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.menu_session.take() {
            if session.focus.contains_focused(window, cx) || window.focused(cx).is_none() {
                self.focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    pub fn menu_for(
        &self,
        path: PathBuf,
        target: Target,
        cx: &Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        let request = self.active().request_id;
        let displayed = self.active().displayed_request;
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            let view = this.listings.get_mut(&this.session.active_tab_id).unwrap();
            let targets_row = matches!(target, Target::Entry(_) | Target::Search(_));
            if view.request_id != request || (targets_row && view.displayed_request != displayed) {
                return;
            }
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
                Target::Search(index) => {
                    let Some(search) = &mut view.search else {
                        return;
                    };
                    let Some(hit) = search.hit(index).filter(|hit| hit.item.path == path) else {
                        return;
                    };
                    let single = if hit.item.directory {
                        MenuKind::Folder
                    } else {
                        MenuKind::File
                    };
                    if !search.selected.contains_key(&index) {
                        search.select(index, false);
                    }
                    if search.selected.len() > 1 {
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
                let Some(items) = this.active().selected_targets(|| this.path(), true) else {
                    return;
                };
                items
            } else {
                Vec::new()
            };
            this.pressed = None;
            let position = event.position;
            let popup = PopupMenu::build(window, cx, |menu, window, cx| popup(window, cx, menu));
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
            let pinned = (matches!(kind, MenuKind::Folder | MenuKind::Background)
                && this.tree.can_pin(&path))
            .then(|| this.tree.pinned(&path));
            let can_cut = kind != MenuKind::Background && platform::mutable_items(&targets);
            let mutable = can_cut && !matches!(target, Target::Place { root: true, .. });
            let mut first = local_actions(kind, pinned, mutable, event.modifiers.shift);
            if matches!(target, Target::Search(_)) && kind != MenuKind::Selection {
                first.retain(|(_, cmd)| !matches!(cmd, Command::OpenTab));
                if platform::parent(&path).is_some() {
                    first.insert(1, (text::MENU_REVEAL, Command::Reveal));
                }
            }
            let mut groups = vec![];
            let mut replies = vec![];
            let actions = response.ok().map(|content| {
                groups.push(content.immediate);
                for section in content.sections {
                    replies.push((groups.len(), section.additional));
                    groups.push(section.preview);
                }
                content.actions
            });
            let failed = actions.is_none();
            let directory = path.is_absolute() && platform::server(&path).is_none();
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
                vec![
                    ToolbarAction::file(FileAction::Cut, can_cut),
                    ToolbarAction::file(FileAction::Copy, true),
                    ToolbarAction::file(FileAction::CopyPath, true),
                    ToolbarAction::file(FileAction::Rename, mutable && kind != MenuKind::Selection),
                    ToolbarAction::file(delete, mutable),
                ]
            };
            first.retain(|(_, command)| {
                !matches!(command, Command::File(action) if toolbar.iter().any(|button| {
                    matches!(button.command, Command::File(promoted) if promoted == *action)
                }))
            });
            let selection = Selection {
                keymap: this.settings.keyboard.map.clone(),
                owner: cx.weak_entity(),
                locale: this.locale,
                menu: id,
                path: Rc::new(path.clone()),
                items: Rc::new(targets),
                tree_item: match &target {
                    Target::Place { id, .. } => Some(id.clone()),
                    _ => None,
                },
                can_paste,
                kind,
                actions,
                icons: Default::default(),
            };
            let previewed = groups.iter().skip(1).any(|page| !page.items.is_empty());
            let contents = Rc::new(RefCell::new(Contents {
                previewed,
                toolbar,
                first,
                groups,
                pending: replies.len(),
                failed,
            }));
            popup.update(cx, |menu, cx| {
                menu.rebuild(window, cx, |menu, window, cx| {
                    contents.borrow().render(&selection, menu, window, cx)
                })
            });
            let dismiss = cx.subscribe_in(
                &popup,
                window,
                |this, view, _: &DismissEvent, window, cx| {
                    if this.menu_session.as_ref().is_some_and(|m| m.view == *view) {
                        this.close_menu(window, cx);
                    }
                },
            );
            let load = replies
                .into_iter()
                .map(|(index, additional)| {
                    let weak = popup.downgrade();
                    let selection = selection.clone();
                    let contents = contents.clone();
                    let timeout = cx.background_executor().timer(LOOKUP_LIMIT);
                    cx.spawn_in(window, async move |view, cx| {
                        let mut deadline = std::pin::pin!(timeout);
                        loop {
                            let page =
                                match select(std::pin::pin!(additional.recv()), deadline.as_mut())
                                    .await
                                {
                                    Either::Left((Ok(page), _))
                                        if page.request_id == id.as_u64() =>
                                    {
                                        Some(page)
                                    }
                                    _ => None,
                                };
                            let finished = page.as_ref().is_none_or(|page| !page.pending);
                            let Ok(changed) = weak.update_in(cx, |menu, window, cx| {
                                let mut contents = contents.borrow_mut();
                                let redraw = match page {
                                    Some(page) => contents.update(index, page),
                                    None => contents.interrupt(index),
                                };
                                if !redraw {
                                    return false;
                                }
                                menu.rebuild(window, cx, |menu, window, cx| {
                                    contents.render(&selection, menu, window, cx)
                                });
                                true
                            }) else {
                                break;
                            };
                            if changed {
                                let _ = view.update(cx, |_, cx| cx.notify());
                            }
                            if finished {
                                break;
                            }
                        }
                    })
                })
                .collect();
            let focus = popup.read(cx).focus_handle(cx);
            focus.focus(window, cx);
            this.menu_session = Some(MenuSession {
                view: popup,
                position,
                row_targets,
                focus,
                _dismiss: dismiss,
                _load: load,
                contents,
            });
            cx.notify();
        })
    }
}

#[test]
fn cached_menu_avoids_loading_and_selection_reset_and_retires_unconfirmed_rows() {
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
    let mut page = MenuPage {
        request_id: 1,
        items: vec![item(1, true), item(2, true)],
        failure: None,
        pending: true,
    };
    let mut contents = Contents {
        toolbar: vec![],
        first: vec![],
        groups: vec![page.clone()],
        pending: 1,
        previewed: true,
        failed: false,
    };
    assert_eq!(contents.status(), None);
    page.items[0].provisional = false;
    assert!(!contents.update(0, page));
    assert!(contents.interrupt(0));
    assert_eq!(contents.groups[0].items, [item(1, false)]);
    assert_eq!(contents.status(), Some(text::MENU_PARTIAL));
}
