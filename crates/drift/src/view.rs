mod add_menu;
pub(crate) use add_menu::AddMenu;
mod capacity;
mod caption;
pub(crate) mod columns;
mod keys;
mod pages;
mod panes;
mod search;
mod selection;
mod transfer;
pub(crate) use pages::category_index;
mod tabs;
mod type_ahead;

use crate::settings::design;
pub(crate) use caption::Caption;
use drift_core::v1::preferences::{Design, TabBackdrop};
use panes::Divider;
pub(crate) use panes::PaneWidths;
pub(crate) use selection::SelectionArea;
pub(crate) use tabs::TabButtons;
pub(crate) use type_ahead::TypeAhead;

use std::{path::Path, time::Duration};

use drift_core::InternalUri;
use drift_core::v1::{
    ControlBinding, DirectoryError, Empty, Shortcut, ShortcutEdit,
    control_binding::Command as Control, event::Action as Intent, tab::Load,
};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable, TitleBar,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    scroll::ScrollableElement,
    spinner::Spinner,
    tooltip::Tooltip,
};
use gpui_kit::{prelude::*, *};

use crate::{
    explorer::{Explorer, Notice, control_name},
    filesystem::{location, path},
    icons::{Availability, Probe},
    listing::{Column, Row},
    localization::{Locale, Message, text},
    menu::Target,
    theme::tokens::*,
};
use columns::ColumnLayout;

#[derive(Clone, Copy)]
struct Palette {
    design: Design,
    scale: f32,
    zoom: f32,
    paper: Hsla,
    shell: Hsla,
    tabs: Hsla,
    tab_border: Hsla,
    ink: Hsla,
    dim: Hsla,
    line: Hsla,
    hover: Hsla,
    accent: Hsla,
    selected: Hsla,
    error: Hsla,
}

impl Palette {
    fn title_height(self) -> Pixels {
        (design::INPUT_HEIGHT.pixels(&self.design) + design::TITLE_MARGIN.pixels(&self.design) * 2.)
            * self.zoom
    }

    fn new(scale: f32, settings: &crate::settings::Settings, cx: &App) -> Self {
        let theme = cx.theme();
        let design = settings.design();
        let system = crate::theme::SystemAppearance::current(cx);
        let tint = settings
            .accent(system)
            .map_or_else(transparent_black, |accent| {
                accent.opacity(design::TAB_TINT.fraction(&design))
            });
        let solid = theme.tab_bar.blend(tint);
        let tabs = match settings.effective_backdrop(system) {
            TabBackdrop::Solid => solid,
            TabBackdrop::Acrylic => solid.opacity(1. - settings.strength() as f32 / 100.),
            TabBackdrop::Mica | TabBackdrop::MicaAlt => tint,
        };
        Self {
            design,
            scale,
            zoom: settings.scale(),
            paper: theme.background,
            shell: theme.muted,
            tabs,
            tab_border: theme
                .foreground
                .opacity(design::TAB_BORDER.fraction(&design)),
            ink: theme.foreground,
            dim: theme.muted_foreground,
            line: theme.border,
            hover: theme.accent,
            accent: theme.caret,
            selected: theme.selection,
            error: theme.danger,
        }
    }
}

fn horizontal() -> Div {
    div().flex().flex_row().items_center().min_w_0()
}

const TREE_ROW: &str = "tree-row";

// Inset only the paint. The entire row remains a hit target, including its last pixel.
fn row_background(p: Palette) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom(design::ROW_GAP.pixels(&p.design))
}

fn list_row(p: Palette, selected: bool, highlighted: bool) -> Div {
    // Reserve row fills for selection, the current folder and the onboarding pointer.
    horizontal()
        .relative()
        .w_full()
        .when(selected || highlighted, |row| {
            row.child(
                row_background(p)
                    .rounded(design::ROW_RADIUS.pixels(&p.design))
                    .bg(if selected { p.selected } else { p.hover }),
            )
        })
}

struct TreeRowState {
    has_children: bool,
    selected: bool,
    pointed: bool,
    reveal: bool,
}

fn path_tooltip(text: String, window: &mut Window, cx: &mut App) -> AnyView {
    // The tooltip timer fires after the last pointer event. Request a native
    // paint at that point, even if no Explorer entity became dirty.
    crate::platform::redraw_after_delay(window);
    Tooltip::element(move |_, _| {
        div()
            .id("path-tooltip")
            .aria_label(text.clone())
            .child(text.clone())
            .test_support()
    })
    .build(window, cx)
}

fn status_text(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .aria_label(label.clone())
        .tooltip({
            let label = label.clone();
            move |window, cx| Tooltip::new(label.clone()).build(window, cx)
        })
        .child(label)
}

// The address, search and filter inputs share the same neutral frame.
fn input_bar(id: &'static str, editing: bool, p: Palette) -> Stateful<Div> {
    let height = design::INPUT_HEIGHT.pixels(&p.design) * p.zoom;
    horizontal()
        .id(id)
        .h(height)
        .px(design::INPUT_PADDING.pixels(&p.design))
        .rounded(height * 0.5 * design::INPUT_ROUNDING.fraction(&p.design))
        .bg(p.shell)
        .border_1()
        .border_color(if editing { p.accent } else { p.shell })
}

fn bar_input(state: &Entity<InputState>) -> Input {
    // Input::h_full only sizes multiline editors. Size the single-line frame
    // through Styled so the kit's default height cannot overflow the bar.
    Styled::h_full(
        Input::new(state)
            .appearance(false)
            .focus_bordered(false)
            .bordered(false)
            .p_0(),
    )
}

fn label(path: &Path) -> String {
    crate::platform::folder_name(path)
        .to_string_lossy()
        .into_owned()
}

fn folder_icon(path: &Path) -> IconName {
    if path.parent().is_none() {
        IconName::HardDrive
    } else {
        IconName::FolderClosed
    }
}

fn icon(name: impl Into<Icon>) -> Icon {
    Icon::new(name).size(scaled(ICON_SIZE))
}

const AVAILABILITY_ICON_SIZE: Pixels = px(14.);

fn availability_icon(state: Availability, locale: Locale, p: Palette) -> impl IntoElement {
    use gpui_kit::assets::IconName;
    let (symbol, title) = match state {
        Availability::Online => (IconName::Cloud, text::CLOUD_ONLINE),
        Availability::Local => (IconName::CircleCheck, text::CLOUD_LOCAL),
        Availability::Pinned => (IconName::Pin, text::CLOUD_PINNED),
    };
    let title = locale.text(title);
    let color = match (state, p.paper.l < 0.5) {
        (Availability::Online, false) => 0x1769ad,
        (Availability::Online, true) => 0x75bfff,
        (_, false) => 0x187547,
        (_, true) => 0x63d6a1,
    };
    horizontal()
        .id("file-availability")
        .flex_shrink_0()
        .aria_label(title)
        .tooltip(move |w, cx| Tooltip::new(title).build(w, cx))
        .child(
            Icon::new(symbol)
                .size(AVAILABILITY_ICON_SIZE * p.zoom)
                .text_color(rgb(color)),
        )
        .test_support()
}

const COPY_SIZE: Pixels = px(24.);

const TREE_INDENT: f32 = 8.;

#[derive(Clone, Copy)]
enum DragSource {
    Tab(u64),
    Shortcut,
}

enum PreviewItem {
    Virtual(gpui_kit::assets::IconName),
    Folder {
        moving: bool,
        image: Option<std::sync::Arc<RenderImage>>,
    },
}

pub(crate) struct DragPreview {
    pub name: String,
    locale: Locale,
    item: PreviewItem,
    offset: Point<Pixels>,
    tab_strip: Option<UniformListScrollHandle>,
}

impl Render for DragPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let over_tabs = self.tab_strip.as_ref().is_some_and(|strip| {
            strip
                .0
                .borrow()
                .base_handle
                .bounds()
                .contains(&window.mouse_position())
        });
        self.draw(over_tabs, cx)
            .relative()
            .left(self.offset.x + px(15.))
            .top(self.offset.y + px(12.))
    }
}

impl DragPreview {
    pub fn new(view: &Explorer, path: &Path, offset: Point<Pixels>, scale: f32) -> Self {
        let probe = view.host.places.folder_probe(path, Probe::Folder);
        Self {
            name: label(path),
            locale: view.locale,
            item: PreviewItem::Folder {
                moving: view.tree.pinned(path),
                image: view
                    .host
                    .icons
                    .as_ref()
                    .and_then(|icons| icons.get(path, scale, probe).image),
            },
            offset,
            tab_strip: None,
        }
    }

    pub fn draw(&self, over_tabs: bool, cx: &App) -> Div {
        let theme = cx.theme();
        let action = match &self.item {
            PreviewItem::Virtual(_) => self.locale.text(text::TABS_MOVE),
            PreviewItem::Folder { .. } if over_tabs => self.locale.text(text::TABS_MOVE),
            PreviewItem::Folder { moving: true, .. } => self.locale.text(text::SHORTCUT_REORDER),
            PreviewItem::Folder { .. } => self.locale.text(text::SHORTCUT_DROP),
        };
        horizontal()
            .px(GROUP_GAP)
            .h(px(32.))
            .gap(ICON_GAP)
            .rounded(ROW_RADIUS)
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .body_text()
            .text_color(theme.foreground)
            .child(match &self.item {
                PreviewItem::Virtual(symbol) => icon(*symbol).into_any_element(),
                PreviewItem::Folder {
                    image: Some(image), ..
                } => img(image.clone()).size(ICON_SIZE).into_any_element(),
                PreviewItem::Folder { .. } => icon(IconName::FolderClosed).into_any_element(),
            })
            .child(div().max_w(px(165.)).truncate().child(self.name.clone()))
            .child(
                div()
                    .secondary_text()
                    .text_color(theme.muted_foreground)
                    .child(action),
            )
    }
}

fn insertion_slot(mark: crate::tree::Insertion, color: Hsla) -> impl IntoElement {
    div()
        .id("shortcut-slot")
        .absolute()
        .left(PANE_INSET)
        .right(PANE_INSET)
        .top(PANE_INSET + mark.top)
        .h(mark.height)
        .rounded(ROW_RADIUS)
        .bg(color.opacity(0.12))
        .child(
            div()
                .id("shortcut-gap")
                .absolute()
                .left_0()
                .right_0()
                .top((mark.height - px(2.)) * 0.5)
                .h(px(2.))
                .rounded(px(1.))
                .bg(color)
                .test_support(),
        )
        .test_support()
}

impl Explorer {
    fn pointed(&self, rows: &UniformListScrollHandle, index: usize) -> bool {
        let Some(at) = self.pointer else { return false };
        let handle = rows.0.borrow();
        let scroll = &handle.base_handle;
        scroll.bounds().contains(&at)
            && scroll
                .bounds_for_item(index)
                .is_some_and(|bounds| bounds.contains(&(at - scroll.offset())))
    }

    pub fn begin_shortcut(&mut self, source: Shortcut, cx: &mut Context<Self>) {
        self.clear_drag();
        self.shortcut_drag = self.tree.pick(source);
        cx.notify();
    }

    pub fn clear_drag(&mut self) {
        self.shortcut_drag = None;
        self.tab_drop = None;
        self.insertion = None;
        self.pressed = None;
        self.edge_scroll = None;
    }

    pub fn aim_shortcut(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let mark = if self.tab_has_tree() {
            self.shortcut_drag
                .as_mut()
                .and_then(|drag| self.tree.aim(drag, at))
        } else {
            None
        };
        if self.insertion != mark {
            self.insertion = mark;
            cx.notify();
        }
    }

    pub fn release_shortcut(
        &mut self,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<ShortcutEdit> {
        let mut drag = self.shortcut_drag.take()?;
        self.insertion = None;
        self.edge_scroll = None;
        self.pressed = None;
        self.tree.aim(&mut drag, at);
        cx.notify();
        drag.release()
    }

    fn shortcut_source(
        &self,
        element: Stateful<Div>,
        path: &Path,
        press: Option<drift_core::v1::EntryPress>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        if !self.tree.can_pin(path) {
            return element;
        }
        let view = cx.entity();
        let path = path.to_owned();
        element
            .on_drag(DragSource::Shortcut, move |_, offset, window, cx| {
                let preview = view.update(cx, |view, cx| {
                    // A list row may have been recycled since the press.
                    let valid = press.is_none_or(|press| {
                        view.pick_entries(press)
                            .is_some_and(|items| items.single() == press.ordinal)
                    });
                    if valid {
                        view.begin_shortcut(crate::tree::shortcut(&path), cx);
                    } else {
                        view.clear_drag();
                    }
                    DragPreview::new(view, &path, offset, window.scale_factor())
                });
                cx.new(|_| preview)
            })
            .map(|el| Self::folder_source(el, cx))
    }

    fn preview_drag(
        &mut self,
        source: DragSource,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.aim_shortcut(at, cx);
        let movement = match source {
            DragSource::Tab(id) => self.tab_target(id, at),
            DragSource::Shortcut => None,
        };
        if self.tab_drop != movement {
            self.tab_drop = movement;
            cx.notify();
        }
        let cursor = if movement.is_some() {
            CursorStyle::ClosedHand
        } else if self.insertion.is_some() {
            CursorStyle::DragLink
        } else {
            CursorStyle::OperationNotAllowed
        };
        if cx.active_drag_cursor_style() != Some(cursor) {
            cx.set_active_drag_cursor_style(cursor, window);
        }
    }

    fn drag_move(
        &mut self,
        event: &DragMoveEvent<DragSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = *event.drag(cx);
        self.preview_drag(source, event.event.position, window, cx);
        if self.edge_scroll.is_some() {
            return;
        }
        // Keep scrolling when the pointer is held on an edge. Resolve the gap
        // against the current tree, including children that finished loading.
        self.edge_scroll = Some(cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(35))
                    .await;
                let active = view.update_in(cx, |view, window, cx| {
                    if !cx.has_active_drag() {
                        view.clear_drag();
                        cx.notify();
                        return false;
                    }
                    let at = window.mouse_position();
                    let tabs = view.tab_scroll.0.borrow().base_handle.clone();
                    let scroll = if !view.tab_has_tree()
                        || view.shortcut_drag.is_none()
                        || (matches!(source, DragSource::Tab(_)) && tabs.bounds().contains(&at))
                    {
                        tabs
                    } else {
                        view.tree.layout.scroll.base_handle().clone()
                    };
                    let viewport = scroll.bounds();
                    if viewport.contains(&at) {
                        let step = if at.y < viewport.top() + px(20.) {
                            px(12.)
                        } else if at.y > viewport.bottom() - px(20.) {
                            -px(12.)
                        } else {
                            px(0.)
                        };
                        let old = scroll.offset();
                        let y = (old.y + step).clamp(-scroll.max_offset().y, px(0.));
                        if old.y != y {
                            scroll.set_offset(point(old.x, y));
                            cx.notify();
                        }
                    }
                    view.preview_drag(source, at, window, cx);
                    true
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn drop_shortcut(&mut self, _: &DragSource, window: &mut Window, cx: &mut Context<Self>) {
        let at = window.mouse_position();
        if self.tab_has_tree()
            && let Some(edit) = self.release_shortcut(at, cx)
        {
            self.apply_shortcut(edit, cx);
        }
        self.clear_drag();
        cx.notify();
    }

    fn item_icon(
        &self,
        path: &Path,
        directory: bool,
        hidden: Option<bool>,
        probe: Probe,
        p: Palette,
    ) -> (Div, Option<Availability>) {
        let probe = if directory {
            self.host.places.folder_probe(path, probe)
        } else {
            probe
        };
        let sync_root = matches!(probe, Probe::SyncRoot(_));
        let artwork = self
            .host
            .icons
            .as_ref()
            .map(|icons| icons.get(path, p.scale * p.zoom, probe))
            .unwrap_or_default();
        let slot = horizontal()
            .size(ICON_SIZE * p.zoom)
            .flex_shrink_0()
            .opacity(self.icon_opacity(path, hidden.unwrap_or(artwork.hidden)));
        let image = match artwork.image {
            Some(image) => slot.child(
                div()
                    .id(if sync_root {
                        "sync-root-icon"
                    } else {
                        "shell-icon"
                    })
                    .size_full()
                    .child(img(image).size_full())
                    .test_support(),
            ),
            None if sync_root => slot.child(
                Icon::new(assets::IconName::Cloud)
                    .size(ICON_SIZE * p.zoom)
                    .text_color(p.accent),
            ),
            None => slot.child(
                icon(if directory {
                    folder_icon(path)
                } else {
                    IconName::FileText
                })
                .size(ICON_SIZE * p.zoom)
                .text_color(p.dim),
            ),
        };
        (image, artwork.availability)
    }

    fn control(id: &'static str, title: &'static str, image: IconName) -> Button {
        Button::new(id)
            .ghost()
            .icon(image)
            .small()
            .tooltip(title)
            .accessibility_label(title)
    }

    fn status(&self, retry_pages: bool) -> String {
        if self.page.is_some() {
            return self.locale.text(text::TABS_BACK_STATUS).into();
        }
        let view = self.active();
        let tab = self.session.active_tab().unwrap();
        if self.is_recent() && self.recent.failed {
            return self.locale.text(text::HISTORY_ERROR).into();
        }
        let mut status = if let Some(rows) = view.search.as_ref().and_then(|s| s.recent.as_ref()) {
            text::history_count(self.locale, rows.len())
        } else if let Some(search) = &view.search {
            search.total.map_or_else(
                || self.locale.text(text::SEARCH_GLOBAL).into(),
                |total| text::search_result_count(self.locale, total),
            )
        } else if view.filter.is_some() {
            text::filtered_count(self.locale, view.rows.len(), view.source().len())
        } else {
            text::item_count(self.locale, view.rows.len())
        };
        let count = view.search.as_ref().map_or_else(
            || self.indicated_selection().ordinals.len(),
            |s| s.selected.len(),
        );
        if count > 0 {
            status.push_str("   ·   ");
            status.push_str(&text::selected_count(self.locale, count));
        }
        if view.search.is_some() && count == 1 && self.notice.is_none() && !retry_pages {
            status.push_str("     ");
            let reveal = self.settings.keyboard.chord(Control::RevealResult);
            let hint = if self.is_recent() {
                text::history_keys(
                    self.locale,
                    self.settings.keyboard.chord(Control::Delete),
                    reveal,
                )
            } else {
                text::status_search_keys(self.locale, reveal)
            };
            status.push_str(&hint);
        }
        if matches!(tab.load, Some(Load::Pending(_)))
            || view.search.as_ref().is_some_and(|s| s.pending())
        {
            status.push_str("   ·   ");
            status.push_str(self.locale.text(text::STATUS_READING));
        }
        if matches!(tab.load, Some(Load::Failed(_)))
            || view.search.as_ref().is_some_and(|s| s.error.is_some())
        {
            status = self.locale.text(text::STATUS_READ_FAILED).into();
        }
        status
    }

    fn mouse_history(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.type_ahead = TypeAhead::default();
        let MouseButton::Navigate(direction) = event.button else {
            return;
        };
        if self.page.is_some() {
            if direction == NavigationDirection::Back {
                self.show_page(None, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        let intent = match direction {
            NavigationDirection::Back => Intent::Back(Empty {}),
            NavigationDirection::Forward => Intent::Forward(Empty {}),
        };
        cx.stop_propagation();
        self.dispatch(intent, window, cx);
    }

    fn title_input(&self, p: Palette, window: &Window, cx: &Context<Self>) -> AnyElement {
        let listing = self.active();
        let query = listing
            .field
            .as_ref()
            .filter(|_| self.page.is_none() && listing.search.is_some());
        let input = query.map_or(&self.address, |field| &field.input);
        let editing = input.read(cx).focus_handle(cx).is_focused(window);
        let id = if query.is_some() {
            "query-bar"
        } else {
            "path-bar"
        };
        let bar = input_bar(id, editing, p)
            .occlude()
            .capture_any_mouse_down(cx.listener(Self::mouse_history))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .relative()
            .flex_1()
            // Balance the 1px bottom border that TitleBar reserves during layout.
            .mt(px(1.))
            .mx(design::TITLE_INSET.pixels(&p.design));
        if let Some(field) = query {
            return self.query_bar(bar, field, p, cx).into_any_element();
        }

        let address = div()
            .id("address")
            .h_full()
            .cursor_text()
            .min_w_0()
            .flex_1()
            .relative()
            .overflow_hidden()
            .on_mouse_move(cx.listener(Self::address_move))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over && this.address_hover.take().is_some() {
                    cx.notify();
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                let input = this.address.read(cx);
                this.address_pressed = event.button == MouseButton::Left
                    && !event.modifiers.shift
                    && !input.focus_handle(cx).is_focused(window)
                    && input.selected_range().is_empty();
            }))
            .on_click(cx.listener(Self::address_click))
            .when_some(self.address_hover.clone(), |el, range| {
                let input = self.address.clone();
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, cx| {
                            if let Some(bounds) = input.read(cx).range_to_bounds(&range) {
                                window.paint_quad(
                                    fill(bounds.dilate(px(2.)), p.hover).corner_radii(ROW_RADIUS),
                                );
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .child(
                bar_input(&self.address)
                    .id("path")
                    .aria_label(if self.page.is_some() {
                        self.locale.text(text::ADDRESS_LABEL)
                    } else {
                        self.locale.text(text::PATH_LABEL)
                    }),
            )
            .when_some(
                self.address_hover.clone().filter(|_| !editing),
                |el, range| {
                    let input = self.address.clone();
                    el.child(
                        canvas(
                            move |_, window, cx| {
                                input.read(cx).range_to_bounds(&range).map(|bounds| {
                                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                })
                            },
                            |_, region, window, _| {
                                if let Some(hitbox) = region {
                                    window.set_cursor_style(CursorStyle::PointingHand, &hitbox)
                                }
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                },
            );
        bar.group("path-actions")
            .child(address)
            // Keep the input width and scroll offset stable across hover and edit.
            .child(div().w(COPY_SIZE).flex_shrink_0())
            .when(!editing, |bar| {
                bar.child(self.path_copy(design::INPUT_PADDING.pixels(&p.design), cx))
            })
            .test_support()
            .into_any_element()
    }

    fn toolbar(
        &self,
        p: Palette,
        tab_width: Pixels,
        show_keys: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        // Only the buttons block the native drag region above the tab list.
        let leading = if self.page.is_some() {
            div().child(
                Self::control(
                    "toolbar-back",
                    self.locale.text(text::TABS_BACK_TOOLTIP),
                    IconName::ArrowLeft,
                )
                .on_click(cx.listener(|this, _, w, cx| this.show_page(None, w, cx))),
            )
        } else {
            self.add_trigger(show_keys, p, cx)
        };
        TitleBar::new()
            .bg(transparent_black())
            .border_color(transparent_black())
            .h(p.title_height())
            .pl_0()
            .child(
                horizontal()
                    .id("window-drag")
                    .w(tab_width)
                    .flex_shrink_0()
                    .h_full()
                    .px(design::TITLE_INSET.pixels(&p.design))
                    .justify_between()
                    .child(
                        leading
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    )
                    .when(self.page.is_none(), |bar| {
                        bar.child(self.search_button(show_keys, p, cx))
                    })
                    .test_support(),
            )
            .child(self.title_input(p, window, cx))
    }

    fn path_copy(&self, padding: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
        let input = self.address.clone();
        let copied = matches!(self.notice, Some(Notice::Copied));
        let button = Self::control(
            "copy",
            if self.page.is_some() {
                if copied {
                    self.locale.text(text::ADDRESS_COPY_DONE)
                } else {
                    self.locale.text(text::ADDRESS_COPY)
                }
            } else if copied {
                self.locale.text(text::PATH_COPY_DONE)
            } else {
                self.locale.text(text::PATH_COPY_FULL)
            },
            if copied {
                IconName::Check
            } else {
                IconName::Copy
            },
        )
        .on_click(cx.listener(|this, _, window, cx| {
            if let Some(page) = this.page {
                this.copy_text(crate::filesystem::ClipboardText::Text(page.as_str()), cx);
            } else {
                this.dispatch(Intent::CopyPath(Empty {}), window, cx);
            }
        }));
        // Lay out after the input so a location change or resize uses the
        // current frame's glyph positions, including horizontal scrolling.
        canvas(
            move |bounds, window, cx| {
                let state = input.read(cx);
                let end = state.text().len();
                let right = state
                    .range_to_bounds(&(end..end))
                    .map_or(bounds.right(), |b| b.right() + ICON_GAP + COPY_SIZE)
                    .min(bounds.right());
                let mut overlay = horizontal()
                    .w(right - bounds.left())
                    .h(bounds.size.height)
                    .justify_end()
                    .child(
                        div()
                            .size(COPY_SIZE)
                            .when(!copied, |el| {
                                el.invisible()
                                    .group_hover("path-actions", |el| el.visible())
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .id("copy-slot")
                            .cursor_default()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(button),
                    )
                    .into_any_element();
                overlay.layout_as_root(bounds.size.into(), window, cx);
                overlay.prepaint_at(bounds.origin, window, cx);
                overlay
            },
            |_, mut overlay, window, cx| overlay.paint(window, cx),
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left(padding)
        .right(padding)
    }

    fn toggle_selected(&mut self, expand: Option<bool>, cx: &mut Context<Self>) {
        let Some(entry) = self.tree.state.read(cx).selected_entry() else {
            return;
        };
        if expand == Some(entry.is_expanded()) {
            return;
        }
        let id = entry.item().id.clone();
        self.tree.toggle(&id, &self.host, cx);
    }

    fn sidebar(&self, p: Palette, width: Pixels, cx: &Context<Self>) -> impl IntoElement {
        use base::actions::{Confirm, SelectDown, SelectLeft, SelectRight, SelectUp};
        let focus = self.tree.state.read(cx).focus_handle(cx);
        let tree_focus = focus.clone();
        let current = self.path();
        let insertion = self
            .insertion
            .filter(|_| cx.has_active_drag() || self.pointer.is_some());
        // Keep TreeState's visible order and selection. Its built-in renderer
        // assumes every entry has the first row's height.
        let tree = base::v_virtual_list(
            cx.entity(),
            "tree-rows",
            self.tree.layout.sizes.clone(),
            move |this, range, window, cx| {
                let state = this.tree.state.read(cx);
                let focused = tree_focus.is_focused(window);
                range
                    .map(|index| {
                        let entry = state.entry(index).expect("one size per tree entry");
                        let item = entry.item();
                        let id = item.id.clone();
                        let hovered = id.clone();
                        let selected = state.selected_index() == Some(index);
                        let reveal = (selected && focused && window.last_input_was_keyboard())
                            || window.last_input_was_touch();
                        let pointed = this.pointer.is_some_and(|at| {
                            this.tree.layout.scroll.bounds().contains(&at)
                                && this
                                    .tree
                                    .layout
                                    .visible_bounds(index)
                                    .is_some_and(|row| row.contains(&at))
                        });
                        let has_children =
                            entry.is_expanded() || this.tree.has_children(&id) == Some(true);
                        let row_state = TreeRowState {
                            has_children,
                            selected: selected && focused,
                            pointed: pointed && this.shortcut_drag.is_none(),
                            reveal: reveal || pointed,
                        };
                        let row = this
                            .place(entry, row_state, &current, p, width, cx)
                            .h(this.tree.layout.height(index))
                            .when_some(insertion.filter(|mark| index >= mark.row), |row, mark| {
                                row.relative().top(mark.height)
                            });
                        div()
                            .id(id.clone())
                            .w_full()
                            .role(Role::TreeItem)
                            .aria_label(this.tree_label(item))
                            .when_some(this.tree.paths.get(&id), |row, path| {
                                let full = path.to_string_lossy().into_owned();
                                row.tooltip(move |window, cx| {
                                    path_tooltip(full.clone(), window, cx)
                                })
                            })
                            .aria_selected(selected)
                            .when(has_children, |row| row.aria_expanded(entry.is_expanded()))
                            .when(!entry.is_disabled(), |row| {
                                row.on_hover(cx.listener(move |this, over: &bool, _, cx| {
                                    this.hover_folder(&hovered, *over, cx);
                                }))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.tree.toggle(&id, &this.host, cx);
                                    },
                                ))
                            })
                            .child(row)
                            .test_support()
                    })
                    .collect()
            },
        )
        .track_scroll(&self.tree.layout.scroll)
        .size_full();
        div()
            .id("places")
            .role(Role::Tree)
            .track_focus(&focus)
            .key_context(base::tree_key_context())
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.tree.step(false, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.tree.step(true, cx)))
            .on_action(
                cx.listener(|this, _: &SelectLeft, _, cx| this.toggle_selected(Some(false), cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectRight, _, cx| this.toggle_selected(Some(true), cx)),
            )
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.toggle_selected(None, cx)))
            .test_support()
            .relative()
            .on_drop(cx.listener(Self::drop_shortcut))
            .flex_shrink_0()
            .h_full()
            .w(width)
            .bg(p.paper)
            .p(PANE_INSET)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus.focus(window, cx)
            })
            .child(tree)
            .when(insertion.is_none(), |el| {
                el.child(self.sticky_parents(p, width, cx))
            })
            .when_some(insertion, |el, mark| {
                el.child(insertion_slot(mark, p.accent))
            })
            .vertical_scrollbar(&self.tree.layout.scroll)
    }

    fn sticky_parents(
        &self,
        p: Palette,
        width: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let explorer = cx.weak_entity();
        // The virtual list applies wheel, keyboard and scrollbar offsets during
        // layout. Read the result in the same frame, including after a collapse.
        canvas(
            move |bounds, window, cx| {
                let mut overlay = explorer
                    .update(cx, |this, cx| {
                        let parents = this.tree.sticky_rows();
                        if parents.is_empty() {
                            return None;
                        }
                        let state = this.tree.state.read(cx);
                        let current = this.path();
                        let mut stack = div().flex().flex_col().w_full();
                        for index in parents {
                            let entry = state.entry(index)?;
                            let id = entry.item().id.clone();
                            let selected = state.selected_index() == Some(index)
                                && state.focus_handle(cx).is_focused(window);
                            let reveal = (selected && window.last_input_was_keyboard())
                                || window.last_input_was_touch();
                            let row_state = TreeRowState {
                                has_children: true,
                                selected,
                                pointed: false,
                                reveal,
                            };
                            stack = stack.child(
                                div()
                                    .id(SharedString::from(format!("sticky-{id}")))
                                    .when_some(this.tree.paths.get(&id), |row, path| {
                                        let full = path.to_string_lossy().into_owned();
                                        row.tooltip(move |window, cx| {
                                            path_tooltip(full.clone(), window, cx)
                                        })
                                    })
                                    .test_support()
                                    .block_mouse_except_scroll()
                                    .bg(p.paper)
                                    .child(
                                        this.place(entry, row_state, &current, p, width, cx)
                                            .h(this.tree.layout.height(index)),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.tree.toggle(&id, &this.host, cx);
                                    })),
                            );
                        }
                        Some(stack.into_any_element())
                    })
                    .ok()??;
                overlay.layout_as_root(bounds.size.into(), window, cx);
                overlay.prepaint_at(bounds.origin, window, cx);
                Some(overlay)
            },
            |_, overlay, window, cx| {
                if let Some(mut overlay) = overlay {
                    overlay.paint(window, cx);
                }
            },
        )
        .absolute()
        .left(PANE_INSET)
        .right(PANE_INSET)
        .top(PANE_INSET)
        .bottom(PANE_INSET)
    }

    fn tree_label(&self, item: &base::TreeItem) -> SharedString {
        if item.is_disabled()
            && let Some(label) = self.locale.text_id(item.label.as_ref())
        {
            return label.into();
        }
        item.label.clone()
    }

    fn place(
        &self,
        entry: &base::TreeEntry,
        state: TreeRowState,
        current: &Path,
        p: Palette,
        width: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let item = entry.item();
        let slot = ICON_SIZE * p.zoom + ICON_GAP * 2.;
        let max_indent = f32::from(width - PANE_INSET * 2.) - 87.;
        let indent = px((entry.depth() as f32 * TREE_INDENT).min(max_indent));
        let Some(path) = self.tree.paths.get(&item.id) else {
            return horizontal().w_full().pl(indent).child(
                status_text("tree-status-text", self.tree_label(item))
                    .ml(slot)
                    .secondary_text()
                    .text_color(p.dim),
            );
        };
        let row = list_row(p, state.selected, state.pointed || path == current)
            .group(TREE_ROW)
            .pl(indent);
        let target = location(path);
        let middle = target.clone();
        let expanded = entry.is_expanded();
        let arrow = if expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        // Expanded rows keep their collapse arrow even during a drag.
        // Only collapsed branches swap the icon on hover or keyboard focus.
        let expandable = entry.is_folder();
        let revealable = state.has_children
            && !expanded
            && !cx.has_active_drag()
            && self.shortcut_drag.is_none();
        let show_arrow = expanded || (revealable && state.reveal);
        let hidden = (!entry.is_root()).then(|| self.tree.hidden.contains(&item.id));
        let probe = if entry.is_root() || self.tree.placeholders.contains(&item.id) {
            Probe::Folder
        } else {
            Probe::Ordinary
        };
        let (artwork, _) = self.item_icon(path, true, hidden, probe, p);
        let artwork = artwork
            .id("place-icon")
            .when(show_arrow, |el| el.invisible())
            .when(revealable, |el| {
                el.group_hover(TREE_ROW, |el| el.invisible())
            })
            .test_support();
        let caret = horizontal()
            .id("place-arrow")
            .absolute()
            .inset_0()
            .justify_center()
            .when(!show_arrow, |el| el.invisible())
            .when(revealable, |el| el.group_hover(TREE_ROW, |el| el.visible()))
            .child(icon(arrow))
            .test_support();
        let leading = horizontal()
            .h_full()
            .w(slot)
            .flex_shrink_0()
            .justify_center()
            .text_color(p.dim)
            .child(
                div()
                    .relative()
                    .size(ICON_SIZE * p.zoom)
                    .child(artwork)
                    .when(expandable, |el| el.child(caret)),
            );
        // A leaf retains the same icon and label bounds, but has no phantom
        // toggle. Clicking its icon activates the folder just like its name.
        let (toggle, plain) = if expandable {
            let toggle = leading
                .id(SharedString::from(format!("toggle-{}", item.id)))
                .role(Role::Button)
                .aria_label(if expanded {
                    text::tree_collapse(self.locale, item.label.as_ref())
                } else {
                    text::tree_expand(self.locale, item.label.as_ref())
                })
                .aria_expanded(expanded)
                .hover(|el| el.text_color(p.ink))
                .test_support();
            (Some(toggle), None)
        } else {
            (None, Some(leading))
        };
        if let Some(editor) = self.rename_field(path, Some(&item.id)) {
            return row.children(toggle).children(plain).child(editor);
        }
        let id = item.id.clone();
        let name = horizontal()
            .id(SharedString::from(format!("place-{}", item.id)))
            .map(|el| self.shortcut_source(el, path, None, cx))
            .flex_1()
            .h_full()
            .pr(PANE_INSET)
            .children(plain)
            .map(|el| {
                if entry.is_root() {
                    let full = path.to_string_lossy().into_owned();
                    el.aria_label(full).child(Caption::TreeRoot.folder(
                        path,
                        item.label.to_string(),
                        self,
                        p,
                    ))
                } else {
                    el.child(div().min_w_0().truncate().child(item.label.clone()))
                }
            })
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                // The first click navigates. The second bubbles to the same
                // tree toggle used by the arrow, in either expansion state.
                if click.click_count() == 2 {
                    return;
                }
                cx.stop_propagation();
                if click.click_count() == 1 {
                    this.dispatch(Intent::Navigate(target.clone()), window, cx);
                    // Navigation normally focuses the contents. A click in the
                    // tree leaves subsequent keyboard input in that same pane.
                    this.tree.state.update(cx, |state, cx| {
                        state.set_selected_index(state.index_of(&id), cx);
                        state.focus(window, cx);
                    });
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.dispatch(Intent::OpenTab(middle.clone()), window, cx);
                }),
            )
            .test_support();
        Self::drop_target(row, path, p.selected, cx)
            .on_mouse_down(
                MouseButton::Right,
                self.menu_for(
                    path.clone(),
                    Target::Place {
                        root: entry.is_root(),
                        id: item.id.clone(),
                    },
                    cx,
                ),
            )
            .children(toggle)
            .child(name)
    }

    fn header(&self, p: Palette, layout: ColumnLayout, cx: &Context<Self>) -> impl IntoElement {
        let sort = self.active().sort;
        let mut bar = horizontal()
            .relative()
            .flex_shrink_0()
            .h(ROW_HEIGHT * p.zoom + INSET * 2.)
            .mr(SCROLLBAR_GUTTER)
            .mb(INSET)
            .secondary_text()
            .text_color(p.dim)
            .border_b_1()
            .border_color(p.line);
        let mut offset = px(0.);
        let mut handles = Vec::new();
        for (column, width) in [
            (Column::Name, Some(layout.name)),
            (Column::Modified, layout.modified),
            (Column::Size, layout.size),
        ] {
            let Some(width) = width else { continue };
            offset += width;
            handles.push(self.column_handle(column, offset, width, layout, p, cx));
            let (id, message) = column.header();
            let name = self.locale.text(message);
            let cell = horizontal()
                .id(id)
                .aria_label(name)
                .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
                .h(ROW_HEIGHT * p.zoom)
                .rounded(ROW_RADIUS)
                .gap(INSET)
                .px(PANE_INSET)
                .hover(|style| style.bg(p.hover))
                .on_click(cx.listener(move |this, _, _, cx| this.sort(column, cx)))
                .child(div().min_w_0().truncate().child(name))
                .when(column == sort.column, |el| {
                    el.child(
                        icon(if sort.descending {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronUp
                        })
                        .size(px(13.) * p.zoom),
                    )
                });
            bar = bar.child(
                cell.w(width)
                    .flex_shrink_0()
                    .when(column == Column::Size, |cell| cell.justify_end())
                    .test_support(),
            );
        }
        self.with_column_menu(bar.children(handles), cx)
    }

    fn rename_field(&self, path: &Path, tree_item: Option<&SharedString>) -> Option<Div> {
        let edit = self.rename.as_ref()?;
        if edit.path != path || edit.tree_item.as_ref() != tree_item {
            return None;
        }
        Some(
            div()
                .flex_1()
                .min_w_0()
                .pr(INSET)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(
                    Input::new(&edit.input)
                        .id("rename-input")
                        .aria_label(self.locale.text(text::RENAME_INPUT))
                        .small(),
                ),
        )
    }

    fn row(
        &self,
        parent: &Path,
        (index, row): (usize, &std::sync::Arc<Row>),
        layout: ColumnLayout,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = self.active();
        let key = drift_core::v1::EntryPress {
            request_id: view.displayed_request,
            ordinal: Some(row.ordinal),
        };
        let ordinal = row.ordinal;
        let selected = self.indicated_selection().contains(ordinal);
        let target = parent.join(&row.name);
        let directory = row.directory;
        let folder = directory.then(|| location(&target));
        let menu = self.menu_for(target.clone(), Target::Entry(row.clone()), cx);
        let (full_date, size) = row.display(self.locale, layout.modified.is_some());
        let date = if layout.short_date {
            row.short_date(self.locale)
        } else {
            full_date.clone()
        };
        let pointed = self.pointed(&view.scroll, index);
        let probe = if row.may_be_placeholder {
            Probe::Directory(view.displayed_request)
        } else {
            Probe::Ordinary
        };
        let (image, availability) = self.item_icon(&target, directory, Some(row.hidden), probe, p);
        if let Some(editor) = self.rename_field(&target, None) {
            return horizontal()
                .id(("entry", ordinal))
                .w_full()
                .h(ROW_HEIGHT * p.zoom)
                .pl(PANE_INSET)
                .gap(ICON_GAP)
                .child(image)
                .child(editor)
                .test_support();
        }
        let mut name_width = layout.name - (PANE_INSET * 2. + ICON_SIZE * p.zoom + ICON_GAP);
        if availability.is_some() {
            name_width -= AVAILABILITY_ICON_SIZE * p.zoom + ICON_GAP;
        }
        let name = columns::FileName::new(row.label.clone(), ordinal, name_width, window);
        let background = if selected {
            p.selected
        } else if pointed {
            p.hover
        } else {
            p.paper
        };
        // Drop-target styling can override the row fill while the pointer is dragging.
        let fade_background = (!cx.has_active_drag()).then_some(background);
        // Include the gutters around visible content in the pickup target.
        // Leave the remaining whitespace available for a selection rectangle.
        let content = |id: &'static str| {
            self.entry_source(
                horizontal().id((id, ordinal)).h_full(),
                &target,
                key,
                directory,
                cx,
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| {
                    this.pressed = Some(key);
                }),
            )
        };
        list_row(p, selected, pointed)
            .id(("entry", row.ordinal))
            .when(directory, |el| {
                Self::drop_target(el, &target, p.selected, cx)
            })
            .aria_selected(selected)
            .h(ROW_HEIGHT * p.zoom)
            .child(
                horizontal()
                    .id(("file-name-cell", ordinal))
                    .h_full()
                    .w(layout.name)
                    .flex_shrink_0()
                    .when(name.is_truncated(), |cell| {
                        cell.on_hover(|_, window, _| window.refresh())
                    })
                    .child(
                        content("entry-name")
                            .max_w_full()
                            .min_w(px(96.) * p.zoom)
                            .px(PANE_INSET)
                            .gap(ICON_GAP)
                            .child(image)
                            .child(name.label(p.ink, fade_background, window))
                            .when_some(availability, |el, state| {
                                el.child(availability_icon(state, self.locale, p))
                            })
                            .test_support(),
                    )
                    .test_support(),
            )
            .when_some(layout.modified, |el, width| {
                el.child(
                    horizontal()
                        .id(("modified", row.ordinal))
                        .h_full()
                        .w(width)
                        .flex_shrink_0()
                        .secondary_text()
                        .text_color(p.dim)
                        .when(!date.is_empty(), |cell| {
                            cell.child(
                                content("entry-date")
                                    .px(PANE_INSET)
                                    .max_w_full()
                                    .tooltip({
                                        let date = full_date;
                                        move |w, cx| Tooltip::new(date.clone()).build(w, cx)
                                    })
                                    .child(div().min_w_0().truncate().child(date))
                                    .test_support(),
                            )
                        })
                        .test_support(),
                )
            })
            .when_some(layout.size, |row_view, width| {
                row_view.child(
                    horizontal()
                        .id(("size", row.ordinal))
                        .h_full()
                        .justify_end()
                        .w(width)
                        .flex_shrink_0()
                        .text_right()
                        .secondary_text()
                        .text_color(p.dim)
                        .when(!size.is_empty(), |cell| {
                            cell.child(
                                content("entry-size")
                                    .px(PANE_INSET)
                                    .max_w_full()
                                    .child(div().min_w_0().truncate().child(size))
                                    .test_support(),
                            )
                        })
                        .test_support(),
                )
            })
            .child(name.expanded(layout.name, background, p.ink))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, w, cx| {
                    if this.pressed.is_none() {
                        this.press_background(event, w, cx);
                    }
                    this.pressed = Some(key);
                    this.focus.focus(w, cx);
                }),
            )
            .on_click(cx.listener(move |this, click: &ClickEvent, w, cx| {
                if this.pressed.take() != Some(key)
                    || this.active().displayed_request != key.request_id
                {
                    return;
                }
                let listing = this.listings.get_mut(&this.session.active_tab_id).unwrap();
                let modifiers = click.modifiers();
                let open = !modifiers.shift
                    && !modifiers.control
                    && listing.selection.single() == Some(ordinal)
                    && click.click_count() == 2;
                listing.select(ordinal, modifiers.shift, modifiers.control);
                if open {
                    this.open_item(target.clone(), directory, w, cx);
                }
                cx.notify();
            }))
            .when_some(folder, |el, dir| {
                el.on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, w, cx| {
                        this.dispatch(Intent::OpenTab(dir.clone()), w, cx);
                    }),
                )
            })
            .test_support()
            .on_mouse_down(MouseButton::Right, menu)
    }

    fn contents(
        &self,
        p: Palette,
        width: Pixels,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let tab = self.session.active_tab().unwrap();
        let listing = self.active();
        let body = div()
            .id(("contents", listing.request_id))
            .flex()
            .flex_col()
            .h_full()
            .min_w_0()
            .flex_1()
            .pl(PANE_INSET)
            .test_support();
        if let Some(search) = &listing.search {
            return body.child(self.results(search, p, cx));
        }
        let layout = self.column_layout(width - PANE_INSET - SCROLLBAR_GUTTER, window);
        let body = body
            .when_some(listing.field.as_ref(), |el, field| {
                let editing = field.input.read(cx).focus_handle(cx).is_focused(window);
                let bar = input_bar("query-bar", editing, p)
                    .flex_shrink_0()
                    .my(INSET)
                    .mr(PANE_INSET);
                el.child(self.query_bar(bar, field, p, cx))
            })
            .on_mouse_down(
                MouseButton::Right,
                self.menu_for(self.path(), Target::Background, cx),
            )
            .child(self.header(p, layout, cx));
        if listing.rows.is_empty() {
            let message = match tab.load {
                Some(Load::Failed(code)) => match DirectoryError::try_from(code) {
                    Ok(DirectoryError::UnsupportedLocation) => {
                        self.locale.text(text::FOLDER_UNSUPPORTED)
                    }
                    Ok(DirectoryError::AccessDenied) => {
                        self.locale.text(text::FOLDER_ACCESS_DENIED)
                    }
                    Ok(DirectoryError::NotFound) => self.locale.text(text::FOLDER_NOT_FOUND),
                    Ok(DirectoryError::Disconnected | DirectoryError::TimedOut) => {
                        self.locale.text(text::FOLDER_NETWORK_UNAVAILABLE)
                    }
                    _ => self.locale.text(text::FOLDER_READ_ERROR),
                },
                _ if listing.filtering() => self.locale.text(text::FOLDER_FILTERING),
                Some(Load::Ready(_)) if !listing.source().is_empty() => {
                    self.locale.text(text::FOLDER_FILTER_EMPTY)
                }
                Some(Load::Ready(_)) => self.locale.text(text::FOLDER_EMPTY),
                Some(Load::Pending(_)) => self.locale.text(text::FOLDER_READING),
                _ => self.locale.text(text::FOLDER_READ_CANCELLED),
            };
            return body.child(
                div()
                    .mr(PANE_INSET)
                    .when(
                        !matches!(tab.load, Some(Load::Failed(_) | Load::Cancelled(_))),
                        |el| Self::drop_target(el, &self.path(), p.hover.opacity(0.35), cx),
                    )
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(SECTION_GAP)
                    .items_center()
                    .justify_center()
                    .text_color(p.dim)
                    .when(matches!(tab.load, Some(Load::Failed(_))), |el| {
                        el.child(icon(IconName::TriangleAlert).text_color(p.error))
                    })
                    .child(message)
                    .when(matches!(tab.load, Some(Load::Failed(_))), |el| {
                        el.child(
                            Button::new("retry")
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .label(self.locale.text(text::RETRY))
                                .small()
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.dispatch(Intent::Refresh(Empty {}), w, cx)
                                })),
                        )
                    }),
            );
        }
        let rows = listing.rows.clone();
        let parent = self.path();
        let list = uniform_list(
            ("rows", tab.id),
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                range
                    .map(|i| this.row(&parent, (i, &rows[i]), layout, p, window, cx))
                    .collect()
            }),
        )
        .track_scroll(&listing.scroll)
        .size_full();
        body.child(
            div()
                .id("entry-area")
                .pr(SCROLLBAR_GUTTER)
                .map(|el| Self::drop_target(el, &self.path(), p.hover.opacity(0.35), cx))
                .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                    if event.button == MouseButton::Left {
                        this.listings
                            .get_mut(&this.session.active_tab_id)
                            .unwrap()
                            .cancel_restore();
                        this.pressed = None;
                    }
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::press_background))
                .relative()
                .min_h_0()
                .flex_1()
                .child(list)
                .when_some(self.area.as_ref(), |body, area| {
                    body.child(area.draw(p.accent))
                })
                .test_support()
                .vertical_scrollbar(&listing.scroll),
        )
    }
}

impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_area_scroll();
        let p = Palette::new(window.scale_factor(), &self.settings, cx);
        window.set_rem_size(px(16.) * p.zoom);
        self.tree
            .set_metrics(p.zoom, self.settings.values.hide_tree_paths);
        let show_tree = self.tab_has_tree();
        if self.page.is_none() && show_tree {
            self.tree.layout.measure(window);
        }
        let pending = self.pending();
        self.progress.update(pending, window, cx);
        let status_height = px(31.) * p.zoom;

        let viewport = window.viewport_size();
        let panes = self.panes.scaled(p.zoom).fit(viewport.width, show_tree);
        // Keep the seam on the tab side so the active tab can cover it.
        let tab_edge = window.pixel_snap(panes.tabs) - window.pixel_snap(DIVIDER_WIDTH);
        let file_width = viewport.width - panes.tabs - panes.tree;
        let show_keys = keys::show_hints(window.modifiers());
        let tab_height = viewport.height - p.title_height() - tab_footer_height() * p.zoom;
        let retry_pages = self.page.is_none()
            && self
                .active()
                .search
                .as_ref()
                .is_some_and(|s| s.has_failed_pages());
        let root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_color(p.ink)
            .font_family(FONT_FAMILY)
            .body_text()
            .cursor_default()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .capture_any_mouse_down(cx.listener(Self::mouse_history))
            .on_mouse_move(cx.listener(Self::move_column_drag))
            .capture_any_mouse_up(cx.listener(Self::finish_column_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_column_drag))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<Divider>, window, cx| {
                    this.resize_pane(*event.drag(cx), event.event.position.x, window, cx);
                }),
            )
            .child(crate::platform::redraw_on_input())
            // The tab material continues behind the two rounded corners of the workspace.
            .bg(p.tabs)
            .child(
                div()
                    .absolute()
                    .left(tab_edge)
                    .right_0()
                    .top_0()
                    .bottom(status_height)
                    .rounded_tl(design::PANE_RADIUS.pixels(&p.design))
                    .border_l(DIVIDER_WIDTH)
                    .border_color(p.tab_border)
                    .bg(p.paper),
            )
            // By default the title-bar rule starts at the workspace edge.
            .child(
                div()
                    .absolute()
                    .left(if design::HEADER_RULE.enabled(&p.design) {
                        px(0.)
                    } else {
                        panes.tabs
                    })
                    .right_0()
                    .top(p.title_height() - DIVIDER_WIDTH)
                    .h(DIVIDER_WIDTH)
                    .bg(p.line),
            )
            .child(self.toolbar(p, panes.tabs, show_keys, window, cx))
            .when(self.page.is_none(), |root| {
                root.on_drag_move(|_: &DragMoveEvent<transfer::Pickup>, window, cx| {
                    if cx.active_drag_cursor_style() != Some(CursorStyle::OperationNotAllowed) {
                        cx.set_active_drag_cursor_style(CursorStyle::OperationNotAllowed, window);
                    }
                })
                .child(self.area_input(cx))
                .on_modifiers_changed(cx.listener(
                    move |_, change: &ModifiersChangedEvent, _, cx| {
                        if keys::show_hints(change.modifiers) != show_keys {
                            cx.notify();
                        }
                    },
                ))
                .child(self.list_input(cx))
            });

        let body = horizontal()
            .items_stretch()
            .flex_1()
            .min_h_0()
            .when(self.page.is_none(), |body| {
                body.on_drag_move(cx.listener(Self::drag_move))
            })
            .child(self.vertical_tabs(p, panes.tabs, tab_height, show_keys, cx));
        let workspace = horizontal()
            .relative()
            .flex_1()
            .mb(status_height)
            .overflow_hidden();
        let workspace = if let Some(page) = self.page {
            workspace.child(self.page_view(page, p, cx))
        } else {
            workspace
                .when(show_tree, |area| {
                    area.child(self.sidebar(p, panes.tree, cx))
                })
                .child(self.contents(p, file_width, window, cx))
                .when(show_tree, |area| {
                    area.child(self.divider(Divider::Tree, panes.tree, cx))
                })
        };
        root.child(body.child(workspace))
            .child(
                horizontal()
                    .id("status-bar")
                    .test_support()
                    .absolute()
                    .bottom_0()
                    .left(tab_edge)
                    .right_0()
                    .h(status_height)
                    .rounded_bl(design::PANE_RADIUS.pixels(&p.design))
                    .border_l(DIVIDER_WIDTH)
                    .overflow_hidden()
                    .px(PANE_INSET)
                    .gap(SECTION_GAP)
                    .bg(p.shell)
                    .border_t_1()
                    .border_color(p.tab_border)
                    .secondary_text()
                    .text_color(p.dim)
                    .child(status_text("status-text", self.status(retry_pages)).test_support())
                    .when(retry_pages, |bar| {
                        bar.child(
                            Button::new("retry-pages")
                                .ghost()
                                .xsmall()
                                .flex_shrink_0()
                                .icon(IconName::RefreshCw)
                                .label(self.locale.text(text::RETRY_SEARCH_PAGES))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(search) = this
                                        .listings
                                        .get_mut(&this.session.active_tab_id)
                                        .and_then(|listing| listing.search.as_mut())
                                    {
                                        search.retry_pages();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when_some(self.notice.clone(), |el, notice| match notice {
                        Notice::SearchHint => el,
                        Notice::Message(message) => {
                            el.child(status_text("notice-text", self.locale.text(message)))
                        }
                        Notice::Copied => el.child(status_text(
                            "notice-text",
                            if self.page.is_some() {
                                self.locale.text(text::ADDRESS_COPIED)
                            } else {
                                self.locale.text(text::PATH_COPIED)
                            },
                        )),
                        Notice::Error(message) => el.child(
                            horizontal()
                                .gap(INSET)
                                .child(icon(IconName::TriangleAlert).text_color(p.error))
                                .child(status_text("notice-text", self.locale.text(message))),
                        ),
                    })
                    .child(div().flex_1()),
            )
            // Let the resize handle take precedence over title-bar dragging and the status bar.
            .child(self.divider(Divider::Tabs, tab_edge, cx))
            .when(matches!(self.notice, Some(Notice::SearchHint)), |root| {
                root.when_some(self.search_hint(), |root, hint| {
                    root.child(deferred(
                        anchored()
                            .position(point(panes.tabs - px(46.), p.title_height() - px(22.)))
                            .snap_to_window_with_margin(INSET)
                            .child(
                                search::tip(
                                    self.locale,
                                    self.search_availability,
                                    hint,
                                    self.settings.keyboard.chord(Control::Search),
                                )
                                .build(window, cx),
                            ),
                    ))
                })
            })
            .when(
                self.add_menu.visible() && self.page.is_none() && self.menu_session.is_none(),
                |root| root.child(self.add_popup(p, cx)),
            )
            .when_some(self.menu_session.as_ref(), |root, session| {
                root.child(
                    deferred(
                        anchored()
                            .position(session.position)
                            .snap_to_window_with_margin(GROUP_GAP)
                            .child(session.view.clone()),
                    )
                    .with_priority(base::POPUP_PRIORITY)
                    .beyond_window(),
                )
            })
    }
}
