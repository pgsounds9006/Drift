//! A source provides data and sorting. The table owns layout and gestures.
//! The list only requests the visible range. A paged source need not materialize it all.
use super::columns::WidthPolicy;
use super::pickup::VisibleNames;
use super::*;
use crate::{
    explorer::ListInput,
    listing::{Listing, ListingSource},
};
use std::{ops::Range, path::PathBuf, sync::Arc};

// The name is mandatory. Its optional path shares one column and one resize handle.
struct NameColumn {
    width: Pixels,
    path: Option<PathHeading>,
    pickup: Option<VisibleNames>,
}

#[derive(Clone, Copy)]
enum ValueColumn {
    Modified,
    Size,
    Visited,
    Removed,
}

impl ValueColumn {
    fn field(self) -> Field {
        match self {
            Self::Modified => Field::File(Column::Modified),
            Self::Size => Field::File(Column::Size),
            Self::Visited | Self::Removed => Field::Time,
        }
    }

    fn header(self) -> (&'static str, Message) {
        match self {
            Self::Modified => Column::Modified.header(),
            Self::Size => Column::Size.header(),
            Self::Visited => ("sort-time", text::COLUMN_VISITED),
            Self::Removed => ("sort-time", text::COLUMN_REMOVED),
        }
    }

    fn numeric(self) -> bool {
        matches!(self, Self::Size)
    }

    fn cell_ids(self) -> (&'static str, &'static str) {
        match self {
            Self::Modified => ("modified", "entry-date"),
            Self::Size => ("size", "entry-size"),
            Self::Visited | Self::Removed => ("event-time", "entry-time"),
        }
    }
}

/// A second sort key in the name column, with a shared resize handle.
#[derive(Clone, Copy)]
struct PathHeading {
    title: Message,
    width: Pixels,
}

struct Cell {
    label: SharedString,
    hint: Hint,
}

enum Hint {
    Text(SharedString),
    Lazy(Box<dyn Fn() -> SharedString>),
}

impl Hint {
    fn text(&self) -> SharedString {
        match self {
            Self::Text(s) => s.clone(),
            Self::Lazy(build) => build(),
        }
    }
}

impl Cell {
    fn text(label: SharedString, hint: SharedString) -> Self {
        Self {
            label,
            hint: Hint::Text(hint),
        }
    }
}

#[derive(Clone)]
pub(super) struct Item {
    pub row: Arc<Row>,
    pub path: PathBuf,
    pub probe: Probe,
    pub measured: Option<crate::listing::MeasuredSize>,
    pub when: Option<(SharedString, SharedString)>,
}

impl Item {
    fn icon(&self, view: &Explorer, p: Palette) -> (Div, Option<Availability>) {
        view.item_icon(
            &self.path,
            self.row.directory,
            Some(self.row.hidden),
            self.probe.clone(),
            p,
        )
    }

    fn cell(&self, column: ValueColumn, locale: Locale, short_date: bool) -> Cell {
        let value = match column {
            ValueColumn::Modified => {
                let full = self.row.display(locale, true).0;
                if short_date {
                    return Cell::text(self.row.short_date(locale), full);
                }
                full
            }
            ValueColumn::Size => {
                if let Some(value) = self.measured {
                    let label = self.row.measured_label(locale, value);
                    let changed = self.row.modified_since(value.observed_ms);
                    let mut cell = Cell::text(label, SharedString::default());
                    cell.hint = Hint::Lazy(Box::new(move || {
                        let time = crate::platform::region::date_time(value.observed_ms)
                            .unwrap_or_default();
                        let ago =
                            search::visit_time(locale, value.observed_ms.saturating_mul(1_000_000));
                        let mut hint = String::new();
                        if let Some(bytes) = value.amount() {
                            let bytes = crate::platform::region::number(&bytes.to_string(), true);
                            hint.push_str(&text::analysis_bytes(locale, bytes));
                            hint.push('\n');
                        }
                        hint.push_str(&format!("{} · {ago}", text::analysis_at(locale, time)));
                        for reason in value.status.warnings() {
                            hint.push('\n');
                            hint.push_str(locale.text(reason));
                        }
                        if changed {
                            hint.push('\n');
                            hint.push_str(locale.text(text::ANALYSIS_STALE));
                        }
                        hint.into()
                    }));
                    return cell;
                }
                self.row.display(locale, false).1
            }
            ValueColumn::Visited | ValueColumn::Removed => {
                let (label, hint) = self.when.clone().unwrap_or_default();
                return Cell::text(label, hint);
            }
        };
        Cell::text(value.clone(), value)
    }
}

impl NameColumn {
    fn cell(
        &self,
        view: &Explorer,
        item: &Item,
        fill: RowFill,
        p: Palette,
        window: &Window,
        cx: &App,
    ) -> (impl IntoElement + use<>, impl IntoElement + use<>) {
        let ordinal = item.row.ordinal;
        let (image, availability) = item.icon(view, p);
        let start = PANE_INSET + ICON_SIZE * p.zoom + ICON_GAP;
        let mut available = self.width - start - PANE_INSET;
        if availability.is_some() {
            available -= AVAILABILITY_ICON_SIZE * p.zoom + ICON_GAP;
        }
        let name = columns::FileName::new(&item.row, available, fill, p, window);
        let label = caption::file(&name, self.path.map(|_| item.path.as_path()), p, window, cx);
        let cell = horizontal()
            .id(("file-name-cell", ordinal))
            .h_full()
            .w(self.width)
            .flex_shrink_0()
            .child(
                horizontal()
                    .when_some(self.pickup.clone(), |el, names| name.track(el, names))
                    .id(("entry-name", ordinal))
                    .h_full()
                    .max_w_full()
                    .when(self.path.is_some(), |el| el.w_full())
                    .px(PANE_INSET)
                    .gap(ICON_GAP)
                    .child(image)
                    .child(label)
                    .when_some(availability, |el, state| {
                        el.child(availability_icon(state, view.locale, p))
                    })
                    .test_support(),
            )
            .test_support();
        (cell, name.expanded(self.width))
    }
}

pub(super) trait Source: 'static {
    const WIDTHS: WidthPolicy = WidthPolicy::Tab;
    fn current(_: &Listing, _: &Item) -> bool {
        true
    }

    fn prepare(_: &mut Explorer, _: Range<usize>, _: &mut Context<Explorer>) {}
    fn item(&self, view: &Explorer, index: usize) -> Option<Item>;
    fn order(view: &Explorer) -> (Field, bool);
    fn sort(view: &mut Explorer, field: Field, cx: &mut Context<Explorer>);
    fn drop_folder(&self) -> Option<&Path> {
        None
    }
}

struct ListIds {
    row: &'static str,
    area: &'static str,
}

pub(super) struct ItemList<S> {
    source: S,
    ids: ListIds,
    name: NameColumn,
    values: Vec<(ValueColumn, Pixels)>,
    viewport: Pixels,
    short_date: bool,
}

// Detail columns and the row commands both come from the active listing.
pub(super) struct DetailRows;

impl ItemList<DetailRows> {
    pub(super) fn details(
        view: &Explorer,
        width: Pixels,
        p: Palette,
        window: &Window,
    ) -> Option<Self> {
        const RESULTS: ListIds = ListIds {
            row: "result",
            area: "results",
        };
        const TRASH: ListIds = ListIds {
            row: "trash-row",
            area: "trash-list",
        };
        let list = view.active();
        let (ids, location, columns): (_, _, &[ValueColumn]) = match &list.source {
            ListingSource::History => (RESULTS, text::COLUMN_LOCATION, &[ValueColumn::Visited]),
            ListingSource::Trash(_) => (
                TRASH,
                text::COLUMN_ORIGINAL,
                &[
                    ValueColumn::Removed,
                    ValueColumn::Size,
                    ValueColumn::Modified,
                ],
            ),
            ListingSource::Collection { .. } | ListingSource::Search(_) => (
                RESULTS,
                text::COLUMN_LOCATION,
                &[ValueColumn::Modified, ValueColumn::Size],
            ),
            ListingSource::Directory { .. } | ListingSource::Analysis(_) => return None,
        };
        let date = view.column_metrics(window).modified.max(px(118.) * p.zoom);
        let drag = view
            .column_drag
            .filter(|d| d.tab == view.tabs.active_id() && d.next.is_some());
        let heading = |title| {
            label_width(window, view.locale.text(title).into(), SECONDARY_SIZE).ceil()
                + PANE_INSET * 2.
                + ICON_SIZE * p.zoom
                + INSET
        };
        let path = PathHeading {
            title: location,
            width: heading(location),
        };
        let measure = |field: Field, default: Pixels| {
            let (min, max) = field.limits();
            let minimum = if field == Field::File(Column::Name) {
                heading(text::COLUMN_ITEM) + path.width
            } else {
                min * p.zoom
            };
            drag.filter(|d| d.field == field)
                .and_then(|d| d.next)
                .or_else(|| {
                    list.details
                        .widths
                        .iter()
                        .find_map(|(k, n)| (*k == field).then_some(*n))
                })
                .map(|n| px(n as f32) * p.zoom)
                .unwrap_or(default)
                .clamp(minimum, max * p.zoom)
        };
        let name = NameColumn {
            width: measure(Field::File(Column::Name), px(280.) * p.zoom),
            path: Some(path),
            pickup: None,
        };
        let values = columns
            .iter()
            .map(|&column| {
                let default = match column {
                    ValueColumn::Size => px(76.) * p.zoom,
                    ValueColumn::Modified | ValueColumn::Visited | ValueColumn::Removed => date,
                };
                (column, measure(column.field(), default))
            })
            .collect();
        Some(Self {
            source: DetailRows,
            ids,
            name,
            values,
            viewport: width,
            short_date: false,
        })
    }
}

impl<S: Source> ItemList<S> {
    fn width(&self) -> Pixels {
        self.values
            .iter()
            .fold(self.name.width, |sum, (_, width)| sum + *width)
    }

    fn row_height(&self, p: Palette) -> Pixels {
        let height = if self.name.path.is_some() {
            TWO_LINE_HEIGHT
        } else {
            ROW_HEIGHT
        };
        height * p.zoom
    }

    // Preserve a strip of background after the last cell for marquee selection.
    fn extent(&self, p: Palette) -> Pixels {
        self.width() + self.row_height(p)
    }

    pub fn header(&self, view: &Explorer, p: Palette, cx: &Context<Explorer>) -> Div {
        let (by, descending) = S::order(view);
        let sort = |header, width, end, key| {
            view.sort_cell(header, width, end, (by == key).then_some(descending), p)
                .on_click(cx.listener(move |view, _, _, cx| S::sort(view, key, cx)))
                .test_support()
        };
        let mut handles = Vec::with_capacity(self.values.len() + 1);
        let mut offset = px(0.);
        let mut handle = |field, id, width| {
            offset += width;
            handles.push(view.column_handle((field, id), width, offset, S::WIDTHS, p, cx));
        };
        let name = Field::File(Column::Name);
        handle(name, Column::Name.header().0, self.name.width);
        let bar = Explorer::header_bar(p);
        let mut bar = if let Some(path) = self.name.path {
            bar.child(
                horizontal()
                    .id("item-heading")
                    .w(self.name.width)
                    .flex_shrink_0()
                    .child(sort(
                        ("sort-name", text::COLUMN_ITEM),
                        self.name.width - path.width,
                        false,
                        name,
                    ))
                    .child(sort(
                        ("sort-location", path.title),
                        path.width,
                        true,
                        Field::Location,
                    ))
                    .test_support(),
            )
        } else {
            bar.child(sort(Column::Name.header(), self.name.width, false, name))
        };
        for &(column, width) in &self.values {
            let field = column.field();
            handle(field, column.header().0, width);
            bar = bar.child(sort(column.header(), width, column.numeric(), field));
        }
        let list = view.active();
        let scroll = list.scroll.0.borrow().base_handle.clone();
        let extent = self.extent(p);
        let overflow = (extent - self.viewport).max(px(0.));
        let bar = bar.children(handles).w(extent.max(self.viewport));
        let viewport = div()
            .flex_shrink_0()
            .mr(SCROLLBAR_GUTTER)
            .mb(INSET)
            .overflow_hidden();
        if list.row_order().len() == 0 {
            // There are no virtual rows to drive the scrollbar while empty.
            return viewport.child(
                div()
                    .id("empty-columns")
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .child(bar)
                    .when(overflow > px(0.), |el| {
                        el.pb(SCROLLBAR_GUTTER).horizontal_scrollbar(&scroll)
                    }),
            );
        }
        let x = scroll.offset().x.clamp(-overflow, px(0.));
        viewport.child(bar.left(x))
    }

    pub fn body(mut self, view: &Explorer, p: Palette, cx: &Context<Explorer>) -> AnyElement {
        let origin = view.tabs.origin();
        let list = view.active();
        let surface = div()
            .id(self.ids.area)
            .when_some(self.source.drop_folder(), |el, folder| {
                Explorer::drop_target(el, folder, p, cx)
            });
        let width = self.width();
        let height = self.row_height(p);
        let overflow = self.extent(p) > self.viewport;
        let files = matches!(
            list.source,
            ListingSource::Directory { .. } | ListingSource::Search(_)
        );
        let radius = view
            .settings
            .values
            .drag_extra_width
            .map(|r| px(r as f32) * p.zoom);
        let names = (files && radius.is_some()).then(VisibleNames::default);
        self.name.pickup = names.clone();
        let rows = uniform_list(
            ("rows", origin.tab()),
            list.row_order().len(),
            cx.processor(move |v, range: Range<usize>, window, cx| {
                if v.tabs.origin() != origin {
                    return Vec::new();
                }
                S::prepare(v, range.clone(), cx);
                range
                    .map(|index| match self.source.item(v, index) {
                        Some(item) => self.row(v, index, item, p, window, cx),
                        None => div().w(width).h(height).into_any_element(),
                    })
                    .collect()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .pr(height)
        .track_scroll(&list.scroll)
        .size_full()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                if view.tabs.origin() != origin {
                    cx.stop_propagation();
                    return;
                }
                let clicked = view.gesture.clicked_row();
                if !files && clicked.is_some() {
                    return;
                }
                let scroll = view.active().scroll.0.borrow().base_handle.clone();
                let viewport = scroll.bounds();
                let mut columns = viewport;
                columns.size.width = (width + scroll.offset().x).clamp(px(0.), viewport.size.width);
                let measured = names.as_ref().map(|names| names.borrow());
                let target = pickup::target(
                    event.position,
                    columns,
                    clicked,
                    radius,
                    measured.as_deref().map_or(&[], Vec::as_slice),
                );
                if let Some(ordinal) = target {
                    view.arm_pickup(ordinal);
                    if clicked.is_none() {
                        view.focus.focus(window, cx);
                    }
                } else {
                    // Do not arm GPUI's enclosing drag listener for a marquee.
                    cx.stop_propagation();
                    view.press_area(event, window, cx);
                }
            }),
        );
        let rows = div()
            .id(("file-source", origin.tab()))
            .size_full()
            .when(files, |el| Explorer::file_source(el, cx))
            .child(rows);
        view.entry_area(surface, rows, overflow, p, cx)
            .into_any_element()
    }

    fn row(
        &self,
        view: &Explorer,
        index: usize,
        item: Item,
        p: Palette,
        window: &Window,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        let ordinal = item.row.ordinal;
        let key = drift_core::v1::EntryPress {
            request_id: view.active().displayed.sequence(),
            ordinal: Some(ordinal),
        };
        let selected = view.indicated_selection().contains(ordinal);
        let pointed = view.pointed(&view.active().scroll, index);
        let source = &view.active().source;
        let file_target = match source {
            ListingSource::Directory { .. } => Some(Target::Entry(item.row.clone())),
            ListingSource::Collection { .. } | ListingSource::Search(_) => {
                Some(Target::Result(item.row.clone()))
            }
            ListingSource::History | ListingSource::Trash(_) | ListingSource::Analysis(_) => None,
        };
        let id = (self.ids.row, ordinal);
        if file_target.is_some()
            && let Some(input) = view.rename.row_input(&item.path, ordinal)
        {
            return horizontal()
                .id(id)
                .w(self.width())
                .pr((self.width() - self.viewport).max(px(0.)))
                .h(self.row_height(p))
                .pl(PANE_INSET)
                .gap(ICON_GAP)
                .child(item.icon(view, p).0)
                .child(view.rename_field(input))
                .test_support()
                .into_any_element();
        }
        let fill = RowFill::resolve(selected, pointed);
        let (cell, expanded) = self.name.cell(view, &item, fill, p, window, cx);
        let width = self.width();
        let el = fill
            .row(p)
            .id(id)
            .w(width)
            .h(self.row_height(p))
            .aria_selected(selected)
            .aria_label(item.path.to_string_lossy().into_owned());
        let mut el = el.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                this.gesture.press(key);
                this.focus.focus(window, cx);
            }),
        );
        let target = item.clone();
        let origin = view.tabs.origin();
        el = el
            .on_click(cx.listener(move |this, click: &ClickEvent, w, cx| {
                if !this.gesture.claim(key)
                    || this.tabs.origin() != origin
                    || !S::current(this.active(), &target)
                {
                    return;
                }
                let listing = this.tabs.listing_mut(origin.tab()).unwrap();
                let mods = click.modifiers();
                let open = !mods.shift
                    && !mods.control
                    && listing.selection.single() == Some(ordinal)
                    && click.click_count() == 2;
                listing.select(ordinal, mods.shift, mods.control);
                this.request_selected_page(cx);
                if open {
                    this.invoke_selection(ListInput::Activate, w, cx);
                }
                cx.notify();
            }))
            .child(cell);
        for &(column, width) in &self.values {
            let (id, cell_id) = column.cell_ids();
            let Cell { label, hint } = item.cell(column, view.locale, self.short_date);
            el = el.child(
                horizontal()
                    .id((id, ordinal))
                    .h_full()
                    .w(width)
                    .flex_shrink_0()
                    .secondary_text()
                    .text_color(p.dim)
                    .when(column.numeric(), |c| c.justify_end().text_right())
                    .when(!label.is_empty(), |c| {
                        c.child(
                            horizontal()
                                .id((cell_id, ordinal))
                                .aria_label(label.clone())
                                .h_full()
                                .px(PANE_INSET)
                                .max_w_full()
                                .tooltip(move |w, cx| Tooltip::new(hint.text()).build(w, cx))
                                .child(div().min_w_0().truncate().child(label))
                                .test_support(),
                        )
                    })
                    .test_support(),
            );
        }
        let el = el.child(expanded);
        let Some(target) = file_target else {
            return el
                .when(matches!(source, ListingSource::History), |el| {
                    let folder = item.path;
                    el.on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |v, _, w, cx| v.open_recent_folder(folder.clone(), w, cx)),
                    )
                })
                .children(details::local_menu(view, ordinal, cx))
                .test_support()
                .into_any_element();
        };
        el.on_mouse_down(
            MouseButton::Right,
            view.menu_for(item.path.clone(), target, item.probe.clone(), cx),
        )
        .when(item.row.directory, |el| {
            let dir = location(&item.path);
            Explorer::file_target(el, DropSite::ListFolder(&item.path), p, cx).on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, w, cx| {
                    this.dispatch(Intent::OpenTab(dir.clone()), w, cx)
                }),
            )
        })
        .test_support()
        .into_any_element()
    }
}

pub(super) struct Directory {
    parent: PathBuf,
    sizes: crate::listing::Sizes,
}

impl ItemList<Directory> {
    pub fn folder(parent: PathBuf, layout: ColumnLayout, sizes: crate::listing::Sizes) -> Self {
        let values = [
            (ValueColumn::Modified, layout.modified),
            (ValueColumn::Size, layout.size),
        ]
        .into_iter()
        .filter_map(|(column, width)| Some((column, width?)))
        .collect();
        Self {
            source: Directory { parent, sizes },
            ids: ListIds {
                row: "entry",
                area: "entry-area",
            },
            name: NameColumn {
                width: layout.name,
                path: None,
                pickup: None,
            },
            values,
            viewport: layout.available,
            short_date: layout.short_date,
        }
    }
}

impl Source for Directory {
    const WIDTHS: WidthPolicy = WidthPolicy::Folder;
    fn order(view: &Explorer) -> (Field, bool) {
        let list = view.active();
        (Field::File(list.sort.column), list.sort.descending)
    }
    fn sort(view: &mut Explorer, field: Field, cx: &mut Context<Explorer>) {
        if let Field::File(column) = field {
            view.sort(column, cx);
        }
    }
    fn item(&self, view: &Explorer, index: usize) -> Option<Item> {
        let listing = view.active();
        let row = listing.rows.get(index)?.clone();
        let path = row.native_path(&self.parent);
        let probe = Scan::Directory(listing.displayed.sequence())
            .probe(row.directory, row.may_be_placeholder);
        Some(Item {
            measured: self.sizes.get(&row),
            row,
            path,
            probe,
            when: None,
        })
    }
    fn drop_folder(&self) -> Option<&Path> {
        Some(&self.parent)
    }
}

impl Explorer {
    pub(super) fn header_bar(p: Palette) -> Div {
        horizontal()
            .relative()
            .flex_shrink_0()
            .h(ROW_HEIGHT * p.zoom + INSET * 2.)
            .secondary_text()
            .text_color(p.dim)
            .border_b_1()
            .border_color(p.line)
    }

    pub(super) fn sort_cell(
        &self,
        (id, message): (&'static str, Message),
        width: Pixels,
        end: bool,
        descending: Option<bool>,
        p: Palette,
    ) -> Stateful<Div> {
        let name = self.locale.text(message);
        horizontal()
            .id(id)
            .aria_label(name)
            .tooltip(move |window, cx| Tooltip::new(name).build(window, cx))
            .h(ROW_HEIGHT * p.zoom)
            .rounded(ROW_RADIUS)
            .gap(INSET)
            .px(PANE_INSET)
            .hover(|style| style.bg(p.states.hover))
            .active(|style| style.bg(p.states.pressed))
            .child(div().min_w_0().truncate().child(name))
            .when_some(descending, |el, descending| {
                el.child(
                    icon(if descending {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .size(px(13.) * p.zoom),
                )
            })
            .w(width)
            .flex_shrink_0()
            .when(end, |cell| cell.justify_end())
    }

    fn entry_area<T: IntoElement>(
        &self,
        surface: Stateful<Div>,
        list: T,
        overflow: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<T> {
        let bottom = if overflow { SCROLLBAR_GUTTER } else { px(0.) };
        let scroll = &self.active().scroll;
        surface
            .pr(SCROLLBAR_GUTTER)
            .pb(bottom)
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                if event.button == MouseButton::Left {
                    this.tabs.active_mut().cancel_restore();
                    this.gesture.cancel_press();
                }
            }))
            .relative()
            .min_h_0()
            .flex_1()
            .child(list)
            .when_some(self.gesture.area(), |body, area| body.child(area.draw(p)))
            // A thumb's travel is computed from its own layout. Each track
            // must end at the list viewport, before the opposite gutter.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bottom(bottom)
                    .vertical_scrollbar(scroll),
            )
            .when(overflow, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .right(SCROLLBAR_GUTTER)
                        .horizontal_scrollbar(scroll),
                )
            })
            .test_support()
    }
}
