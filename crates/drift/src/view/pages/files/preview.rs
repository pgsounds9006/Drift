//! A scratch list with real label measurements. Pointer input stays inside
//! this element and never starts a shell transfer or a selection in the tab.
use super::*;
use crate::view::pickup::{self, VisibleNames};
use drift_core::v1::{DirectoryEntry, preferences::FileColumns};
use std::{cell::Cell, rc::Rc};

pub(super) struct Preview {
    pub p: Palette,
    pub locale: Locale,
    pub width: Pixels,
    pub columns: FileColumns,
    pub folders_first: bool,
    pub distance: Option<u32>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Pointer {
    #[default]
    Away,
    Hover(Option<u64>),
    Held {
        start: Point<Pixels>,
        at: Point<Pixels>,
        item: Option<u64>,
    },
}

impl Pointer {
    fn target(self) -> Option<u64> {
        match self {
            Self::Held { item, .. } | Self::Hover(item) => item,
            Self::Away => None,
        }
    }
}

#[derive(Clone)]
struct HitArea {
    columns: Rc<Cell<Bounds<Pixels>>>,
    names: VisibleNames,
    row_height: Pixels,
    radius: Option<Pixels>,
}

impl HitArea {
    fn at(&self, at: Point<Pixels>) -> Option<u64> {
        let names = self.names.borrow();
        let bounds = self.columns.get();
        let index = ((at.y - bounds.top()) / self.row_height).floor() as usize;
        let row = names.get(index).map(|name| name.ordinal);
        pickup::target(at, bounds, row, self.radius, &names)
    }

    fn background(
        &self,
        pointer: Pointer,
        measurement: Option<String>,
        p: Palette,
    ) -> impl IntoElement + use<> {
        let columns = self.columns.clone();
        let area = self.clone();
        canvas(
            move |bounds, _, _| columns.set(bounds),
            move |bounds, _, window, cx| {
                // All cells have finished prepaint. Draw the demonstration
                // behind the label using the same clipped box as hit testing.
                let files = area.names.borrow();
                let Some(last) = files.last() else { return };
                let target = pointer.target();
                let selected = files.iter().find(|file| Some(file.ordinal) == target);
                if let Some(radius) = area.radius {
                    if let Some(file) =
                        selected.or_else(|| (pointer == Pointer::Away).then_some(last))
                    {
                        let name = file.name.intersect(&bounds);
                        window
                            .paint_quad(fill(name.dilate(radius), p.selected).corner_radii(radius));
                        if let Some(label) = measurement.filter(|_| radius > px(0.)) {
                            paint_distance(
                                name.bottom_right(),
                                bounds,
                                radius,
                                &label,
                                p,
                                window,
                                cx,
                            );
                        }
                    }
                } else if pointer == Pointer::Away || selected.is_some() {
                    let height = if selected.is_some() {
                        area.row_height
                    } else {
                        area.row_height * files.len() as f32
                    };
                    let y =
                        selected.map_or(bounds.top(), |file| file.name.center().y - height * 0.5);
                    window.paint_quad(
                        fill(
                            Bounds::new(point(bounds.left(), y), size(bounds.size.width, height)),
                            p.selected,
                        )
                        .corner_radii(ROW_RADIUS),
                    );
                }
                if let Pointer::Held {
                    start,
                    at,
                    item: None,
                } = pointer
                {
                    let at = bounds.origin + at;
                    let start = bounds.origin + start;
                    let marquee = Bounds::from_corners(
                        point(start.x.min(at.x), start.y.min(at.y)),
                        point(start.x.max(at.x), start.y.max(at.y)),
                    );
                    window.paint_quad(fill(marquee, p.selected).corner_radii(ROW_RADIUS));
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

fn paint_distance(
    start: Point<Pixels>,
    bounds: Bounds<Pixels>,
    radius: Pixels,
    label: &str,
    p: Palette,
    window: &mut Window,
    cx: &mut App,
) {
    // Rotate the guide toward the vertical when the last column is narrow.
    let dx = (radius * std::f32::consts::FRAC_1_SQRT_2)
        .min((bounds.right() - start.x - INSET).max(px(0.)));
    let dy = px((f32::from(radius).powi(2) - f32::from(dx).powi(2)).sqrt());
    let end = start + point(dx, dy);
    let mut line = PathBuilder::stroke(px(1.) * p.zoom);
    line.move_to(start);
    line.line_to(end);
    if let Ok(path) = line.build() {
        window.paint_path(path, p.ink);
    }
    let dot = px(2.5) * p.zoom;
    window.paint_quad(
        fill(Bounds::new(end, size(px(0.), px(0.))).dilate(dot), p.ink).corner_radii(dot),
    );
    let mut style = window.text_style();
    style.font_family = FONT_FAMILY.into();
    style.color = p.ink;
    let line = window.text_system().shape_line(
        label.to_owned().into(),
        SECONDARY_SIZE * p.zoom,
        &[style.to_run(label.len())],
        None,
    );
    let height = SECONDARY_LINE * p.zoom;
    let x = end.x + GROUP_GAP;
    if x + line.width <= bounds.right() && end.y - height * 0.5 >= start.y {
        let _ = line.paint(
            point(x, end.y - height * 0.5),
            height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

impl IntoElement for Preview {
    type Element = ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

impl RenderOnce for Preview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("pickup-example", cx, |_, _| Pointer::default());
        let pointer = *state.read(cx);
        let p = self.p;
        let locale = self.locale;
        let mut entries = [
            (text::SETTINGS_SAMPLE_PLAN, "09:12", Some(18432)),
            (text::SETTINGS_SAMPLE_NOTES, "15:40", Some(1258291)),
            (text::SETTINGS_SAMPLE_FOLDER, "09:20", None),
        ];
        if self.folders_first {
            entries.rotate_right(1);
        }
        let height = ROW_HEIGHT * p.zoom;
        let radius = self.distance.map(|d| px(d as f32) * p.zoom);
        let area = HitArea {
            names: VisibleNames::default(),
            columns: Rc::default(),
            row_height: height,
            radius,
        };
        let available = (self.width - px(24.) * p.zoom).max(px(0.));
        let size_width = if self.columns.hide_size {
            px(0.)
        } else {
            px(76.) * p.zoom
        };
        let date_width = if self.columns.hide_modified {
            px(0.)
        } else {
            (available - size_width - px(110.) * p.zoom).clamp(px(78.) * p.zoom, px(144.) * p.zoom)
        };
        let name_width = ((px(174.) + px(preferences::name_extra_width(self.columns) as f32))
            * p.zoom)
            .min(available - date_width - size_width)
            .max(px(64.) * p.zoom);
        let width = (name_width + date_width + size_width).min(available);
        let rows_height = height * entries.len() as f32;
        let sample_height =
            rows_height + px(crate::settings::MAX_DRAG_EXTRA_WIDTH as f32 + 8.) * p.zoom;
        let cell = |width: Pixels| {
            div()
                .w(width)
                .flex_shrink_0()
                .px(PANE_INSET)
                .truncate()
                .secondary_text()
        };
        let header = horizontal()
            .h(height)
            .text_color(p.dim)
            .overflow_hidden()
            .child(cell(name_width).child(locale.text(text::COLUMN_NAME)))
            .when(!self.columns.hide_modified, |row| {
                row.child(cell(date_width).child(locale.text(text::COLUMN_MODIFIED)))
            })
            .when(!self.columns.hide_size, |row| {
                row.child(
                    cell(size_width)
                        .text_right()
                        .child(locale.text(text::COLUMN_SIZE)),
                )
            });
        let selected = pointer.target();
        let measurement = self
            .distance
            .filter(|_| pointer == Pointer::Away)
            .map(|distance| text::settings_pixels(locale, distance.to_string()));
        let mut table = div()
            .relative()
            .h_full()
            .w(width)
            .overflow_hidden()
            .child(area.background(pointer, measurement, p));
        for (i, (title, time, bytes)) in entries.iter().enumerate() {
            let ordinal = i as u64;
            let row = Row::new(
                locale.text(*title).into(),
                DirectoryEntry {
                    ordinal,
                    directory: bytes.is_none(),
                    ..Default::default()
                },
            );
            let name = columns::FileName::new(
                &row,
                name_width - PANE_INSET * 2. - ICON_SIZE * p.zoom - ICON_GAP,
                RowFill::Plain,
                p,
                window,
            );
            let name_cell = name
                .track(horizontal(), area.names.clone())
                .w(name_width)
                .flex_shrink_0()
                .h_full()
                .px(PANE_INSET)
                .gap(ICON_GAP)
                .child(
                    icon(if row.directory {
                        IconName::FolderClosed
                    } else {
                        IconName::FileText
                    })
                    .text_color(p.dim),
                )
                .child(name.preview_label(window));
            table = table.child(
                horizontal()
                    .h(height)
                    .id(("sample-file", ordinal))
                    .aria_selected(selected == Some(ordinal))
                    .aria_label(row.label)
                    .child(name_cell)
                    .when(!self.columns.hide_modified, |row| {
                        row.child(cell(date_width).child(*time))
                    })
                    .when(!self.columns.hide_size, |row| {
                        row.child(
                            cell(size_width)
                                .text_right()
                                .children(bytes.map(|n| crate::listing::size_label(n, locale))),
                        )
                    })
                    .test_support(),
            );
        }
        let press = state.clone();
        let motion = state.clone();
        let release = state.clone();
        let start_area = area.clone();
        let end_area = area.clone();
        let leave = state.clone();
        let mut body = div()
            .relative()
            .w_full()
            .h(sample_height)
            .bg(p.shell)
            .rounded(ROW_RADIUS)
            .overflow_hidden()
            .child(table);
        if let Pointer::Held {
            at, item: Some(id), ..
        } = pointer
        {
            let width = name_width.min(self.width * 0.6);
            body = body.child(
                horizontal()
                    .absolute()
                    .w(width)
                    .left((at.x + GROUP_GAP).clamp(px(0.), self.width - width))
                    .top((at.y + GROUP_GAP).clamp(px(0.), sample_height - height))
                    .h(height)
                    .px(PANE_INSET)
                    .rounded(ROW_RADIUS)
                    .bg(p.paper)
                    .child(div().truncate().child(locale.text(entries[id as usize].0))),
            );
        }
        let body = body
            .id("file-drag-preview")
            .aria_label(locale.text(text::SETTINGS_TRY_DRAG))
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                let at = event.position;
                press.update(cx, |value, cx| {
                    let item = start_area.at(at);
                    let at = at - start_area.columns.get().origin;
                    *value = Pointer::Held {
                        start: at,
                        at,
                        item,
                    };
                    cx.notify();
                });
                cx.stop_propagation();
            })
            .on_mouse_move(move |event, _, cx| {
                motion.update(cx, |value, cx| {
                    let next = match *value {
                        Pointer::Held { start, item, .. } if event.dragging() => Pointer::Held {
                            start,
                            item,
                            at: event.position - area.columns.get().origin,
                        },
                        _ => Pointer::Hover(area.at(event.position)),
                    };
                    if next != *value {
                        *value = next;
                        cx.notify();
                    }
                });
            })
            .on_hover(move |over, _, cx| {
                if !*over {
                    leave.update(cx, |value, cx| {
                        if matches!(value, Pointer::Hover(_)) {
                            *value = Pointer::Away;
                            cx.notify();
                        }
                    });
                }
            })
            .on_mouse_up(MouseButton::Left, move |event, _, cx| {
                release.update(cx, |value, cx| {
                    *value = Pointer::Hover(end_area.at(event.position));
                    cx.notify();
                });
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                if matches!(state.read(cx), Pointer::Held { .. }) {
                    state.update(cx, |value, cx| {
                        *value = Pointer::Away;
                        cx.notify();
                    });
                }
            })
            .test_support();
        let result = match pointer {
            Pointer::Away => match self.distance {
                Some(distance) => text::settings_sample_example(
                    locale,
                    distance.to_string(),
                    locale.text(entries.last().unwrap().0),
                ),
                None => locale.text(text::SETTINGS_DRAG_COLUMNS).to_owned(),
            },
            _ => match selected {
                Some(id) => text::settings_sample_item(locale, locale.text(entries[id as usize].0)),
                None => locale.text(text::SETTINGS_SAMPLE_SELECT).to_owned(),
            },
        };
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .mt(GROUP_GAP)
            .child(header)
            .child(body)
            .child(
                horizontal()
                    .mt(GROUP_GAP)
                    .flex_wrap()
                    .gap(INSET)
                    .justify_between()
                    .child(
                        horizontal()
                            .gap(ICON_GAP)
                            .secondary_text()
                            .id("sample-result")
                            .aria_label(result.clone())
                            .child(
                                div()
                                    .size(scaled(SECONDARY_SIZE))
                                    .rounded(ROW_RADIUS)
                                    .bg(p.selected),
                            )
                            .child(result)
                            .test_support(),
                    )
                    .child(
                        div()
                            .secondary_text()
                            .text_color(p.dim)
                            .child(locale.text(text::SETTINGS_TRY_DRAG)),
                    ),
            )
            .child(
                div()
                    .secondary_text()
                    .mt(TIGHT_GAP)
                    .text_color(p.dim)
                    .child(locale.text(if self.distance.is_some() {
                        text::SETTINGS_DRAG_HINT
                    } else {
                        text::SETTINGS_DRAG_COLUMNS_HINT
                    })),
            )
    }
}
