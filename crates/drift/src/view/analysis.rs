use super::*;
use crate::{
    listing::analysis::{Analysis, Report},
    listing::{SizeStatus, size_label},
    platform,
};
use drift_core::v1::FolderSize;
use std::ops::Range;

fn total(size: &FolderSize) -> u64 {
    size.subtree.as_ref().map_or(0, |s| s.logical_bytes)
}

fn amount(size: &FolderSize, locale: Locale) -> SharedString {
    let label = size_label(total(size), locale);
    if size.confirmed_totals().is_some() {
        label
    } else {
        format!("{} · {label}", locale.text(text::ANALYSIS_PARTIAL)).into()
    }
}

fn report_label(report: &Report, locale: Locale) -> SharedString {
    match &report.result {
        None => locale.text(text::ANALYSIS_RUNNING).into(),
        Some(Err(error)) => locale.text(folder_error(*error)).into(),
        Some(Ok(folder)) => amount(folder, locale),
    }
}

impl Analysis {
    pub(super) fn address_status(&self, locale: Locale) -> String {
        if self.running() {
            return locale.text(text::ANALYSIS_RUNNING).into();
        }
        if !self.stopped
            && self.error.is_none()
            && let Some(tree) = &self.tree
            && let Some(time) = platform::region::date_time(tree.result.finished_unix_ms)
        {
            return text::analysis_at(locale, time);
        }
        if self.waiting() {
            return locale.text(text::MENU_ANALYZE).into();
        }
        self.status(locale)
    }

    pub(super) fn status(&self, locale: Locale) -> String {
        if self.running() {
            if self.reports.len() > 1 {
                return format!(
                    "{} / {} · {}",
                    (self.completed + 1).min(self.reports.len()),
                    self.reports.len(),
                    text::analysis_visited(locale, self.visited)
                );
            }
            return text::analysis_visited(locale, self.visited);
        }
        if self.stopped {
            return locale.text(text::ANALYSIS_STOPPED).into();
        }
        if self.waiting() {
            return locale.text(text::ANALYSIS_READY).into();
        }
        if let Some(totals) = self.single_result().and_then(|size| size.subtree) {
            return format!(
                "{} · {}",
                text::analysis_files(locale, totals.files),
                text::analysis_folders(locale, totals.folders)
            );
        }
        locale.text(text::ANALYSIS_RESULT).into()
    }
}

impl Explorer {
    pub(crate) fn analysis_title(&self, session: &drift_core::v1::AnalysisSession) -> String {
        let count = session.folders.len();
        let first = session.folders.first();
        if count == 1
            && let Some(path) = first
                .and_then(|f| f.path.as_ref())
                .and_then(platform::decode)
        {
            platform::folder_name(Path::new(&path))
                .to_string_lossy()
                .into_owned()
        } else {
            text::analysis_folders(self.locale, count)
        }
    }

    pub(super) fn analysis_view(
        &self,
        a: &Analysis,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let locale = self.locale;
        let root = a.single_result();
        let tree = a.tree.as_ref();
        let scope = tree.and_then(|t| t.scope.map(|id| t.path(id)));
        let title = if let Some(path) = &scope {
            path.to_string_lossy().into_owned()
        } else if let Some(tree) = tree {
            text::analysis_folders(locale, tree.result.roots.len())
        } else if let [report] = a.reports.as_slice() {
            report.path.to_string_lossy().into_owned()
        } else if a.reports.is_empty() {
            locale.text(text::ANALYSIS_RESULT).into()
        } else {
            text::analysis_folders(locale, a.reports.len())
        };
        let mut heading = horizontal()
            .w_full()
            .min_w_0()
            .gap(GROUP_GAP)
            .child(icon(assets::IconName::ChartPie))
            .child(
                div()
                    .id("analysis-name")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(title.clone())
                    .aria_label(title.clone())
                    .tooltip(move |w, cx| path_tooltip(title.clone(), w, cx)),
            )
            .when_some(root, |row, size| {
                let label = amount(size, locale);
                row.child(
                    div()
                        .id("analysis-total")
                        .flex_none()
                        .aria_label(label.clone())
                        .child(label)
                        .test_support(),
                )
            });
        if a.running() {
            heading = heading.child(Spinner::new().xsmall()).child(
                Button::new("analysis-stop")
                    .ghost()
                    .xsmall()
                    .label(locale.text(text::ANALYSIS_STOP))
                    .on_click(cx.listener(|view, _, _, cx| view.stop_analysis(cx))),
            );
        } else {
            heading = heading.child(
                Button::new("analysis-again")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .label(locale.text(text::ANALYSIS_AGAIN))
                    .on_click(cx.listener(|view, _, _, cx| view.rescan(cx))),
            );
        }
        let mut body = div()
            .id("analysis-panel")
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .p(SECTION_GAP)
            .gap(GROUP_GAP)
            .child(heading);
        if let Some(tree) = tree {
            let up = tree
                .scope
                .is_some_and(|id| id.1 != 0 || tree.result.roots.len() > 1);
            let observed = tree.scope.map_or(tree.result.finished_unix_ms, |id| {
                tree.result.roots[id.0].observed_unix_ms
            });
            let time = platform::region::date_time(observed).unwrap_or_default();
            let folder = tree.selected.or(tree.scope);
            body = body.child(
                horizontal()
                    .w_full()
                    .gap(GROUP_GAP)
                    .secondary_text()
                    .text_color(p.dim)
                    .when(up, |row| {
                        row.child(
                            Button::new("analysis-up")
                                .ghost()
                                .xsmall()
                                .label(locale.text(text::ANALYSIS_UP))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(tree) =
                                        view.analysis_mut().and_then(|a| a.tree.as_mut())
                                    {
                                        tree.up();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(text::analysis_at(locale, time)),
                    )
                    .when_some(folder, |row, id| {
                        let path = tree.path(id);
                        row.child(
                            Button::new("analysis-open")
                                .ghost()
                                .xsmall()
                                .icon(IconName::FolderClosed)
                                .label(locale.text(text::ANALYSIS_OPEN_FOLDER))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.dispatch(Intent::OpenTab(location(&path)), window, cx)
                                })),
                        )
                    }),
            );
        }
        if let Some(error) = a.error {
            body = body.child(
                div()
                    .id("analysis-error")
                    .text_color(p.error)
                    .child(locale.text(error))
                    .test_support(),
            );
        } else if a.stopped {
            body = body.child(
                div()
                    .secondary_text()
                    .text_color(p.dim)
                    .child(locale.text(text::ANALYSIS_STOPPED)),
            );
        } else if let [report] = a.reports.as_slice()
            && let Some(Err(_)) = report.result
        {
            body = body.child(
                div()
                    .id("analysis-error")
                    .text_color(p.error)
                    .child(report_label(report, locale))
                    .test_support(),
            );
        }
        if let Some(message) = root
            .and_then(|s| s.coverage.as_ref())
            .and_then(|c| SizeStatus::from(c).warnings().next())
        {
            body = body.child(
                div()
                    .id("analysis-warning")
                    .secondary_text()
                    .text_color(p.dim)
                    .child(locale.text(message))
                    .test_support(),
            );
        }
        if let Some(tree) = tree {
            let header = |column: Column, end| {
                let order = (tree.sort.column == column).then_some(tree.sort.descending);
                self.sort_cell(column.header(), px(106.) * p.zoom, end, order, p)
                    .when(!end, |cell| cell.flex_1().min_w_0())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(tree) = view.analysis_mut().and_then(|a| a.tree.as_mut()) {
                            tree.toggle_sort(column);
                            cx.notify();
                        }
                    }))
                    .test_support()
            };
            body = body.child(
                Self::header_bar(p)
                    .child(header(Column::Name, false))
                    .child(header(Column::Size, true)),
            );
        }
        let count = if let Some(tree) = tree {
            tree.rows.len()
        } else if a.reports.len() == 1 {
            0
        } else {
            a.reports.len()
        };
        if count > 0 {
            let request = a.request_id;
            let rows = uniform_list(
                ("usage-rows", request),
                count,
                cx.processor(move |view, range: Range<usize>, _, cx| {
                    let Some(a) = view.active().analysis().filter(|a| a.request_id == request)
                    else {
                        return vec![];
                    };
                    range.map(|i| view.usage_row(a, i, p, cx)).collect()
                }),
            )
            .w_full()
            .min_h_0()
            .flex_1();
            body = body.child(rows);
        } else if root.is_some_and(|s| s.confirmed_totals().is_some()) {
            body = body.child(
                div()
                    .secondary_text()
                    .text_color(p.dim)
                    .child(locale.text(text::ANALYSIS_EMPTY)),
            );
        }
        body
    }

    fn usage_row(&self, a: &Analysis, i: usize, p: Palette, cx: &Context<Self>) -> AnyElement {
        let locale = self.locale;
        let row = horizontal()
            .id(("usage-row", i))
            .relative()
            .h(ROW_HEIGHT * p.zoom)
            .w_full()
            .px(INSET)
            .gap(GROUP_GAP)
            .rounded(ROW_RADIUS);
        let mut arrow = div().size(ICON_SIZE * p.zoom).flex_none();
        let mut row = row;
        let (label, detail, value, bytes) = if let Some(tree) = &a.tree {
            let item = tree.rows[i];
            let node = item.node;
            let folder = tree.size(node);
            row = row.pl(INSET + px((item.depth.min(20) * 12) as f32) * p.zoom);
            if item.direct {
                direct_label(folder, locale)
            } else {
                if tree.can_expand(node) {
                    let symbol = if tree.expanded.contains(&node) {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    };
                    arrow = arrow.child(
                        div()
                            .id(("usage-toggle", i))
                            .cursor_pointer()
                            .child(icon(symbol).text_color(p.dim))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(tree) =
                                    view.analysis_mut().and_then(|a| a.tree.as_mut())
                                {
                                    tree.toggle(node);
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            }))
                            .test_support(),
                    );
                }
                row = row
                    .when(tree.selected == Some(node), |r| r.bg(p.selected))
                    .when(tree.selected != Some(node), |r| {
                        r.hover(|s| s.bg(p.states.hover))
                    })
                    .active(|s| s.bg(p.states.pressed))
                    .on_click(cx.listener(move |view, click: &ClickEvent, _, cx| {
                        if let Some(tree) = view.analysis_mut().and_then(|a| a.tree.as_mut()) {
                            if click.click_count() == 2 {
                                tree.narrow(node)
                            } else {
                                tree.selected = Some(node);
                            }
                            cx.notify();
                        }
                    }));
                let path = tree.path(node);
                (
                    platform::folder_name(&path).to_string_lossy().into_owned(),
                    path.to_string_lossy().into_owned(),
                    amount(folder, locale),
                    total(folder),
                )
            }
        } else {
            let report = &a.reports[i];
            let label = if report.result.is_none() && (a.stopped || a.waiting()) {
                "—".into()
            } else {
                report_label(report, locale)
            };
            (
                platform::folder_name(&report.path)
                    .to_string_lossy()
                    .into_owned(),
                report.path.to_string_lossy().into_owned(),
                label,
                0,
            )
        };
        let ratio = a
            .single_result()
            .and_then(|s| s.confirmed_totals())
            .filter(|t| t.logical_bytes > 0)
            .map(|t| (bytes as f32 / t.logical_bytes as f32).min(1.));
        row.aria_label(format!("{label} · {value}"))
            .tooltip(move |w, cx| path_tooltip(detail.clone(), w, cx))
            .child(arrow)
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when_some(ratio, |row, r| {
                row.child(
                    div()
                        .w(px(96.) * p.zoom)
                        .h(px(5.) * p.zoom)
                        .rounded_full()
                        .bg(p.states.hover)
                        .child(div().h_full().rounded_full().bg(p.accent).w(relative(r))),
                )
                .child(
                    div()
                        .w(px(50.) * p.zoom)
                        .secondary_text()
                        .text_right()
                        .text_color(p.dim)
                        .child(format!("{:.1}%", r * 100.)),
                )
            })
            .child(
                div()
                    .w(px(106.) * p.zoom)
                    .truncate()
                    .text_right()
                    .child(value),
            )
            .test_support()
            .into_any_element()
    }
}

fn direct_label(folder: &FolderSize, locale: Locale) -> (String, String, SharedString, u64) {
    let bytes = folder.direct.unwrap().logical_bytes;
    let name = locale.text(text::ANALYSIS_DIRECT).to_owned();
    (name.clone(), name, size_label(bytes, locale), bytes)
}
