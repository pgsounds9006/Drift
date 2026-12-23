//! A source provides identity, data and actions. A table owns layout and gestures.
//! The list only requests the visible range. A paged source need not materialize it all.
use super::columns::WidthPolicy;
use super::*;
use crate::{explorer::ListInput, listing::Listing};
use std::{ops::Range, path::PathBuf, sync::Arc};

#[derive(Clone, Copy)]
pub(super) struct ColumnSpec {
    pub field: Field,
    pub header: (&'static str, Message),
    pub width: Pixels,
    pub path: Option<PathHeading>,
}

/// A second sort key in the name column, with a shared resize handle.
#[derive(Clone, Copy)]
pub(super) struct PathHeading {
    pub title: Message,
    pub width: Pixels,
}

/// Ordinals identify a row within a snapshot. The path and platform icon
/// lookup belong to the concrete item, never to selection or hit testing.
pub(super) trait ListItem: Clone + 'static {
    fn ordinal(&self) -> u64;
    fn name(&self) -> SharedString;
    fn description(&self) -> SharedString;
    fn icon(&self, view: &Explorer, p: Palette) -> (Div, Option<Availability>);
    fn cell(&self, field: Field, locale: Locale, short_date: bool) -> Cell;
}

pub(super) struct Cell {
    label: SharedString,
    hint: Hint,
    content: Div,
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
            content: div().min_w_0().truncate().child(label.clone()),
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

impl ListItem for Item {
    fn ordinal(&self) -> u64 {
        self.row.ordinal
    }
    fn name(&self) -> SharedString {
        self.row.label.clone()
    }
    fn description(&self) -> SharedString {
        self.path.to_string_lossy().into_owned().into()
    }
    fn icon(&self, view: &Explorer, p: Palette) -> (Div, Option<Availability>) {
        view.item_icon(
            &self.path,
            self.row.directory,
            Some(self.row.hidden),
            self.probe.clone(),
            p,
        )
    }
    fn cell(&self, field: Field, locale: Locale, short_date: bool) -> Cell {
        let value = match field {
            Field::File(Column::Name) => self.name(),
            Field::File(Column::Modified) => {
                let full = self.row.display(locale, true).0;
                if short_date {
                    return Cell::text(self.row.short_date(locale), full);
                }
                full
            }
            Field::File(Column::Size) => {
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
            Field::Location => {
                if let Some(parent) = crate::platform::parent(&self.path) {
                    let label: SharedString = parent.to_string_lossy().into_owned().into();
                    return Cell {
                        hint: Hint::Text(label.clone()),
                        label,
                        content: caption::path_hint(&parent).min_w_0(),
                    };
                }
                SharedString::default()
            }
            Field::Time => {
                let (label, hint) = self.when.clone().unwrap_or_default();
                return Cell::text(label, hint);
            }
        };
        Cell::text(value.clone(), value)
    }
}

impl ColumnSpec {
    fn cell_ids(self) -> (&'static str, &'static str) {
        match self.field {
            Field::File(Column::Name) => ("file-name-cell", "entry-name"),
            Field::File(Column::Modified) => ("modified", "entry-date"),
            Field::File(Column::Size) => ("size", "entry-size"),
            Field::Location => ("location", "entry-location"),
            Field::Time => ("event-time", "entry-time"),
        }
    }

    fn numeric(self) -> bool {
        self.field == Field::File(Column::Size)
    }
}

pub(super) type Pickup<T> = fn(
    &Explorer,
    Stateful<Div>,
    &T,
    drift_core::v1::EntryPress,
    &Context<Explorer>,
) -> Stateful<Div>;
pub(super) type Editor<T> = fn(&Explorer, &T) -> Option<Div>;

pub(super) fn file_editor(view: &Explorer, item: &Item) -> Option<Div> {
    view.rename_field(&item.path, None)
}

pub(super) trait Source: 'static {
    type Item: ListItem;
    const ROW: &'static str;
    const AREA: &'static str;
    const WIDTHS: WidthPolicy = WidthPolicy::Tab;
    const PICKUP: Option<Pickup<Self::Item>> = None;
    const EDITOR: Option<Editor<Self::Item>> = None;
    fn current(_: &Listing, _: &Self::Item) -> bool {
        true
    }

    fn prepare(_: &mut Explorer, _: Range<usize>, _: &mut Context<Explorer>) {}
    fn item(&self, view: &Explorer, index: usize) -> Option<Self::Item>;
    fn order(view: &Explorer) -> (Field, bool) {
        let list = view.active();
        (list.details.field, !list.details.ascending)
    }
    fn sort(view: &mut Explorer, field: Field, cx: &mut Context<Explorer>);
    fn bind(
        view: &Explorer,
        el: Stateful<Div>,
        item: &Self::Item,
        p: Palette,
        cx: &Context<Explorer>,
    ) -> AnyElement;
    fn background(&self, el: Stateful<Div>, _: Palette, _: &Context<Explorer>) -> Stateful<Div> {
        el
    }
}

pub(super) struct ItemList<S> {
    pub source: S,
    pub columns: Vec<ColumnSpec>,
    pub viewport: Pixels,
    pub short_date: bool,
}

impl<S: Source> ItemList<S> {
    fn width(&self) -> Pixels {
        self.columns.iter().fold(px(0.), |sum, c| sum + c.width)
    }

    fn row_height(&self, p: Palette) -> Pixels {
        let height = if self.columns[0].path.is_some() {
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
        let mut bar = Explorer::header_bar(p);
        let mut handles = Vec::new();
        let mut offset = px(0.);
        for column in &self.columns {
            let field = column.field;
            offset += column.width;
            handles.push(view.column_handle(column, offset, S::WIDTHS, p, cx));
            let sort = |header, width, end, key| {
                view.sort_cell(header, width, end, (by == key).then_some(descending), p)
                    .on_click(cx.listener(move |view, _, _, cx| S::sort(view, key, cx)))
                    .test_support()
            };
            bar = if let Some(path) = column.path {
                bar.child(
                    horizontal()
                        .id("item-heading")
                        .w(column.width)
                        .flex_shrink_0()
                        .child(sort(column.header, column.width - path.width, false, field))
                        .child(sort(
                            ("sort-location", path.title),
                            path.width,
                            true,
                            Field::Location,
                        ))
                        .test_support(),
                )
            } else {
                bar.child(sort(column.header, column.width, column.numeric(), field))
            };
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

    pub fn body(self, view: &Explorer, p: Palette, cx: &Context<Explorer>) -> AnyElement {
        let origin = view.listing_origin();
        let list = view.active();
        let surface = self.source.background(div().id(S::AREA), p, cx);
        let width = self.width();
        let height = self.row_height(p);
        let overflow = self.extent(p) > self.viewport;
        let rows = uniform_list(
            ("rows", origin.tab()),
            list.row_order().len(),
            cx.processor(move |v, range: Range<usize>, window, cx| {
                if v.listing_origin() != origin {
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
        .size_full();
        view.entry_area(surface, rows, overflow, p, cx)
            .into_any_element()
    }

    fn row(
        &self,
        view: &Explorer,
        index: usize,
        item: S::Item,
        p: Palette,
        window: &Window,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        let ordinal = item.ordinal();
        let key = drift_core::v1::EntryPress {
            request_id: view.active().displayed.sequence(),
            ordinal: Some(ordinal),
        };
        let selected = view.indicated_selection().contains(ordinal);
        let pointed = view.pointed(&view.active().scroll, index);
        let (image, availability) = item.icon(view, p);
        let id = (S::ROW, ordinal);
        if let Some(editor) = S::EDITOR.and_then(|editor| editor(view, &item)) {
            return horizontal()
                .id(id)
                .w(self.width())
                .pr((self.width() - self.viewport).max(px(0.)))
                .h(self.row_height(p))
                .pl(PANE_INSET)
                .gap(ICON_GAP)
                .child(image)
                .child(editor)
                .test_support()
                .into_any_element();
        }
        let name_width = self.columns[0].width;
        let name_start = PANE_INSET + ICON_SIZE * p.zoom + ICON_GAP;
        let mut available = name_width - name_start - PANE_INSET;
        if availability.is_some() {
            available -= AVAILABILITY_ICON_SIZE * p.zoom + ICON_GAP;
        }
        let name = columns::FileName::new(item.name(), ordinal, available, p.name_end, window);
        let background = if selected {
            p.selected
        } else if pointed {
            p.paper.blend(p.states.hover)
        } else {
            p.paper
        };
        let fade = (!cx.has_active_drag()).then_some(background);
        let mut label = name.label(p.ink, fade, window);
        if self.columns[0].path.is_some() {
            let Cell {
                label: path,
                content,
                ..
            } = item.cell(Field::Location, view.locale, false);
            let hint = (!path.is_empty()).then(|| {
                content
                    .id(("entry-location", ordinal))
                    .aria_label(path.clone())
                    .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
            });
            label = caption::stack(label, hint, p);
        }
        let width = self.width();
        let el = list_row(p, selected, pointed)
            .id(id)
            .w(width)
            .h(self.row_height(p))
            .aria_selected(selected)
            .aria_label(item.description());
        let press = |surface: Stateful<Div>| {
            let surface = match S::PICKUP {
                Some(pickup) => pickup(view, surface, &item, key, cx),
                None => surface,
            };
            surface.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.pressed = Some(key);
                    this.focus.focus(window, cx);
                }),
            )
        };
        let mut el = if S::PICKUP.is_some()
            && let Some(extra) = view.settings.values.drag_extra_width
        {
            let end = name_start + name.visible_width() + px(extra as f32) * p.zoom;
            let pickup = div()
                .id(("file-pickup", ordinal))
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(end.min(width));
            el.child(press(pickup).test_support()).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| {
                    if this.pressed.is_none() {
                        this.press_background(event, window, cx);
                        this.pressed = Some(key);
                    }
                }),
            )
        } else {
            press(el)
        };
        let target = item.clone();
        let origin = view.listing_origin();
        el = el
            .on_click(cx.listener(move |this, click: &ClickEvent, w, cx| {
                if this.pressed.take() != Some(key)
                    || this.listing_origin() != origin
                    || !S::current(this.active(), &target)
                {
                    return;
                }
                let listing = this.listings.get_mut(&origin.tab()).unwrap();
                let mods = click.modifiers();
                let open = !mods.shift
                    && !mods.control
                    && listing.selection.single() == Some(ordinal)
                    && click.click_count() == 2;
                listing.select(ordinal, mods.shift, mods.control);
                if open {
                    this.invoke_selection(ListInput::Activate, w, cx);
                }
                cx.notify();
            }))
            .child(view.name_cell(ordinal, &self.columns[0], (image, availability), label, p));
        for column in self.columns.iter().skip(1) {
            let (id, cell_id) = column.cell_ids();
            let Cell {
                label,
                hint,
                content,
            } = item.cell(column.field, view.locale, self.short_date);
            el = el.child(
                horizontal()
                    .id((id, ordinal))
                    .h_full()
                    .w(column.width)
                    .flex_shrink_0()
                    .secondary_text()
                    .text_color(p.dim)
                    .when(column.numeric(), |c| c.justify_end().text_right())
                    .when(!label.is_empty(), |c| {
                        c.child(
                            horizontal()
                                .id((cell_id, ordinal))
                                .aria_label(label)
                                .h_full()
                                .px(PANE_INSET)
                                .max_w_full()
                                .tooltip(move |w, cx| Tooltip::new(hint.text()).build(w, cx))
                                .child(content)
                                .test_support(),
                        )
                    })
                    .test_support(),
            );
        }
        S::bind(
            view,
            el.child(name.expanded(name_width, background, p.ink)),
            &item,
            p,
            cx,
        )
    }
}

pub(super) struct Directory {
    parent: PathBuf,
    sizes: crate::listing::Sizes,
}

impl ItemList<Directory> {
    pub fn folder(parent: PathBuf, layout: ColumnLayout, sizes: crate::listing::Sizes) -> Self {
        let columns = [
            (Column::Name, Some(layout.name)),
            (Column::Modified, layout.modified),
            (Column::Size, layout.size),
        ]
        .into_iter()
        .filter_map(|(column, width)| {
            Some(ColumnSpec {
                field: Field::File(column),
                header: column.header(),
                width: width?,
                path: None,
            })
        })
        .collect();
        Self {
            source: Directory { parent, sizes },
            viewport: layout.available,
            columns,
            short_date: layout.short_date,
        }
    }
}

impl Source for Directory {
    type Item = Item;
    const ROW: &'static str = "entry";
    const AREA: &'static str = "entry-area";
    const WIDTHS: WidthPolicy = WidthPolicy::Folder;
    const PICKUP: Option<Pickup<Item>> = Some(Self::pickup);
    const EDITOR: Option<Editor<Item>> = Some(file_editor);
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
    fn background(&self, el: Stateful<Div>, p: Palette, cx: &Context<Explorer>) -> Stateful<Div> {
        Explorer::drop_target(el, &self.parent, p, cx)
    }
    fn bind(
        view: &Explorer,
        el: Stateful<Div>,
        item: &Item,
        p: Palette,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        live_item(view, el, item, Target::Entry(item.row.clone()), p, cx)
    }
}

impl Directory {
    fn pickup(
        view: &Explorer,
        el: Stateful<Div>,
        item: &Item,
        key: drift_core::v1::EntryPress,
        cx: &Context<Explorer>,
    ) -> Stateful<Div> {
        view.entry_source(el, &item.path, key, item.row.directory, cx)
    }
}

pub(super) fn live_item(
    view: &Explorer,
    el: Stateful<Div>,
    item: &Item,
    target: Target,
    p: Palette,
    cx: &Context<Explorer>,
) -> AnyElement {
    el.on_mouse_down(
        MouseButton::Right,
        view.menu_for(item.path.clone(), target, cx),
    )
    .when(item.row.directory, |el| {
        let dir = location(&item.path);
        Explorer::file_target(el, &item.path, FileDrops::All, list_surface, p, cx).on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _, w, cx| this.dispatch(Intent::OpenTab(dir.clone()), w, cx)),
        )
    })
    .test_support()
    .into_any_element()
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

    fn name_cell(
        &self,
        ordinal: u64,
        column: &ColumnSpec,
        (image, availability): (Div, Option<Availability>),
        label: Div,
        p: Palette,
    ) -> impl IntoElement + use<> {
        let locale = self.locale;
        horizontal()
            .id(("file-name-cell", ordinal))
            .h_full()
            .w(column.width)
            .flex_shrink_0()
            .child(
                horizontal()
                    .id(("entry-name", ordinal))
                    .h_full()
                    .max_w_full()
                    .when(column.path.is_some(), |el| el.w_full())
                    .px(PANE_INSET)
                    .gap(ICON_GAP)
                    .child(image)
                    .child(label)
                    .when_some(availability, |el, state| {
                        el.child(availability_icon(state, locale, p))
                    })
                    .test_support(),
            )
            .test_support()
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
