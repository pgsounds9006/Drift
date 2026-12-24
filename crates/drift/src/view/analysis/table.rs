//! Header and every virtual row use the same column widths. Reserve the
//! reveal target before the hover so neither the name nor the bars jump.
use super::*;

const ROW: &str = "usage-item";

#[derive(Clone, Copy)]
struct Columns {
    share: Option<Pixels>,
    bytes: Pixels,
    count: Option<Pixels>,
}

impl Columns {
    fn fit(width: Pixels, scoped: bool, p: Palette) -> Self {
        let available = (width - PANE_INSET * 2. - SCROLLBAR_GUTTER) / p.zoom;
        let count =
            (available >= px(510.) || !scoped && available >= px(345.)).then_some(px(82.) * p.zoom);
        let share = scoped.then(|| {
            let space = available - px(if count.is_some() { 82. } else { 0. });
            if space < px(344.) {
                px(60.) * p.zoom
            } else {
                (space * 0.36).min(px(420.)) * p.zoom
            }
        });
        Self {
            share,
            bytes: px(if available < px(340.) { 83. } else { 100. }) * p.zoom,
            count,
        }
    }

    fn values(
        self,
        row: Stateful<Div>,
        i: usize,
        share: Option<f64>,
        value: SharedString,
        count: String,
        p: Palette,
    ) -> Stateful<Div> {
        row.children(self.share_cell(share, i, p))
            .child(
                div()
                    .id(("usage-size", i))
                    .w(self.bytes)
                    .flex_shrink_0()
                    .px(PANE_INSET)
                    .truncate()
                    .text_right()
                    .aria_label(value.clone())
                    .child(value)
                    .test_support(),
            )
            .when_some(self.count, |row, width| {
                row.child(
                    div()
                        .id(("usage-count", i))
                        .w(width)
                        .flex_shrink_0()
                        .px(PANE_INSET)
                        .truncate()
                        .text_right()
                        .text_color(p.dim)
                        .aria_label(count.clone())
                        .child(count)
                        .test_support(),
                )
            })
    }

    fn share_cell(
        self,
        share: Option<f64>,
        index: usize,
        p: Palette,
    ) -> Option<impl IntoElement + use<>> {
        let width = self.share?;
        let label = share.map_or_else(
            || "—".to_owned(),
            |r| platform::region::percent(format_args!("{:.1}", r * 100.)),
        );
        let compact = width < px(100.) * p.zoom;
        Some(
            horizontal()
                .w(width)
                .flex_shrink_0()
                .px(PANE_INSET)
                .justify_end()
                .id(("usage-share", index))
                .aria_label(label.clone())
                .when(compact, |cell| cell.flex_col().justify_center())
                .when(!compact, |cell| cell.gap(GROUP_GAP))
                .child(
                    div()
                        .w(px(48.) * p.zoom)
                        .text_right()
                        .secondary_text()
                        .text_color(p.dim)
                        .child(label),
                )
                .when_some(share, |cell, r| {
                    let track = canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let radius = bounds.size.height * 0.5;
                            window.paint_quad(fill(bounds, p.states.hover).corner_radii(radius));
                            if r > 0. {
                                let mut bar = bounds;
                                bar.size.width *= r.clamp(0., 1.) as f32;
                                window.paint_quad(
                                    fill(bar, p.dim.opacity(0.75))
                                        .corner_radii(radius.min(bar.size.width * 0.5)),
                                );
                            }
                        },
                    )
                    .when(compact, |el| el.h(px(2.) * p.zoom).w_full())
                    .when(!compact, |el| el.h(px(6.) * p.zoom).flex_1());
                    cell.when(!compact, |s| s.flex_row_reverse()).child(track)
                })
                .test_support(),
        )
    }
}

impl Explorer {
    pub(super) fn usage_table(
        &self,
        a: &Analysis,
        width: Pixels,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let tree = a.tree().unwrap();
        let columns = Columns::fit(width, tree.scope.is_some(), p);
        let header = |metric: Metric, width| {
            let (field, end) = match metric {
                Metric::Name => (Column::Name.header(), false),
                Metric::Bytes => (Column::Size.header(), true),
                Metric::Files => (("sort-files", text::ANALYSIS_COUNT), true),
            };
            self.sort_cell(
                field,
                width,
                end,
                (tree.metric == metric).then_some(tree.descending),
                p,
            )
            .when(!end, |cell| cell.flex_1().min_w_0())
            .on_click(cx.listener(move |view, _, window, cx| {
                view.focus.focus(window, cx);
                view.sort_analysis(metric, cx);
            }))
            .test_support()
            .into_any_element()
        };
        let basis = self.locale.text(text::ANALYSIS_BASIS);
        let headings = Self::header_bar(p)
            .pr(SCROLLBAR_GUTTER)
            .child(header(Metric::Name, px(0.)))
            .when_some(columns.share, |bar, width| {
                bar.child(
                    div()
                        .id("usage-basis")
                        .w(width)
                        .px(PANE_INSET)
                        .flex_shrink_0()
                        .child(self.locale.text(text::ANALYSIS_SHARE))
                        .when(width < px(100.) * p.zoom, |cell| cell.text_right())
                        .tooltip(move |w, cx| Tooltip::new(basis).build(w, cx))
                        .test_support(),
                )
            })
            .child(header(Metric::Bytes, columns.bytes))
            .when_some(columns.count, |bar, width| {
                bar.child(header(Metric::Files, width))
            });
        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(headings);
        if tree.rows.is_empty()
            && (a.loading()
                || tree.live() && a.single_result().is_some_and(|s| s.coverage.is_none()))
        {
            return body.child(
                horizontal()
                    .flex_1()
                    .justify_center()
                    .child(Spinner::new().small()),
            );
        }
        if tree.rows.is_empty() {
            let hint = a
                .single_result()
                .and_then(|s| s.coverage.as_ref())
                .and_then(|c| SizeStatus::from(c).warnings().next())
                .unwrap_or(text::ANALYSIS_EMPTY);
            return body.child(
                horizontal()
                    .flex_1()
                    .justify_center()
                    .text_color(p.dim)
                    .child(self.locale.text(hint)),
            );
        }
        let request = tree.result.request_id;
        let rows = uniform_list(
            ("usage-rows", request),
            tree.rows.len(),
            cx.processor(move |view, range: Range<usize>, _, cx| {
                let Some(a) = view.active().analysis() else {
                    return vec![];
                };
                let Some(t) = a.tree().filter(|t| t.result.request_id == request) else {
                    return vec![];
                };
                range
                    .filter_map(|i| {
                        t.rows
                            .get(i)
                            .map(|&item| view.usage_row(t, (item, i), columns, p, cx))
                    })
                    .collect()
            }),
        )
        .track_scroll(&a.list_scroll)
        .size_full();
        body.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .pr(SCROLLBAR_GUTTER)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.focus.focus(window, cx);
                        if let Some(a) = view.analysis_mut() {
                            a.tree_focus = false;
                            if let Some(t) = a.tree_mut() {
                                t.selected = None;
                            }
                            cx.notify();
                        }
                    }),
                )
                .child(rows)
                .vertical_scrollbar(&a.list_scroll),
        )
    }

    fn usage_row(
        &self,
        tree: &Breakdown,
        (item, i): (Entry, usize),
        columns: Columns,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let locale = self.locale;
        let selected = tree.selected == Some(item);
        let (name, mut detail, artwork, value) = match item {
            Entry::Folder(id) => {
                let path = tree.path(id);
                let size = tree.size(id);
                let mut detail = path.to_string_lossy().into_owned();
                if let Some(c) = size.coverage.as_ref() {
                    for warning in SizeStatus::from(c).warnings() {
                        detail.push('\n');
                        detail.push_str(locale.text(warning));
                    }
                }
                (
                    label(&path),
                    detail,
                    self.usage_icon(&path, true, false, p),
                    amount(size, locale),
                )
            }
            Entry::File(idx) => {
                let file = &tree.files[idx];
                let path = tree.path(tree.scope.unwrap()).join(&file.name);
                let value = file
                    .bytes
                    .map(|b| size_label(b, locale))
                    .unwrap_or_else(|| "—".into());
                (
                    file.name.to_string_lossy().into_owned(),
                    path.to_string_lossy().into_owned(),
                    self.usage_icon(&path, false, file.hidden, p),
                    value,
                )
            }
            Entry::Direct => {
                let name = locale.text(text::ANALYSIS_DIRECT).to_owned();
                let slot = div().size(ICON_SIZE * p.zoom).map(|slot| {
                    if self.active().analysis().is_some_and(Analysis::loading) {
                        slot.child(Spinner::new().xsmall())
                    } else {
                        slot.child(icon(IconName::FileText).text_color(p.dim))
                    }
                });
                (name.clone(), name, slot, {
                    let size = tree.size(tree.scope.unwrap());
                    let bytes = size.direct.unwrap().logical_bytes;
                    size.coverage.as_ref().map_or_else(
                        || reading_amount(bytes, locale),
                        |c| SizeStatus::from(c).label(bytes, locale),
                    )
                })
            }
        };
        if matches!(item, Entry::File(_)) {
            detail.push('\n');
            detail.push_str(locale.text(text::ANALYSIS_DETAIL_CURRENT));
        }
        let count = tree
            .count(item)
            .map(|n| platform::region::number(&n.to_string(), true))
            .unwrap_or_else(|| "—".to_owned());
        let pending = matches!(item, Entry::Folder(id) if tree.size(id).coverage.is_none()
            && self.active().analysis().and_then(Analysis::progress).is_some_and(|progress| progress.completed == id.0));
        let reveal = keys::title(self, Control::RevealResult);
        let action = horizontal()
            .id(("usage-reveal", i))
            .role(Role::Button)
            .aria_label(reveal.clone())
            .size(ICON_SIZE * p.zoom + INSET * 2.)
            .justify_center()
            .flex_shrink_0()
            .rounded(ROW_RADIUS)
            .when(!selected, |el| {
                el.invisible().group_hover(ROW, |el| el.visible())
            })
            .hover(|s| s.bg(p.states.hover))
            .active(|s| s.bg(p.states.pressed))
            .tooltip(move |w, cx| Tooltip::new(reveal.clone()).build(w, cx))
            .child(icon(assets::IconName::FolderOpen))
            .on_click(cx.listener(move |view, _, w, cx| {
                if view
                    .active()
                    .analysis()
                    .and_then(Analysis::tree)
                    .is_some_and(|t| t.selected == Some(item))
                {
                    view.analysis_open(item, true, w, cx);
                }
                cx.stop_propagation();
            }))
            .test_support();
        RowFill::resolve(selected, false)
            .row(p)
            .group(ROW)
            .id(("usage-row", i))
            .role(Role::ListItem)
            .aria_selected(selected)
            .aria_label(format!("{name} · {value}"))
            .h(ROW_HEIGHT * p.zoom)
            .rounded(ROW_RADIUS)
            .when(!selected, |row| row.hover(|s| s.bg(p.states.hover)))
            .active(|s| s.bg(p.states.pressed))
            .child(
                horizontal()
                    .flex_1()
                    .h_full()
                    .pl(PANE_INSET)
                    .gap(ICON_GAP)
                    .child(artwork)
                    .child(
                        name_label(p.name_end)
                            .flex_1()
                            .id(("usage-name", i))
                            .child(name)
                            .test_support(),
                    )
                    .when_some(
                        if let Entry::Folder(id) = item {
                            access_lock(tree.size(id), locale, p)
                        } else {
                            None
                        },
                        |group, lock| group.child(lock),
                    )
                    .when(pending, |cell| {
                        cell.child(
                            horizontal()
                                .id(("usage-pending", i))
                                .aria_label(locale.text(text::ANALYSIS_RUNNING))
                                .size(ICON_SIZE * p.zoom + INSET * 2.)
                                .flex_shrink_0()
                                .justify_center()
                                .child(Spinner::new().xsmall())
                                .test_support(),
                        )
                    })
                    .when(!pending, |cell| cell.child(action)),
            )
            .map(|row| columns.values(row, i, tree.share(item), value, count, p))
            .tooltip(move |w, cx| path_tooltip(detail.clone(), w, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.focus.focus(window, cx);
                    if let Some(a) = view.analysis_mut() {
                        a.tree_focus = false;
                        if let Some(t) = a.tree_mut() {
                            // A file reply can move another entry under the
                            // pointer between the two presses of a double-click.
                            if event.click_count != 2 || t.selected == Some(item) {
                                t.selected = Some(item);
                            }
                        }
                        cx.notify();
                    }
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(move |view, click: &ClickEvent, w, cx| {
                if click.click_count() == 2
                    && view
                        .active()
                        .analysis()
                        .and_then(Analysis::tree)
                        .is_some_and(|t| t.selected == Some(item))
                {
                    view.analysis_open(item, false, w, cx);
                }
            }))
            .test_support()
            .into_any_element()
    }
}
