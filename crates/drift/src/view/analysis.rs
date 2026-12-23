//! The address names the comparison scope. The outline only changes that
//! scope on activation. The status bar owns totals and observation time.
mod table;
use super::*;
use crate::{
    index::analysis::files::Failure,
    listing::{
        SizeStatus,
        analysis::{Analysis, Breakdown, Entry, Metric, Report},
        size_label,
    },
    platform,
};
use drift_core::v1::{AnalysisSession, FolderSize};
use std::{ops::Range, path::PathBuf};

fn amount(size: &FolderSize, locale: Locale) -> SharedString {
    let status = SizeStatus::from(size.coverage.as_ref().unwrap());
    status.label(size.subtree.unwrap().logical_bytes, locale)
}

fn access_lock(size: &FolderSize, locale: Locale, p: Palette) -> Option<impl IntoElement + use<>> {
    let status = SizeStatus::from(size.coverage.as_ref()?);
    let total = size.subtree?;
    if !status.access_denied() || total.files != 0 || total.folders != 0 {
        return None;
    }
    let note = locale.text(text::FOLDER_ACCESS_DENIED);
    Some(
        horizontal()
            .id("usage-lock")
            .aria_label(note)
            .flex_shrink_0()
            .child(
                icon(assets::IconName::LockKeyhole)
                    .size(px(13.) * p.zoom)
                    .text_color(p.dim),
            )
            .tooltip(move |w, cx| Tooltip::new(note).build(w, cx))
            .test_support(),
    )
}

fn report_label(report: &Report, locale: Locale) -> SharedString {
    match &report.result {
        None => locale.text(text::ANALYSIS_RUNNING).into(),
        Some(Err(error)) => locale.text(folder_error(*error)).into(),
        Some(Ok(folder)) => amount(folder, locale),
    }
}

impl Analysis {
    pub(super) fn status(&self, locale: Locale) -> String {
        if let Some(progress) = self.progress() {
            if self.reports().len() > 1 {
                return format!(
                    "{} / {} · {}",
                    (progress.completed + 1).min(self.reports().len()),
                    self.reports().len(),
                    text::analysis_visited(locale, progress.visited)
                );
            }
            return text::analysis_visited(locale, progress.visited);
        }
        if self.stopped() {
            return locale.text(text::ANALYSIS_STOPPED).into();
        }
        if self.waiting() {
            return locale.text(text::ANALYSIS_READY).into();
        }
        if let Some(size) = self.single_result() {
            let totals = size.subtree.unwrap();
            if SizeStatus::from(size.coverage.as_ref().unwrap())
                .amount(totals.logical_bytes)
                .is_some()
            {
                return format!(
                    "{} · {}",
                    text::analysis_files(locale, totals.files),
                    text::analysis_folders(locale, totals.folders)
                );
            }
        }
        locale.text(text::ANALYSIS_RESULT).into()
    }
}

impl Explorer {
    pub(super) fn analysis_target(&self, session: &AnalysisSession) -> (String, Option<PathBuf>) {
        if let [folder] = session.folders.as_slice()
            && let Some(path) = folder.path.as_ref().and_then(platform::decode)
        {
            let path = PathBuf::from(path);
            return (label(&path), Some(path));
        }
        (
            text::analysis_folders(self.locale, session.folders.len()),
            None,
        )
    }

    pub(crate) fn analysis_title(&self, session: &AnalysisSession) -> String {
        self.analysis_target(session).0
    }

    pub(super) fn analysis_address(
        &self,
        a: &Analysis,
        session: &AnalysisSession,
        bar: Stateful<Div>,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tree = a.tree();
        let scope = tree.and_then(|t| t.scope.map(|id| (t, id)));
        let title = if let Some((t, id)) = scope {
            t.path(id).to_string_lossy().into_owned()
        } else {
            self.analysis_target(session)
                .1
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.analysis_title(session))
        };
        let mut path = horizontal()
            .id("path")
            .aria_label(title.clone())
            .flex_1()
            .h_full()
            .gap(INSET)
            .cursor_text()
            .on_click(cx.listener(|this, _, window, cx| this.address.edit(window, cx)));
        // Keep the current segment and at most two clickable ancestors in the
        // field. The tooltip and URI editor still expose the whole address.
        if let Some((tree, id)) = scope
            && let Some(parent) = tree.parent(id)
        {
            for ancestor in [tree.parent(parent), Some(parent)].into_iter().flatten() {
                let name = if ancestor.1 == 0 {
                    tree.path(ancestor).to_string_lossy().into_owned()
                } else {
                    tree.name(ancestor).to_string_lossy().into_owned()
                };
                path = path
                    .child(
                        div()
                            .id(("analysis-crumb", ancestor.1))
                            .min_w_0()
                            .truncate()
                            .px(INSET)
                            .rounded(ROW_RADIUS)
                            .cursor_default()
                            .hover(|s| s.bg(p.states.hover))
                            .active(|s| s.bg(p.states.pressed))
                            .aria_label(name.clone())
                            .child(name)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.analysis_scope(Some(ancestor), false, cx);
                                cx.stop_propagation();
                            }))
                            .test_support(),
                    )
                    .child(
                        icon(IconName::ChevronRight)
                            .size(px(12.) * p.zoom)
                            .text_color(p.dim),
                    );
            }
            path = path
                .child(name_label(p.name_end).child(tree.name(id).to_string_lossy().into_owned()));
        } else {
            path = path.child(name_label(p.name_end).child(title.clone()));
        }
        let path = path
            .child(self.copy_slot(cx))
            .tooltip(move |w, cx| path_tooltip(title.clone(), w, cx))
            .test_support();
        let field = bar
            .group("path-actions")
            .items_center()
            .child(path)
            .test_support();
        let compact =
            tree.is_some() && !self.analysis_tree_fits(window.viewport_size().width, p.zoom);
        horizontal()
            .flex_1()
            .h_full()
            .gap(INSET)
            .when(compact, |row| {
                row.child(
                    Self::control(
                        "analysis-tree-toggle",
                        self.locale.text(text::ANALYSIS_TREE),
                        IconName::PanelLeft,
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(a) = view.analysis_mut() {
                            a.compact_tree = !a.compact_tree;
                            a.tree_focus = a.compact_tree;
                            cx.notify();
                        }
                    })),
                )
            })
            .when(tree.is_some_and(Breakdown::can_go_up), |row| {
                row.child(
                    Self::control(
                        "analysis-up",
                        self.locale.text(text::ANALYSIS_UP),
                        IconName::ChevronUp,
                    )
                    .on_click(cx.listener(|view, _, _, cx| view.analysis_up(cx))),
                )
            })
            .child(field)
            .map(|row| {
                if a.running() {
                    row.child(Spinner::new().xsmall()).child(
                        Button::new("analysis-stop")
                            .ghost()
                            .xsmall()
                            .label(self.locale.text(text::ANALYSIS_STOP))
                            .on_click(cx.listener(|view, _, _, cx| view.stop_analysis(cx))),
                    )
                } else {
                    row.child(
                        Self::control(
                            "analysis-again",
                            self.locale.text(text::ANALYSIS_AGAIN),
                            IconName::RefreshCw,
                        )
                        .on_click(cx.listener(|view, _, _, cx| view.rescan(cx))),
                    )
                }
            })
            .into_any_element()
    }

    pub(super) fn analysis_total(&self, a: &Analysis, p: Palette) -> Option<Div> {
        let size = a.single_result()?;
        let locale = self.locale;
        let label = amount(size, locale);
        let warning = SizeStatus::from(size.coverage.as_ref()?).warnings().next();
        Some(
            horizontal()
                .flex_shrink_0()
                .gap(INSET)
                .child(
                    status_text("analysis-total", label)
                        .text_color(p.ink)
                        .test_support(),
                )
                .when_some(warning, |row, message| {
                    let note = format!(
                        "{} {}",
                        locale.text(message),
                        locale.text(text::ANALYSIS_BASIS)
                    );
                    row.child(
                        div()
                            .id("analysis-warning")
                            .aria_label(note.clone())
                            .child(icon(IconName::Info).size(px(13.) * p.zoom))
                            .tooltip(move |w, cx| Tooltip::new(note.clone()).build(w, cx))
                            .test_support(),
                    )
                }),
        )
    }

    pub(super) fn analysis_time(&self, a: &Analysis) -> Option<impl IntoElement + use<>> {
        let tree = a.tree()?;
        let observed = tree.scope.map_or(tree.result.finished_unix_ms, |id| {
            tree.result.roots[id.0].observed_unix_ms
        });
        Some(
            status_text(
                "analysis-time",
                text::analysis_at(self.locale, platform::region::date_time(observed)?),
            )
            .test_support(),
        )
    }

    pub(super) fn analysis_view(
        &self,
        a: &Analysis,
        p: Palette,
        tree_width: Pixels,
        width: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut panel = horizontal()
            .id("analysis-panel")
            .size_full()
            .items_stretch()
            .test_support();
        let tree = a.tree();
        let tree_only = a.compact_tree && tree.is_some() && tree_width == px(0.);
        if tree.is_some() && (tree_only || tree_width > px(0.)) {
            panel = panel.child(self.analysis_outline(
                a,
                if tree_only { width } else { tree_width },
                p,
                cx,
            ));
        }
        if tree_only {
            return panel;
        }
        let mut content = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .px(PANE_INSET)
            .overflow_hidden();
        let locale = self.locale;
        if a.failed() && tree.is_some() {
            content = content.child(
                status_text("analysis-error", locale.text(text::FOLDER_READ_ERROR))
                    .py(INSET)
                    .text_color(p.error)
                    .test_support(),
            );
        } else if let [report] = a.reports()
            && matches!(report.result, Some(Err(_)))
        {
            content = content.child(
                status_text("analysis-error", report_label(report, locale))
                    .py(INSET)
                    .text_color(p.error)
                    .test_support(),
            );
        }
        if let Some(t) = tree {
            if let Some(error) = t.failure {
                let message = match error {
                    Failure::Changed => locale.text(text::ANALYSIS_DETAIL_CHANGED).to_owned(),
                    Failure::Read(reason) => format!(
                        "{} {}",
                        locale.text(folder_error(reason)),
                        locale.text(text::ANALYSIS_DETAIL_ERROR)
                    ),
                };
                content = content.child(
                    status_text("analysis-detail-warning", message)
                        .py(INSET)
                        .secondary_text()
                        .text_color(p.dim)
                        .test_support(),
                );
            }
            content = content.child(self.usage_table(a, t, width, p, cx));
        } else if a.reports().len() > 1 {
            let request = a.request_id();
            content = content.child(
                uniform_list(
                    ("analysis-reports", request),
                    a.reports().len(),
                    cx.processor(move |view, range: Range<usize>, _, _| {
                        let Some(a) = view
                            .active()
                            .analysis()
                            .filter(|a| a.request_id() == request)
                        else {
                            return vec![];
                        };
                        range
                            .filter_map(|i| {
                                let report = a.reports().get(i)?;
                                let value = if report.result.is_none() && !a.running() {
                                    "—".into()
                                } else {
                                    report_label(report, locale)
                                };
                                let name = report.path.to_string_lossy().into_owned();
                                Some(
                                    horizontal()
                                        .id(("usage-row", i))
                                        .h(ROW_HEIGHT * p.zoom)
                                        .gap(GROUP_GAP)
                                        .px(PANE_INSET)
                                        .child(name_label(p.name_end).flex_1().child(name))
                                        .child(value)
                                        .test_support(),
                                )
                            })
                            .collect()
                    }),
                )
                .size_full(),
            );
        } else if !a.failed() {
            let hint = if a.running() {
                text::ANALYSIS_RUNNING
            } else if a.stopped() {
                text::ANALYSIS_STOPPED
            } else {
                text::ANALYSIS_READY
            };
            content = content.child(
                horizontal()
                    .flex_1()
                    .justify_center()
                    .gap(GROUP_GAP)
                    .text_color(p.dim)
                    .child(div().min_w_0().child(locale.text(hint))),
            );
        }
        panel.child(content)
    }

    fn analysis_outline(
        &self,
        a: &Analysis,
        width: Pixels,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let count = a.tree().unwrap().branches.len();
        let rows = uniform_list(
            ("analysis-branches", self.tabs.active_id()),
            count,
            cx.processor(move |view, range: Range<usize>, _, cx| {
                let Some(a) = view.active().analysis() else {
                    return vec![];
                };
                let Some(tree) = a.tree() else { return vec![] };
                range
                    .filter_map(|i| {
                        let branch = tree.branches.get(i)?;
                        let node = branch.node;
                        let path = tree.path(node);
                        let name = platform::drive_letter(&path)
                            .map(|letter| format!("{}:", char::from(letter)))
                            .unwrap_or_else(|| label(&path));
                        let selected = tree.scope == Some(node);
                        let expandable = tree.can_expand(node);
                        let expanded = expandable && tree.expanded.contains(&node);
                        let reveal = expandable && !expanded;
                        let artwork = view.usage_icon(&path, true, false, p);
                        let marker = sidebar::tree_marker(
                            artwork,
                            expandable.then_some(expanded),
                            reveal,
                            selected && a.tree_focus,
                            p,
                        );
                        let slot = horizontal()
                            .h_full()
                            .w(ICON_SIZE * p.zoom + ICON_GAP * 2.)
                            .flex_shrink_0()
                            .justify_center()
                            .child(marker);
                        let indent = px((branch.depth as f32 * sidebar::TREE_INDENT)
                            .min(f32::from(width) * 0.4));
                        let value = amount(tree.size(node), view.locale);
                        let mut full = format!("{} · {}", path.display(), value);
                        let size = tree.size(node);
                        for warning in SizeStatus::from(size.coverage.as_ref().unwrap()).warnings()
                        {
                            full.push('\n');
                            full.push_str(view.locale.text(warning));
                        }
                        let target = if expandable {
                            slot.id(("usage-toggle", i))
                                .role(Role::Button)
                                .aria_label(if expanded {
                                    text::tree_collapse(view.locale, name.as_str())
                                } else {
                                    text::tree_expand(view.locale, name.as_str())
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(t) =
                                        this.analysis_mut().and_then(Analysis::tree_mut)
                                    {
                                        t.toggle(node);
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                }))
                                .test_support()
                                .into_any_element()
                        } else {
                            slot.into_any_element()
                        };
                        Some(
                            RowFill::resolve(false, selected)
                                .row(p)
                                .id(("analysis-branch", i))
                                .group(TREE_ROW)
                                .role(Role::TreeItem)
                                .aria_selected(selected)
                                .aria_label(name.clone())
                                .when(expandable, |row| row.aria_expanded(expanded))
                                .h(ROW_HEIGHT * p.zoom)
                                .pl(indent)
                                .pr(INSET)
                                .rounded(ROW_RADIUS)
                                .hover(|s| s.bg(p.states.hover))
                                .active(|s| s.bg(p.states.pressed))
                                .child(target)
                                .child(name_label(p.name_end).flex_1().child(name))
                                .children(access_lock(size, view.locale, p))
                                .when(width - indent >= px(184.) * p.zoom, |row| {
                                    row.child(
                                        div()
                                            .pl(INSET)
                                            .secondary_text()
                                            .text_color(p.dim)
                                            .child(value),
                                    )
                                })
                                .tooltip(move |w, cx| path_tooltip(full.clone(), w, cx))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.focus.focus(w, cx);
                                    this.analysis_scope(Some(node), true, cx);
                                }))
                                .test_support(),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&a.tree_scroll)
        .size_full();
        div()
            .id("analysis-tree")
            .role(Role::Tree)
            .aria_label(self.locale.text(text::ANALYSIS_TREE))
            .relative()
            .w(width)
            .flex_shrink_0()
            .h_full()
            .p(PANE_INSET)
            .child(rows)
            .vertical_scrollbar(&a.tree_scroll)
            .test_support()
    }

    fn usage_icon(&self, path: &Path, directory: bool, hidden: bool, p: Palette) -> Div {
        if directory && path.parent().is_none() {
            return div()
                .size(ICON_SIZE * p.zoom)
                .child(icon(IconName::HardDrive).text_color(p.dim));
        }
        self.item_icon(
            path,
            directory,
            Some(hidden),
            Probe::Kind { folder: directory },
            p,
        )
        .0
    }
}
