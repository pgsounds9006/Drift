//! File commands need the same full-colour row at every depth. The kit's
//! stock submenu only accepts a monochrome Icon. Keep the kit's element
//! items, focus actions and popover theme, and attach children to those rows.
use super::*;
use crate::theme::tokens::{MENU_COMMAND_MIN_WIDTH, MENU_GROUP_GAP, MENU_INSET, MENU_ROW_GAP};
use drift_core::v1::MenuItem;
use gpui_kit::component::ElementExt;
use gpui_kit::{
    base::{
        A11yDisabledExt, POPUP_PRIORITY,
        actions::{Cancel, SelectLeft, SelectRight},
    },
    component::{
        ActiveTheme, IconName, Sizable, ThemeStyled, scroll::ScrollableElement, tooltip::Tooltip,
    },
    prelude::*,
    *,
};

pub(super) const PIN_ROW: &str = "menu-pinnable";

struct Row {
    item: PopupMenuItem,
    child: Option<Entity<Panel>>,
    pin_key: Option<String>,
    gap: bool,
}

struct Root {
    owner: WeakEntity<Explorer>,
    locale: Locale,
    scope: &'static str,
    pins: Vec<String>,
    builtins: usize,
    width: Pixels,
    room: Size<Pixels>,
    min_extension: Pixels,
}

impl Root {
    fn right_limit(&self) -> Option<Pixels> {
        let room = self.room.width - self.width;
        (room >= self.min_extension).then_some(room)
    }
}

impl Row {
    fn new(item: PopupMenuItem, child: Option<Entity<Panel>>) -> Self {
        Self {
            item,
            child,
            pin_key: None,
            gap: false,
        }
    }

    fn enabled(&self) -> bool {
        matches!(
            self.item,
            PopupMenuItem::ElementItem {
                disabled: false,
                ..
            }
        )
    }
}

pub(super) struct Panel {
    rows: Vec<Row>,
    selected: Option<usize>,
    expanded: bool,
    focus: FocusHandle,
    parent: Option<WeakEntity<Panel>>,
    depth: usize,
    root: Option<Root>,
    scroll: ScrollHandle,
    extensions: ScrollHandle,
    right: Rc<Cell<Option<Bounds<Pixels>>>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    width: Pixels,
    height: Pixels,
}

impl EventEmitter<DismissEvent> for Panel {}

impl Focusable for Panel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel {
    pub(super) fn root(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            rows: vec![],
            selected: None,
            expanded: false,
            parent: None,
            depth: 0,
            root: None,
            scroll: ScrollHandle::new(),
            extensions: ScrollHandle::new(),
            right: Default::default(),
            bounds: Default::default(),
            width: px(0.),
            height: px(0.),
        }
    }

    pub(super) fn reset(&mut self, size: &MenuSize) {
        self.rows.clear();
        self.root = None;
        self.selected = None;
        self.expanded = false;
        self.resize(size);
    }

    pub(super) fn resize(&mut self, size: &MenuSize) {
        self.width = size.width;
        self.height = size.height;
    }

    pub(super) fn item(&mut self, item: PopupMenuItem) {
        self.rows.push(Row::new(item, None));
    }

    pub(super) fn separator(&mut self) {
        if self
            .rows
            .last()
            .is_some_and(|row| !matches!(row.item, PopupMenuItem::Separator))
        {
            self.item(PopupMenuItem::Separator);
        }
    }

    pub(super) fn branch(
        &mut self,
        item: PopupMenuItem,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        let parent = cx.weak_entity();
        let child = cx.new(|cx| {
            let mut child = Self {
                parent: Some(parent),
                depth: self.depth + 1,
                ..Self::root(cx)
            };
            build(&mut child, window, cx);
            child
        });
        crate::platform::redraw_on_change(&child, window, cx);
        self.rows.push(Row::new(item, Some(child)));
    }

    // An empty or hidden group takes no space.
    pub(super) fn group(&mut self, build: impl FnOnce(&mut Self)) {
        let start = self.rows.len();
        build(self);
        if let Some(first) = self.rows.get_mut(start) {
            first.gap = true;
        }
    }

    pub(super) fn begin_extensions(
        &mut self,
        selection: &Selection,
        pins: &[String],
        window: &Window,
        cx: &App,
    ) {
        let scope = match selection.kind {
            MenuKind::File => "file",
            MenuKind::Folder if selection.tree_item.is_some() => "location",
            MenuKind::Folder => "folder",
            MenuKind::Selection => "selection",
            MenuKind::Background => "background",
            MenuKind::Unspecified => unreachable!("popup has a concrete target"),
        };
        self.root = Some(Root {
            owner: selection.owner.clone(),
            locale: selection.locale,
            scope,
            pins: pins.to_vec(),
            builtins: self.rows.len(),
            width: self.width,
            room: layout::room(window, cx),
            min_extension: (MENU_COMMAND_MIN_WIDTH + MENU_INSET * 2.) * zoom(window),
        });
        self.width = px(0.);
    }

    pub(super) fn in_extensions(&self) -> bool {
        self.root.is_some()
    }

    pub(super) fn extension_size(&self, window: &Window, cx: &App, rows: &[MenuItem]) -> MenuSize {
        let root = self.root.as_ref().unwrap();
        MenuSize::within(
            window,
            cx,
            self.width.max(root.min_extension),
            root.right_limit().unwrap_or(root.width),
            MENU_INSET,
            rows.iter().map(|r| r.label.as_str()),
        )
    }

    pub(super) fn decorate_extension(&mut self, item: &MenuItem) {
        let Some(root) = &self.root else { return };
        let row = self.rows.last_mut().unwrap();
        row.gap = item.separator_before;
        // No guess based on the label. The provider removes ambiguous keys
        // and can withhold a caption that might contain the target's name.
        if item.visibility_key.is_empty() || item.settings_label.is_empty() {
            return;
        }
        let kind = if item.submenu { "menu" } else { "command" };
        row.pin_key = Some(format!("{}:{kind}:{}", root.scope, item.visibility_key));
    }

    fn pinned(&self, row: &Row) -> bool {
        self.root
            .as_ref()
            .zip(row.pin_key.as_ref())
            .is_some_and(|(root, key)| root.pins.binary_search(key).is_ok())
    }

    fn toggle_pin(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = &mut self.root else { return };
        let Some(key) = self.rows.get(i).and_then(|row| row.pin_key.as_ref()) else {
            return;
        };
        let id = cx.entity_id();
        let _ = root.owner.update(cx, |view, cx| {
            if view
                .menu_session
                .as_ref()
                .is_none_or(|s| s.view.entity_id() != id)
            {
                return;
            }
            view.change_settings(
                |prefs| {
                    let pins = &mut prefs.pinned_menu_commands;
                    match pins.binary_search(key) {
                        Ok(index) => {
                            pins.remove(index);
                        }
                        Err(index) => pins.insert(index, key.clone()),
                    }
                    root.pins.clone_from(pins);
                },
                cx,
            );
        });
        self.expanded = false;
        self.selected = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    // Keep provider rows and bound children in place. Only the visual order
    // changes, so unpinning also recovers the original provider order.
    fn columns(&self) -> (Vec<usize>, Vec<usize>) {
        let Some(root) = &self.root else {
            return ((0..self.rows.len()).collect(), vec![]);
        };
        let (mut left, mut right): (Vec<_>, Vec<_>) =
            (0..self.rows.len()).partition(|&i| i < root.builtins || self.pinned(&self.rows[i]));
        if root.right_limit().is_none() || left.is_empty() {
            left.append(&mut right);
        }
        (left, right)
    }

    fn active_child(&self) -> Option<&Entity<Self>> {
        if !self.expanded {
            return None;
        }
        self.rows.get(self.selected?)?.child.as_ref()
    }

    fn contains(&self, point: Point<Pixels>, cx: &App) -> bool {
        self.bounds.get().contains(&point)
            || self.right.get().is_some_and(|b| b.contains(&point))
            || self
                .active_child()
                .is_some_and(|child| child.read(cx).contains(point, cx))
    }

    pub(super) fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let (mut order, right) = self.columns();
        let split = order.len();
        order.extend(right);
        let n = order.len();
        let start = self
            .selected
            .and_then(|i| order.iter().position(|&j| i == j))
            .unwrap_or(if forward { n.saturating_sub(1) } else { 0 });
        for offset in 1..=n {
            let at = (start + if forward { offset } else { n - offset }) % n;
            let i = order[at];
            if self.rows[i].enabled() {
                self.selected = Some(i);
                self.expanded = false;
                if at < split {
                    self.scroll.scroll_to_item(at);
                } else {
                    self.extensions.scroll_to_item(at - split);
                }
                cx.notify();
                break;
            }
        }
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(child) = self
            .selected
            .and_then(|i| self.rows.get(i))
            .and_then(|r| r.child.as_ref())
        {
            self.expanded = true;
            child.update(cx, |panel, cx| {
                panel.focus.focus(window, cx);
                panel.selected = None;
                panel.step(true, cx);
            });
            cx.notify();
        }
    }

    fn activate(
        &mut self,
        i: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.get(i).filter(|r| r.enabled()) else {
            return;
        };
        self.selected = Some(i);
        if row.child.is_some() {
            self.enter(window, cx);
        } else if let PopupMenuItem::ElementItem {
            handler: Some(run), ..
        } = &row.item
        {
            run(event, window, cx);
        }
    }

    fn render_row(
        &self,
        i: usize,
        row: &Row,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let PopupMenuItem::ElementItem {
            render,
            accessibility_label,
            checked,
            disabled,
            ..
        } = &row.item
        else {
            return div()
                .my_0p5()
                .mx_neg_1()
                .h(px(1.))
                .bg(cx.theme().border)
                .into_any_element();
        };
        // A pinned command or a popup on a smaller second monitor can
        // have less space than when the provider first supplied its title.
        let min_height = match accessibility_label {
            Some(label)
                if width < self.width && self.root.as_ref().is_some_and(|r| i >= r.builtins) =>
            {
                layout::command_height(window, label, width)
            }
            _ => ROW_HEIGHT * zoom(window),
        };
        let active = self.selected == Some(i);
        let layers = crate::theme::StateLayers::new(cx.theme().is_dark());
        let mut body = div()
            .id(i)
            .test_support()
            .relative()
            .flex()
            .items_center()
            .px_2()
            .gap_x_1()
            .text_sm()
            .min_h(min_height)
            .flex_shrink_0()
            .rounded(cx.theme().radius.min(px(8.)))
            .when_some(accessibility_label.clone(), |el, label| {
                el.role(Role::MenuItem)
                    .aria_label(label)
                    .aria_selected(active)
            })
            .when(*disabled, |el| el.text_color(cx.theme().muted_foreground))
            .when(active, |el| el.bg(layers.hover))
            .on_hover(cx.listener(move |panel, over: &bool, window, cx| {
                if *over {
                    if panel.selected != Some(i) && panel.active_child().is_some() {
                        panel.focus.focus(window, cx);
                    }
                    let Some(row) = panel.rows.get(i) else { return };
                    panel.selected = row.enabled().then_some(i);
                    panel.expanded = row.child.is_some();
                } else if panel.selected == Some(i)
                    && panel.active_child().is_none()
                    && !window.last_input_was_keyboard()
                {
                    panel.selected = None;
                } else {
                    return;
                }
                cx.notify();
            }))
            .when(!disabled, |el| {
                el.active(|el| el.bg(layers.pressed))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |panel, event, window, cx| {
                        cx.stop_propagation();
                        panel.activate(i, event, window, cx);
                    }))
            })
            .child(render(window, cx))
            .when(*checked, |el| {
                el.aria_toggled(accesskit::Toggled::True)
                    .child(Icon::new(IconName::Check).xsmall())
            });
        if row.pin_key.is_some()
            && let Some(root) = &self.root
        {
            let (name, label) = if self.pinned(row) {
                (assets::IconName::PinOff, text::MENU_UNPIN_COMMAND)
            } else {
                (assets::IconName::Pin, text::MENU_PIN_COMMAND)
            };
            let label = root.locale.text(label);
            body = body.group(PIN_ROW).child(
                div()
                    .id(("menu-pin", i))
                    .test_support()
                    .role(Role::Button)
                    .aria_label(label)
                    .cursor(CursorStyle::Arrow)
                    .absolute()
                    .left_1()
                    .size(rems(1.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(scaled(INSET))
                    .invisible()
                    .group_hover(PIN_ROW, |el| el.visible())
                    .text_color(cx.theme().popover_foreground)
                    .hover(|el| el.bg(layers.hover))
                    .active(|el| el.bg(layers.pressed))
                    .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                    .child(Icon::new(name).size(rems(1.)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |panel, _, w, cx| {
                        cx.stop_propagation();
                        panel.toggle_pin(i, w, cx)
                    })),
            );
        }
        if let Some(child) = &row.child {
            body = body.child(
                Icon::new(IconName::ChevronRight)
                    .xsmall()
                    .text_color(cx.theme().muted_foreground),
            );
            if active && self.expanded {
                body = body.child(flyout(child.clone(), self.depth));
            }
        }
        body.a11y_disabled(*disabled).into_any_element()
    }

    fn column(
        &self,
        indices: &[usize],
        right: bool,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let scroll = if right {
            &self.extensions
        } else {
            &self.scroll
        };
        let bounds = self.bounds.clone();
        let other = self.right.clone();
        let panel = cx.weak_entity();
        let room = self.root.as_ref().map(|root| root.room);
        let (width, height) = if let Some(root) = &self.root {
            let max = if right {
                root.right_limit().unwrap_or(root.width)
            } else {
                root.room.width
            };
            (width.min(max), root.room.height)
        } else {
            (width, self.height)
        };
        let group_margin = scaled(MENU_GROUP_GAP - MENU_ROW_GAP);
        let mut rows = Vec::with_capacity(indices.len());
        let mut was_pinned = false;
        for &i in indices {
            let row = &self.rows[i];
            // Pinned commands form one group regardless of their original separators.
            let pinned = self.pinned(row);
            let spaced = !rows.is_empty() && (pinned != was_pinned || (!pinned && row.gap));
            was_pinned = pinned;
            let body = self.render_row(i, row, width, window, cx);
            if spaced {
                rows.push(
                    div()
                        .flex_shrink_0()
                        .mt(group_margin)
                        .child(body)
                        .into_any_element(),
                );
            } else {
                rows.push(body);
            }
        }
        div()
            .id(if right {
                "menu-extensions"
            } else {
                "menu-primary"
            })
            .test_support()
            .occlude()
            .flex_shrink_0()
            .when(!right, |el| el.track_focus(&self.focus))
            .when(!right && self.parent.is_none(), |el| {
                el.on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    if !this.contains(e.position, cx) {
                        cx.emit(DismissEvent);
                    }
                }))
            })
            .child(
                div()
                    .id("items")
                    .flex()
                    .flex_col()
                    .p(scaled(if self.root.is_some() {
                        MENU_INSET
                    } else {
                        INSET
                    }))
                    .gap_y(scaled(MENU_ROW_GAP))
                    .w(width)
                    .max_h(height)
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .children(rows),
            )
            .on_prepaint(move |rect, window, cx| {
                if right {
                    other.set(Some(rect));
                } else {
                    bounds.set(rect);
                }
                // GPUI resolves the monitor under the pointer at prepaint,
                // which can differ from the display hosting the main window.
                if !right
                    && let Some(room) = room
                    && let Some(area) = window.beyond_window_area()
                {
                    // Don't let a late shell response shift a button out from
                    // under the pointer. Stack or scroll inside the remaining space.
                    let margin = crate::theme::tokens::GROUP_GAP;
                    let mut actual = layout::room(window, cx);
                    actual.width = actual
                        .width
                        .min((area.right() - rect.left() - margin).max(px(1.)));
                    actual.height = actual
                        .height
                        .min((area.bottom() - rect.top() - margin).max(px(1.)));
                    if actual != room {
                        window.defer(cx, move |_, cx| {
                            let _ = panel.update(cx, |panel, cx| {
                                if let Some(root) = &mut panel.root {
                                    root.room = actual;
                                    cx.notify();
                                }
                            });
                        });
                    }
                }
            })
            .vertical_scrollbar(scroll)
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (left, right) = self.columns();
        let width = match &self.root {
            Some(root) if root.builtins > 0 || left.iter().any(|&i| self.pinned(&self.rows[i])) => {
                root.width
            }
            _ => self.width,
        };
        let split = !right.is_empty();
        if !split {
            self.right.set(None);
        }
        // No hitbox on the enclosing rectangle: only the painted columns
        // belong to the popup, including on native beyond-window surfaces.
        div()
            .id("popup-menu")
            .test_support()
            .role(Role::Menu)
            .key_context("PopupMenu")
            .relative()
            .flex()
            .items_start()
            .when(!split, |el| el.popover_style(cx))
            .when(split, |el| {
                el.child(surface::backdrop(self.bounds.clone(), self.right.clone()))
            })
            .text_color(cx.theme().popover_foreground)
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &SelectRight, w, cx| this.enter(w, cx)))
            .on_action(cx.listener(|this, _: &SelectLeft, w, cx| {
                if let Some(parent) = &this.parent {
                    let _ = parent.update(cx, |panel, cx| {
                        panel.focus.focus(w, cx);
                        panel.expanded = false;
                        cx.notify();
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if let Some(i) = this.selected {
                    this.activate(i, &ClickEvent::default(), window, cx);
                }
            }))
            .when(self.parent.is_none(), |el| {
                el.on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(DismissEvent)))
            })
            .child(self.column(&left, false, width, window, cx))
            .when(split, |el| {
                el.child(self.column(&right, true, self.width, window, cx))
            })
    }
}

// Anchor after layout so scrolling, zoom and a flipped monitor edge keep
// the child attached to the actual trigger, outside the parent's clip.
fn flyout(child: Entity<Panel>, depth: usize) -> impl IntoElement {
    canvas(
        move |rect, window, cx| {
            let padding = window.rem_size() * 0.25;
            let target = rect.extend(Edges {
                top: padding,
                bottom: padding,
                left: padding * 2.,
                right: padding * 2.,
            });
            let mut view = deferred(
                anchored()
                    .attach(target, Anchor::TopRight)
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(4.))
                    .child(div().id("submenu").test_support().occlude().child(child)),
            )
            .with_priority(POPUP_PRIORITY + depth + 1)
            .beyond_window()
            .into_any_element();
            view.prepaint_as_root(rect.origin, AvailableSpace::min_size(), window, cx);
            view
        },
        |_, mut view, window, cx| view.paint(window, cx),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
