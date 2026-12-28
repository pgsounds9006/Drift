mod add_menu;
mod analysis;
mod capacity;
mod caption;
pub(crate) mod columns;
mod details;
mod drag;
mod item_list;
mod keys;
mod pages;
mod panes;
mod search;
mod selection;
mod sidebar;
mod tabs;
mod toolbar;
mod transfer;
mod type_ahead;

use crate::settings::design;
pub(crate) use add_menu::AddMenu;
pub(crate) use caption::Caption;
pub(crate) use drag::DragSession;
use drift_core::v1::preferences::TabBackdrop;
pub(crate) use pages::category_index;
use panes::Divider;
pub(crate) use panes::PaneWidths;
pub(crate) use selection::RowGesture;
pub(crate) use tabs::TabButtons;
use transfer::DropSite;
pub(crate) use type_ahead::TypeAhead;

use std::{path::Path, time::Duration};

use drift_core::InternalPage;
use drift_core::v1::{
    ControlBinding, DirectoryError, Empty, Location, Shortcut, ShortcutEdit,
    control_binding::Command as Control, event::Action as Intent, navigation_session::Load,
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

use crate::listing::details::Field;
use crate::{
    explorer::{Explorer, control_name},
    feedback::Notice,
    filesystem::{location, path},
    icons::{Availability, Probe, Scan},
    listing::{Column, Row},
    localization::{Locale, Message, text},
    menu::Target,
    theme::{StateLayers, tokens::*},
};
use columns::ColumnLayout;

#[derive(Clone, Copy)]
struct Palette {
    design: design::Resolved,
    name_end: bool,
    scale: f32,
    zoom: f32,
    paper: Hsla,
    shell: Hsla,
    tabs: Hsla,
    tab_border: Hsla,
    ink: Hsla,
    dim: Hsla,
    line: Hsla,
    states: StateLayers,
    accent: Hsla,
    selected: Hsla,
    error: Hsla,
}

impl Palette {
    fn title_inset(self) -> Pixels {
        self.design.title_inset * self.zoom
    }

    fn title_height(self) -> Pixels {
        (self.design.input_height + self.design.title_margin * 2.) * self.zoom
    }

    fn new(scale: f32, settings: &crate::settings::Settings, cx: &App) -> Self {
        let theme = cx.theme();
        let design = settings.resolved_design();
        let system = crate::theme::SystemAppearance::current(cx);
        let tint = settings
            .accent(system)
            .map_or_else(transparent_black, |accent| accent.opacity(design.tab_tint));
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
            name_end: settings.values.name_ellipsis_at_end,
            paper: theme.background,
            shell: theme.muted,
            tabs,
            tab_border: theme.foreground.opacity(design.tab_border),
            ink: theme.foreground,
            dim: theme.muted_foreground,
            line: theme.border,
            states: StateLayers::new(theme.is_dark()),
            accent: theme.caret,
            selected: theme.selection,
            error: theme.danger,
        }
    }
}

fn name_label(at_end: bool) -> Div {
    div()
        .min_w_0()
        .truncate()
        .when(!at_end, |el| el.text_ellipsis_middle())
}

fn horizontal() -> Div {
    div().flex().flex_row().items_center().min_w_0()
}

const TREE_ROW: &str = "tree-row";

fn update_button(id: &'static str, label: &'static str, p: Palette, cx: &App) -> Button {
    use gpui_kit::component::button::ButtonCustomVariant;
    Button::new(id)
        .small()
        .custom(
            ButtonCustomVariant::new(cx)
                .color(p.accent)
                .foreground(p.ink)
                .hover(p.accent.opacity(0.30))
                .active(p.accent.opacity(0.42)),
        )
        .label(label)
        .accessibility_label(label)
}

// Inset only the paint. The entire row remains a hit target, including its last pixel.
fn row_background(p: Palette) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom(p.design.row_gap)
}

fn list_surface(p: Palette) -> Div {
    row_background(p).rounded(p.design.row_radius)
}

// The row and the revealed name have the same surface, even when the
// onboarding pointer reaches a selected file.
#[derive(Clone, Copy)]
enum RowFill {
    Plain,
    Highlighted,
    Selected,
}

impl RowFill {
    fn resolve(selected: bool, highlighted: bool) -> Self {
        if selected {
            Self::Selected
        } else if highlighted {
            Self::Highlighted
        } else {
            Self::Plain
        }
    }

    fn layer(self, p: Palette) -> Option<Hsla> {
        match self {
            Self::Plain => None,
            Self::Highlighted => Some(p.states.hover),
            Self::Selected => Some(p.selected),
        }
    }

    fn row(self, p: Palette) -> Div {
        horizontal()
            .relative()
            .w_full()
            .when_some(self.layer(p), |row, layer| {
                row.child(list_surface(p).bg(layer))
            })
    }

    fn background(self, p: Palette) -> Hsla {
        match self.layer(p) {
            None => p.paper,
            Some(layer) if layer.a == 1.0 => layer,
            Some(layer) => p.paper.blend(layer),
        }
    }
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

fn folder_error(error: DirectoryError) -> Message {
    match error {
        DirectoryError::UnsupportedLocation => text::FOLDER_UNSUPPORTED,
        DirectoryError::AccessDenied => text::FOLDER_ACCESS_DENIED,
        DirectoryError::NotFound => text::FOLDER_NOT_FOUND,
        DirectoryError::TimedOut => text::FOLDER_TIMEOUT,
        DirectoryError::Disconnected => text::FOLDER_NETWORK_UNAVAILABLE,
        _ => text::FOLDER_READ_ERROR,
    }
}

fn proportion_bar(fraction: f64, p: Palette) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let radius = bounds.size.height * 0.5;
            window.paint_quad(fill(bounds, p.states.hover).corner_radii(radius));
            if fraction > 0. {
                let mut bar = bounds;
                bar.size.width *= fraction.min(1.) as f32;
                window.paint_quad(
                    fill(bar, p.dim.opacity(0.75)).corner_radii(radius.min(bar.size.width * 0.5)),
                );
            }
        },
    )
    .h(px(6.) * p.zoom)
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
    let height = p.design.input_height * p.zoom;
    horizontal()
        .id(id)
        .h(height)
        .px(p.design.input_padding)
        .rounded(height * 0.5 * p.design.input_rounding)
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

fn label_width(window: &Window, caption: SharedString, size: Pixels) -> Pixels {
    let mut style = window.text_style();
    style.font_family = FONT_FAMILY.into();
    let run = style.to_run(caption.len());
    window
        .text_system()
        .shape_line(caption, size * zoom(window), &[run], None)
        .width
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

#[derive(Clone)]
enum DragSource {
    Tab(u64),
    Shortcut,
    Entries(transfer::Pickup),
}

enum PreviewItem {
    Virtual(gpui_kit::assets::IconName),
    Group,
    Folder {
        moving: bool,
        image: Option<std::sync::Arc<RenderImage>>,
    },
}

pub(crate) struct DragPreview {
    name_end: bool,
    pub name: String,
    locale: Locale,
    item: PreviewItem,
    offset: Point<Pixels>,
    tab_strip: Option<UniformListScrollHandle>,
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

    fn item_icon(
        &self,
        path: &Path,
        directory: bool,
        hidden: Option<bool>,
        probe: Probe,
        p: Palette,
    ) -> (Div, Option<Availability>) {
        let probe = if directory && !matches!(probe, Probe::Recycled(_) | Probe::Kind { .. }) {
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

    fn status_space(&self, cx: &Context<Self>) -> Stateful<Div> {
        let space = div().id("status-blank").flex_1().h_full();
        if self.page.is_some() || self.active().is_query_tab() {
            return space;
        }
        let Some(folder) = self.current_path() else {
            return space;
        };
        space
            .on_mouse_down(
                MouseButton::Right,
                self.menu_for(folder, Target::Background, cx),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if !event.modifiers.control && !event.modifiers.shift {
                        this.tabs.active_mut().clear_selection();
                    }
                    this.focus.focus(window, cx);
                    cx.notify();
                }),
            )
    }

    fn status(&self, retry_pages: bool) -> String {
        if self.page.is_some() {
            return self.locale.text(text::TABS_BACK_STATUS).into();
        }
        let view = self.active();
        let tab = self.tabs.active_tab().unwrap();
        if let Some(a) = view.analysis() {
            return a.status(self.locale);
        }
        if self.is_recent() && self.recent.failed() {
            return self.locale.text(text::HISTORY_ERROR).into();
        }
        let mut status = if view.is_history() {
            text::history_count(self.locale, view.rows.len())
        } else if let Some(search) = view.search() {
            search.total.map_or_else(
                || self.locale.text(text::SEARCH_GLOBAL).into(),
                |total| text::search_result_count(self.locale, total),
            )
        } else if view.filter().is_some() {
            text::filtered_count(self.locale, view.rows.len(), view.unfiltered_rows().len())
        } else {
            text::item_count(self.locale, view.rows.len())
        };
        let count = self.indicated_selection().ordinals.len();
        if count > 0 {
            status.push_str("   ·   ");
            status.push_str(&text::selected_count(self.locale, count));
        }
        if view.is_query_tab() && count == 1 && self.feedback.notice().is_none() && !retry_pages {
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
        if matches!(tab.directory_load(), Some(Load::Pending(_)))
            || view.search().is_some_and(|s| s.pending())
        {
            status.push_str("   ·   ");
            status.push_str(self.locale.text(if view.waiting_for_folder {
                text::FOLDER_WAITING
            } else {
                text::STATUS_READING
            }));
        }
        if matches!(tab.directory_load(), Some(Load::Failed(_)))
            || tab.search().is_some_and(|s| s.error().is_some())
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
        if self.tree.number_parent != 0 {
            self.tree.number_parent = 0;
            cx.notify();
        }
        if event.button == MouseButton::Left
            && !event.modifiers.control
            && !event.modifiers.shift
            && self.tree.clear_marks()
        {
            cx.notify();
        }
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
        if self.active().analysis().is_some() && direction == NavigationDirection::Back {
            self.analysis_up(cx);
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

    fn rename_field(&self, input: &Entity<InputState>) -> Div {
        self.name_field(input, "rename-input", text::RENAME_INPUT)
    }

    fn name_field(&self, input: &Entity<InputState>, id: &'static str, label: Message) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .pr(INSET)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                Input::new(input)
                    .id(id)
                    .aria_label(self.locale.text(label))
                    .small(),
            )
    }

    fn contents(
        &self,
        p: Palette,
        width: Pixels,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let tab = self.tabs.active_tab().unwrap();
        let listing = self.active();
        // A navigation replaces the folder surface. Query tabs have no scan
        // and keep the same input surface while individual queries change.
        let surface = match listing.scan_id {
            Some(scan) => ("contents", scan.0),
            None => ("tab-contents", tab.id),
        };
        let body = div()
            .id(surface)
            .flex()
            .flex_col()
            .h_full()
            .min_w_0()
            .flex_1()
            .pl(PANE_INSET)
            .test_support();
        if !listing.is_directory() {
            return body.child(self.detail_contents(
                width - PANE_INSET - SCROLLBAR_GUTTER,
                p,
                window,
                cx,
            ));
        }
        let Some(folder) = self.current_path() else {
            return body;
        };
        let layout = self.column_layout(width - PANE_INSET - SCROLLBAR_GUTTER, window);
        let table = item_list::ItemList::folder(
            folder.clone(),
            layout,
            self.folder_sizes.for_parent(&listing.folder_key),
        );
        let body = body
            .when_some(listing.field.as_ref(), |el, field| {
                el.child(self.query_bar(field, p, window, cx))
            })
            .on_mouse_down(
                MouseButton::Right,
                self.menu_for(folder.clone(), Target::Background, cx),
            )
            .child(self.folder_header(&table, p, cx));
        if listing.rows.is_empty() {
            let message = match tab.directory_load() {
                Some(Load::Failed(code)) => self.locale.text(folder_error(
                    DirectoryError::known(code).unwrap_or(DirectoryError::Io),
                )),
                _ if listing.filtering() => self.locale.text(text::FOLDER_FILTERING),
                Some(Load::Ready(_)) if !listing.unfiltered_rows().is_empty() => {
                    self.locale.text(text::FOLDER_FILTER_EMPTY)
                }
                Some(Load::Ready(_)) => self.locale.text(text::FOLDER_EMPTY),
                Some(Load::Pending(_)) if listing.waiting_for_folder => {
                    self.locale.text(text::FOLDER_WAITING)
                }
                Some(Load::Pending(_)) => self.locale.text(text::FOLDER_READING),
                _ => self.locale.text(text::FOLDER_READ_CANCELLED),
            };
            return body.child(
                div()
                    .mr(PANE_INSET)
                    .when(
                        !matches!(
                            tab.directory_load(),
                            Some(Load::Failed(_) | Load::Cancelled(_))
                        ),
                        |el| Self::drop_target(el, &folder, p, cx),
                    )
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(SECTION_GAP)
                    .items_center()
                    .justify_center()
                    .text_color(p.dim)
                    .when(
                        matches!(tab.directory_load(), Some(Load::Failed(_))),
                        |el| el.child(icon(IconName::TriangleAlert).text_color(p.error)),
                    )
                    .child(
                        div()
                            .id("folder-message")
                            .aria_label(message)
                            .test_support()
                            .child(message),
                    )
                    .when(
                        matches!(tab.directory_load(), Some(Load::Failed(_)))
                            || (matches!(tab.directory_load(), Some(Load::Pending(_)))
                                && listing.waiting_for_folder),
                        |el| {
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
                        },
                    ),
            );
        }
        body.child(table.body(self, p, cx))
    }
}

impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_location_focus(window, cx);
        self.sync_analysis_address(window, cx);
        self.edit_created(window, cx);
        self.sync_area_scroll();
        let p = Palette::new(window.scale_factor(), &self.settings, cx);
        window.set_rem_size(px(16.) * p.zoom);
        self.tree
            .set_metrics(p.zoom, self.settings.values.hide_tree_paths);
        let show_tree = self.tab_has_tree();
        if self.page.is_none() && show_tree {
            self.tree.request_hints(&self.host, cx);
            self.tree.measure(window);
        }
        let pending = self.pending();
        self.feedback.update(pending, window, cx);
        let status_height = px(31.) * p.zoom;

        let viewport = window.viewport_size();
        let analysis_tree = self.analysis_tree_fits(viewport.width, p.zoom);
        let panes = self.panes.scaled(p.zoom).fit(
            viewport.width,
            show_tree || analysis_tree,
            self.min_list_width(p.zoom),
        );
        // Keep the seam on the tab side so the active tab can cover it.
        let tab_edge = window.pixel_snap(panes.tabs) - window.pixel_snap(DIVIDER_WIDTH);
        let file_width = viewport.width - panes.tabs - panes.tree;
        let show_keys = keys::show_hints(window.modifiers());
        let show_alt = keys::show_alt_hints(window.modifiers());
        let tab_height = viewport.height - p.title_height() - tab_footer_height() * p.zoom;
        let retry_pages =
            self.page.is_none() && self.active().search().is_some_and(|s| s.has_failed_pages());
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
                    .rounded_tl(p.design.pane_radius)
                    .border_l(DIVIDER_WIDTH)
                    .border_color(p.tab_border)
                    .bg(p.paper),
            )
            // By default the title-bar rule starts at the workspace edge.
            .child(
                div()
                    .absolute()
                    .left(if p.design.header_rule {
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
                root.on_drag_move(cx.listener(Self::move_pickup))
                    .child(self.area_input(cx))
                    .on_modifiers_changed(cx.listener(
                        move |this, change: &ModifiersChangedEvent, _, cx| {
                            // A complete Alt+number chord can arrive between
                            // frames, leaving the rendered hint flags unchanged.
                            if this.tree.number_parent != 0
                                || this.tree.hide_location_hints
                                || keys::show_hints(change.modifiers) != show_keys
                                || keys::show_alt_hints(change.modifiers) != show_alt
                            {
                                this.tree.number_parent = 0;
                                this.tree.hide_location_hints = false;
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
            .child(self.vertical_tabs(p, panes.tabs, tab_height, window, cx));
        let workspace = horizontal()
            .relative()
            .flex_1()
            .mb(status_height)
            .overflow_hidden();
        let workspace = if let Some(page) = self.page {
            workspace.child(self.page_view(page, p, window, cx))
        } else if let Some(analysis) = self.active().analysis() {
            workspace
                .child(self.analysis_view(analysis, p, panes.tree, file_width, cx))
                .when(analysis_tree, |area| {
                    area.child(self.divider(Divider::Tree, panes.tree, p.design, cx))
                })
        } else {
            workspace
                .when(show_tree, |area| {
                    area.child(self.sidebar(p, panes.tree, cx))
                })
                .child(self.contents(p, file_width, window, cx))
                .when(show_tree, |area| {
                    area.child(self.divider(Divider::Tree, panes.tree, p.design, cx))
                })
        };
        let analysis = self.active().analysis().filter(|_| self.page.is_none());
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
                    .rounded_bl(p.design.pane_radius)
                    .border_l(DIVIDER_WIDTH)
                    .overflow_hidden()
                    .px(PANE_INSET)
                    .gap(SECTION_GAP)
                    .bg(p.shell)
                    .border_t_1()
                    .border_color(p.tab_border)
                    .secondary_text()
                    .text_color(p.dim)
                    .when_some(analysis, |bar, a| bar.children(self.analysis_total(a, p)))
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
                                        .tabs
                                        .listing_mut(this.tabs.active_id())
                                        .and_then(|listing| listing.source.search_mut())
                                    {
                                        search.retry_pages();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(self.transferring(), |bar| {
                        bar.child(self.transfer_status(p))
                    })
                    .when_some(self.feedback.notice(), |el, notice| match notice {
                        Notice::SearchHint => el,
                        Notice::Message(message) => {
                            el.child(status_text("notice-text", self.locale.text(message)))
                        }
                        Notice::Copied => el.child(status_text(
                            "notice-text",
                            if self.internal_address().is_some() {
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
                    .child(self.status_space(cx).test_support())
                    .when_some(analysis, |bar, a| bar.children(self.analysis_time(a)))
                    .when(
                        self.page.is_none() && self.active().trash().is_some(),
                        |bar| bar.child(self.trash_controls(cx)),
                    ),
            )
            // Let the resize handle take precedence over title-bar dragging and the status bar.
            .child(self.divider(Divider::Tabs, tab_edge, p.design, cx))
            .when(
                matches!(self.feedback.notice(), Some(Notice::SearchHint)),
                |root| {
                    root.when_some(self.search_tip(), |root, tip| {
                        root.child(deferred(
                            anchored()
                                .position(point(panes.tabs - px(46.), p.title_height() - px(22.)))
                                .snap_to_window_with_margin(INSET)
                                .child(tip().build(window, cx)),
                        ))
                    })
                },
            )
            .when(
                self.add_menu.visible() && self.page.is_none() && self.menu_session.is_none(),
                |root| root.child(self.add_popup(p, cx)),
            )
            .when(self.address.completion().is_some(), |root| {
                root.child(self.completion_popup(p, cx))
            })
            .when_some(self.menu_session.as_ref(), |root, session| {
                root.child(
                    deferred(
                        anchored()
                            .position(session.position)
                            .snap_to_window_with_margin(GROUP_GAP)
                            .child(session.popup(self.locale, cx)),
                    )
                    .with_priority(base::POPUP_PRIORITY)
                    .beyond_window(),
                )
            })
    }
}
