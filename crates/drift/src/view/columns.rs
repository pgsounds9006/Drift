use super::*;
use drift_core::v1::preferences::FileColumns;
use gpui_kit::component::{
    Selectable,
    button::ButtonGroup,
    menu::{ContextMenuExt, PopupMenuItem},
    switch::Switch,
};
use std::{cell::Cell, rc::Rc};

pub(super) const MIN_NAME: Pixels = px(140.);
const DEFAULT_EXTRA_WIDTH: u32 = 8;
const EXTRA_WIDTH_OPTIONS: [u32; 6] = [DEFAULT_EXTRA_WIDTH, 16, 24, 32, 48, 64];

fn name_extra_width(prefs: FileColumns) -> u32 {
    prefs
        .auto_name_extra_width
        .filter(|value| EXTRA_WIDTH_OPTIONS.contains(value))
        .unwrap_or(DEFAULT_EXTRA_WIDTH)
}

fn name_chrome(zoom: f32) -> Pixels {
    PANE_INSET + ICON_SIZE * zoom * 2. + ICON_GAP * 3.
}

#[derive(Clone, Copy)]
pub(crate) struct ColumnMetrics {
    locale: Locale,
    scale: f32,
    name: Pixels,
    pub(super) modified: Pixels,
    size: Pixels,
}

impl ColumnMetrics {
    fn measure(
        rows: &[std::sync::Arc<Row>],
        locale: Locale,
        sizes: crate::listing::Sizes,
        window: &Window,
    ) -> Self {
        const SAMPLE: usize = 96;
        let heading = |key| {
            label_width(window, locale.text(key).into(), SECONDARY_SIZE)
                + PANE_INSET * 2.
                + ICON_SIZE
                + INSET
        };
        let mut widths = Self {
            locale,
            scale: window.scale_factor() * zoom(window),
            name: MIN_NAME,
            modified: heading(text::COLUMN_MODIFIED),
            size: heading(text::COLUMN_SIZE).max(px(60.)),
        };
        // Text, cell boundaries and padding snap independently at fractional DPI.
        let date_width = |value| {
            label_width(window, value, SECONDARY_SIZE).ceil()
                + PANE_INSET * 2.
                + px(2.) / window.scale_factor()
        };
        for caption in crate::platform::region::date_time_samples() {
            widths.modified = widths.modified.max(date_width(caption.into()));
        }
        let count = rows.len().min(SAMPLE);
        let mut names = Vec::with_capacity(count);
        for i in 0..count {
            let row = &rows[i * (rows.len() - 1) / (count - 1).max(1)];
            names.push(label_width(window, row.label.clone(), BODY_SIZE));
            let (date, size) = row.display(locale, true);
            let size = sizes
                .get(row)
                .map_or(size, |m| row.measured_label(locale, m));
            widths.modified = widths.modified.max(date_width(date));
            widths.size = widths
                .size
                .max(label_width(window, size, SECONDARY_SIZE) + PANE_INSET * 2.);
        }
        if !names.is_empty() {
            names.sort_unstable_by(|a, b| f32::from(*a).total_cmp(&f32::from(*b)));
            let common = names[(names.len() - 1) * 9 / 10];
            widths.name = (common + name_chrome(zoom(window)))
                .clamp(MIN_NAME * zoom(window), px(440.) * zoom(window));
        }
        widths
    }
}

#[derive(Clone, Copy)]
pub(super) struct ColumnLayout {
    pub name: Pixels,
    pub modified: Option<Pixels>,
    pub short_date: bool,
    pub size: Option<Pixels>,
    pub(super) available: Pixels,
}

fn width_setting(columns: &mut FileColumns, column: Column) -> &mut Option<u32> {
    match column {
        Column::Name => &mut columns.name_width,
        Column::Modified => &mut columns.modified_width,
        Column::Size => &mut columns.size_width,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ColumnDrag {
    pub(super) field: Field,
    pub(super) tab: u64,
    save: WidthPolicy,
    start_x: Pixels,
    width: Pixels,
    pub(super) next: Option<u32>,
}

#[derive(Clone, Copy)]
pub(super) enum WidthPolicy {
    Folder,
    Tab,
}

impl Field {
    pub(super) fn limits(self) -> (Pixels, Pixels) {
        match self {
            Field::File(column) => column_limits(column),
            Field::Location => (px(84.), px(1200.)),
            Field::Time => (px(86.), px(440.)),
        }
    }
}
fn column_limits(column: Column) -> (Pixels, Pixels) {
    match column {
        Column::Name => (px(96.), px(1600.)),
        Column::Modified => (px(80.), px(440.)),
        Column::Size => (px(56.), px(240.)),
    }
}

impl Column {
    pub(super) fn header(self) -> (&'static str, Message) {
        match self {
            Self::Name => ("sort-name", text::COLUMN_NAME),
            Self::Modified => ("sort-modified", text::COLUMN_MODIFIED),
            Self::Size => ("sort-size", text::COLUMN_SIZE),
        }
    }
}

impl Explorer {
    pub(super) fn column_metrics(&self, window: &Window) -> ColumnMetrics {
        let listing = self.active();
        listing
            .column_metrics
            .get()
            .filter(|cached| {
                cached.locale == self.locale && cached.scale == window.scale_factor() * zoom(window)
            })
            .unwrap_or_else(|| {
                // Use the full folder as a source even while the user is filtering.
                let metrics = ColumnMetrics::measure(
                    listing.unfiltered_rows(),
                    self.locale,
                    self.folder_sizes.for_parent(&listing.folder_key),
                    window,
                );
                if !listing.unfiltered_rows().is_empty() || !listing.is_directory() {
                    listing.column_metrics.set(Some(metrics));
                }
                metrics
            })
    }

    pub(super) fn column_layout(&self, available: Pixels, window: &Window) -> ColumnLayout {
        let listing = self.active();
        let metrics = self.column_metrics(window);
        let factor = self.settings.scale();
        let mut prefs = self.settings.columns_for(&listing.folder_key);
        if let Some(drag) = self.column_drag
            && drag.tab == self.session.active_tab_id
            && let Field::File(column) = drag.field
            && drag.next.is_some()
        {
            *width_setting(&mut prefs, column) = drag.next;
        }
        let preferred = |column, measured| {
            let (min, max) = column_limits(column);
            let mut prefs = prefs;
            width_setting(&mut prefs, column)
                .map_or(measured, |width| px(width as f32).clamp(min, max) * factor)
        };
        let modified =
            (!prefs.hide_modified).then(|| preferred(Column::Modified, metrics.modified));
        ColumnLayout {
            name: preferred(
                Column::Name,
                metrics.name + px(name_extra_width(prefs) as f32) * factor,
            ),
            modified,
            short_date: modified.is_some_and(|width| width < metrics.modified),
            size: (!prefs.hide_size).then(|| preferred(Column::Size, metrics.size)),
            available,
        }
    }

    pub(super) fn column_handle(
        &self,
        column: &item_list::ColumnSpec,
        offset: Pixels,
        save: WidthPolicy,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let item_list::ColumnSpec {
            field,
            width,
            header: (id, _),
            ..
        } = *column;
        let tab = self.session.active_tab_id;
        div()
            .id(SharedString::from(format!("resize-{id}")))
            .absolute()
            .top_0()
            .bottom_0()
            .left(offset - px(4.))
            .w(px(8.))
            .cursor_col_resize()
            .occlude()
            .on_mouse_move(cx.listener(Self::move_column_drag))
            .group("column-handle")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        this.column_drag = None;
                        this.save_width(save, field, None, cx);
                    } else {
                        this.column_drag = Some(ColumnDrag {
                            field,
                            tab,
                            save,
                            width,
                            start_x: event.position.x,
                            next: None,
                        });
                    }
                }),
            )
            .child(
                div()
                    .absolute()
                    .top(INSET)
                    .bottom(INSET)
                    .left(px(4.))
                    .w(DIVIDER_WIDTH)
                    .group_hover("column-handle", |style| style.bg(p.dim.opacity(0.5))),
            )
            .test_support()
            .into_any_element()
    }

    pub(super) fn move_column_drag(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = &mut self.column_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.column_drag = None;
            cx.notify();
            return;
        }
        let delta = event.position.x - drag.start_x;
        if delta.abs() < px(1.) && drag.next.is_none() {
            return;
        }
        let (min, max) = drag.field.limits();
        let factor = self.settings.scale();
        let width = (drag.width + delta).clamp(min * factor, max * factor);
        let next = Some((f32::from(width) / factor).round() as u32);
        if drag.next != next {
            drag.next = next;
            cx.notify();
        }
    }

    pub(super) fn finish_column_drag(
        &mut self,
        event: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left
            && let Some(drag) = self.column_drag.take()
            && drag.tab == self.session.active_tab_id
            && let Some(width) = drag.next
        {
            self.save_width(drag.save, drag.field, Some(width), cx);
        }
    }

    fn save_width(
        &mut self,
        policy: WidthPolicy,
        field: Field,
        width: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        match (policy, field) {
            (WidthPolicy::Folder, Field::File(column)) => {
                self.resize_columns(|columns| *width_setting(columns, column) = width, cx)
            }
            (WidthPolicy::Tab, _) => {
                self.listings
                    .get_mut(&self.session.active_tab_id)
                    .unwrap()
                    .details
                    .set_width(field, width);
                cx.notify();
            }
            _ => {}
        }
    }

    fn resize_columns(&mut self, edit: impl FnOnce(&mut FileColumns), cx: &mut Context<Self>) {
        let key = &self.listings[&self.session.active_tab_id].folder_key;
        if key.is_empty() {
            self.change_settings(|pref| edit(pref.file_columns.get_or_insert_default()), cx);
        } else {
            let mut columns = self.settings.columns_for(key);
            edit(&mut columns);
            self.settings.folders.set_widths(key, columns);
            cx.notify();
        }
    }

    fn show_file_column(&mut self, column: Column, show: bool, cx: &mut Context<Self>) {
        self.change_settings(
            |pref| {
                let columns = pref.file_columns.get_or_insert_default();
                match column {
                    Column::Modified => columns.hide_modified = !show,
                    Column::Size => columns.hide_size = !show,
                    Column::Name => {}
                }
            },
            cx,
        );
    }

    fn auto_column_widths(&mut self, cx: &mut Context<Self>) {
        self.active().column_metrics.set(None);
        self.resize_columns(
            |columns| {
                columns.name_width = None;
                columns.modified_width = None;
                columns.size_width = None;
            },
            cx,
        );
    }

    pub(super) fn with_column_menu(&self, header: Div, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.weak_entity();
        let locale = self.locale;
        header
            .id("file-columns")
            .context_menu(move |menu, window, cx| {
                let Ok(prefs) = owner.update(cx, |view, _| {
                    view.settings.values.file_columns.unwrap_or_default()
                }) else {
                    return menu;
                };
                let mut menu = crate::menu::popup(window, cx, menu);
                for (column, label, show) in [
                    (
                        Column::Modified,
                        text::SETTINGS_SHOW_MODIFIED,
                        !prefs.hide_modified,
                    ),
                    (Column::Size, text::SETTINGS_SHOW_SIZE, !prefs.hide_size),
                ] {
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(locale.text(label))
                            .checked(show)
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |view, cx| {
                                    view.show_file_column(column, !show, cx)
                                });
                            }),
                    );
                }
                let owner = owner.clone();
                menu.separator().item(
                    PopupMenuItem::new(locale.text(text::COLUMN_AUTO_WIDTH)).on_click(
                        move |_, _, cx| {
                            let _ = owner.update(cx, |view, cx| view.auto_column_widths(cx));
                        },
                    ),
                )
            })
    }

    pub(in crate::view) fn column_settings(&self, cx: &Context<Self>) -> Div {
        let prefs = self.settings.values.file_columns.unwrap_or_default();
        horizontal()
            .flex_wrap()
            .gap(GROUP_GAP)
            .children(
                [
                    (
                        Column::Modified,
                        "show-file-modified",
                        text::SETTINGS_SHOW_MODIFIED,
                        !prefs.hide_modified,
                    ),
                    (
                        Column::Size,
                        "show-file-size",
                        text::SETTINGS_SHOW_SIZE,
                        !prefs.hide_size,
                    ),
                ]
                .map(|(column, id, label, show)| {
                    let label = self.locale.text(label);
                    Switch::new(id)
                        .label(label)
                        .checked(show)
                        .accessibility_label(label)
                        .on_change(cx.listener(move |view, &show, _, cx| {
                            view.show_file_column(column, show, cx)
                        }))
                }),
            )
            .child(
                Button::new("auto-file-columns")
                    .small()
                    .label(self.locale.text(text::COLUMN_AUTO_WIDTH))
                    .on_click(cx.listener(|view, _, _, cx| view.auto_column_widths(cx))),
            )
    }

    pub(in crate::view) fn name_extra_width_setting(&self, cx: &Context<Self>) -> impl IntoElement {
        let selected = name_extra_width(self.settings.values.file_columns.unwrap_or_default());
        ButtonGroup::new("file-name-extra-width")
            .small()
            .children(EXTRA_WIDTH_OPTIONS.map(|width| {
                Button::new(("file-name-extra-width", width))
                    .label(text::settings_pixels(self.locale, width.to_string()))
                    .selected(width == selected)
            }))
            .on_click(cx.listener(|view, indices: &Vec<usize>, _, cx| {
                let Some(&width) = indices
                    .first()
                    .and_then(|&index| EXTRA_WIDTH_OPTIONS.get(index))
                else {
                    return;
                };
                view.change_settings(
                    |prefs| {
                        prefs
                            .file_columns
                            .get_or_insert_default()
                            .auto_name_extra_width =
                            (width != DEFAULT_EXTRA_WIDTH).then_some(width);
                    },
                    cx,
                );
            }))
    }
}

const OMISSION_FADE_WIDTH: Pixels = px(24.);
const OMISSION_CLEAR_EDGE: Pixels = px(1.);
const OMISSION_REVEAL_RADIUS: Pixels = px(64.);

fn faded_name_part(
    text: SharedString,
    width: Pixels,
    background: Option<Hsla>,
    fade_at_end: bool,
) -> Div {
    let fade_width = OMISSION_FADE_WIDTH.min(width * 0.5).floor();
    div()
        .relative()
        .overflow_hidden()
        .flex_shrink_0()
        .child(text)
        .when_some(
            background.filter(|_| fade_width > OMISSION_CLEAR_EDGE),
            |part, color| {
                let gradient = linear_gradient(
                    if fade_at_end { 90. } else { 270. },
                    linear_color_stop(color.opacity(0.), 0.),
                    linear_color_stop(color, 1.),
                );
                part.child(
                    horizontal()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(fade_width)
                        .map(|fade| {
                            if fade_at_end {
                                fade.right_0()
                            } else {
                                fade.left_0().flex_row_reverse()
                            }
                        })
                        .child(
                            div()
                                .relative()
                                .h_full()
                                .w(fade_width - OMISSION_CLEAR_EDGE)
                                .bg(gradient)
                                // The second layer squares the remaining text opacity.
                                .child(div().absolute().inset_0().bg(gradient)),
                        )
                        // A solid edge fully hides the text at the last pixel of the fade.
                        .child(div().h_full().w(OMISSION_CLEAR_EDGE).bg(color)),
                )
            },
        )
}

#[derive(Default)]
struct NameBounds {
    label: Cell<Option<Bounds<Pixels>>>,
    omission: Cell<Option<Point<Pixels>>>,
}

pub(super) struct FileName {
    name: SharedString,
    ordinal: u64,
    text_width: Pixels,
    max_width: Pixels,
    at_end: bool,
    bounds: Rc<NameBounds>,
}

impl FileName {
    pub(super) fn new(
        name: SharedString,
        ordinal: u64,
        max_width: Pixels,
        at_end: bool,
        window: &Window,
    ) -> Self {
        Self {
            text_width: label_width(window, name.clone(), BODY_SIZE).ceil(),
            max_width: max_width.max(px(0.)),
            at_end,
            name,
            ordinal,
            bounds: Rc::default(),
        }
    }

    pub(super) fn visible_width(&self) -> Pixels {
        self.text_width.min(self.max_width)
    }

    fn contents(
        &self,
        width: Pixels,
        ink: Hsla,
        fade_background: Option<Hsla>,
        window: &Window,
    ) -> Div {
        let label = horizontal()
            .w(width)
            .h(BODY_LINE * zoom(window))
            .flex_shrink_0()
            .body_text()
            .whitespace_nowrap()
            .overflow_hidden();
        if self.text_width <= width {
            return label.child(self.name.clone());
        }

        let dots = SharedString::from("...");
        let available = width - label_width(window, dots.clone(), BODY_SIZE).ceil();
        let marker = div()
            .flex_shrink_0()
            .text_color(ink.opacity(0.4))
            .child(dots);
        // Only the original dots anchor the reveal, even if the wider preview
        // still needs an ellipsis of its own.
        let marker = if width == self.max_width {
            let bounds = self.bounds.clone();
            marker
                .on_children_prepainted(move |children, _, _| {
                    bounds.omission.set(children.first().map(|b| b.center()));
                })
                .id(("file-name-omission", self.ordinal))
                .test_support()
                .into_any_element()
        } else {
            marker.into_any_element()
        };
        let mut style = window.text_style();
        style.font_family = FONT_FAMILY.into();
        let mut wrapper = window
            .text_system()
            .line_wrapper(style.font(), BODY_SIZE * zoom(window));
        let mut budget = available;
        let mut stem = self.name.as_ref();
        if !self.at_end
            && let Some(extension) = Path::new(stem).extension().and_then(|ext| ext.to_str())
        {
            let dot = stem.len() - extension.len() - 1;
            let extension_width = label_width(window, SharedString::from(&stem[dot..]), BODY_SIZE);
            if extension_width + BODY_SIZE * zoom(window) <= available {
                stem = &stem[..dot];
                budget -= extension_width;
            }
        }
        while budget > px(0.) {
            let Some(omitted) = wrapper.truncation_range(
                stem,
                budget,
                "",
                if self.at_end {
                    TruncateFrom::End
                } else {
                    TruncateFrom::Middle
                },
            ) else {
                // Complex scripts can have a larger shaped width than the wrapper estimates.
                budget = budget * 0.75 - px(1.);
                continue;
            };
            let start = SharedString::from(self.name[..omitted.start].trim_end());
            let end = SharedString::from(self.name[omitted.end..].trim_start());
            let start_width = label_width(window, start.clone(), BODY_SIZE);
            let end_width = label_width(window, end.clone(), BODY_SIZE);
            let actual = start_width + end_width;
            if actual <= available {
                return label
                    .when(!start.is_empty(), |el| {
                        el.child(faded_name_part(start, start_width, fade_background, true))
                    })
                    .child(marker)
                    .when(!end.is_empty(), |el| {
                        el.child(faded_name_part(end, end_width, fade_background, false))
                    });
            }
            budget -= (actual - available).max(px(1.));
        }
        label.child(marker)
    }

    pub(super) fn label(&self, ink: Hsla, fade_background: Option<Hsla>, window: &Window) -> Div {
        let bounds = self.bounds.clone();
        div()
            .on_children_prepainted(move |children, _, _| {
                bounds.label.set(children.first().copied())
            })
            .child(
                self.contents(self.visible_width(), ink, fade_background, window)
                    .id(("file-name-text", self.ordinal))
                    .aria_label(self.name.clone())
                    .test_support(),
            )
    }

    pub(super) fn expanded(
        self,
        cell_width: Pixels,
        background: Hsla,
        ink: Hsla,
    ) -> impl IntoElement {
        canvas(
            move |row, window, cx| {
                if cx.has_active_drag() {
                    return None;
                }
                let center = self.bounds.omission.get()?;
                let label = self.bounds.label.get()?;
                let mask = window.content_mask().bounds;
                if mask.right() <= label.right() || !mask.contains(&center) {
                    return None;
                }
                let cell = Bounds::new(row.origin, size(cell_width, row.size.height));
                let radius = f64::from(OMISSION_REVEAL_RADIUS * zoom(window));
                let reveal = move |at: Point<Pixels>| {
                    (at - center).magnitude() <= radius
                        || (cell.contains(&at) && mask.contains(&at))
                };
                let overlay = reveal(window.mouse_position()).then(|| {
                    let width = (mask.right() - label.left()).min(self.text_width + INSET);
                    let mut overlay = self
                        .contents(width, ink, Some(background), window)
                        .id(("expanded-file-name", self.ordinal))
                        .bg(background)
                        .text_color(ink)
                        .test_support()
                        .into_any_element();
                    overlay.layout_as_root(size(width, label.size.height).into(), window, cx);
                    overlay.prepaint_at(label.origin, window, cx);
                    overlay
                });
                Some((reveal, overlay))
            },
            |_, state, window, cx| {
                let Some((reveal, overlay)) = state else {
                    return;
                };
                // A move can cross several reveal radii without changing hitboxes.
                let visible = overlay.is_some();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && reveal(event.position) != visible {
                        window.refresh();
                    }
                });
                if let Some(mut overlay) = overlay {
                    overlay.paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0()
    }
}
