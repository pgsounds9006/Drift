use super::*;
use crate::index::manager::Service;
use crate::search::{QueryField, Search};
use drift_core::v1::SearchError;

pub(super) fn visit_time(locale: Locale, started_at: i64) -> String {
    use chrono::{DateTime, Local};
    let at = DateTime::from_timestamp_nanos(started_at).with_timezone(&Local);
    let now = Local::now();
    let elapsed = now - at;
    if elapsed.num_minutes() < 1 {
        locale.text(text::HISTORY_NOW).into()
    } else if elapsed.num_hours() < 1 {
        text::history_minutes(locale, elapsed.num_minutes())
    } else if now.date_naive() == at.date_naive() {
        text::history_hours(locale, elapsed.num_hours())
    } else if now.date_naive().pred_opt() == Some(at.date_naive()) {
        locale.text(text::HISTORY_YESTERDAY).into()
    } else {
        at.format("%Y-%m-%d").to_string()
    }
}

impl Explorer {
    pub(super) fn search_button(
        &self,
        show_keys: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id("search-trigger")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.toolbar_button(keys::Tool::Search, show_keys.then_some(p), cx))
    }

    pub(super) fn search_coverage(&self, cx: &Context<Self>) -> Option<String> {
        let state = cx.try_global::<Service>()?.state();
        if state.paused || !state.loaded {
            return None;
        }
        let mut enabled = 0;
        let mut searched = 0;
        let mut partial = false;
        let mut pending = false;
        let mut scanning = state.collecting();
        for loc in state.locations.iter().filter(|l| l.enabled) {
            enabled += 1;
            if loc.verified() {
                searched += 1;
                pending |= loc.pending();
                for omission in loc.omissions() {
                    use drift_core::v1::IndexOmission;
                    match omission {
                        IndexOmission::Excluded => {}
                        IndexOmission::Scanning => scanning = true,
                        _ => partial = true,
                    }
                }
            }
        }
        if enabled == 0 {
            return None;
        }
        let mut summary = text::search_coverage(self.locale, enabled, searched);
        if scanning || pending || partial {
            summary.push_str("  ·  ");
            summary.push_str(self.locale.text(if scanning {
                text::SEARCH_INDEXING
            } else if partial {
                text::INDEX_PARTIAL
            } else {
                text::INDEX_PENDING
            }));
        }
        Some(summary)
    }

    pub(super) fn query_bar(
        &self,
        field: &QueryField,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let global = self.active().is_query_tab();
        let editing = field.input.read(cx).focus_handle(cx).is_focused(window);
        let bar = if global {
            Self::title_field("query-bar", editing, p, cx)
        } else {
            input_bar("query-bar", editing, p)
                .flex_shrink_0()
                .my(INSET)
                .mr(PANE_INSET)
        };
        let label = if self.is_recent() {
            self.locale.text(text::HISTORY_FILTER)
        } else if global {
            self.locale.text(text::SEARCH_GLOBAL)
        } else {
            self.locale.text(text::SEARCH_FILTER)
        };
        bar.gap(ICON_GAP)
            .child(icon(IconName::Search).text_color(p.dim))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(bar_input(&field.input).id("query").aria_label(label)),
            )
            .when(self.is_recent() && self.recent.has_entries(), |bar| {
                let title = self.locale.text(text::HISTORY_CLEAR);
                bar.child(
                    div()
                        .id("history-clear-slot")
                        .when(self.recent.confirming_clear(), |slot| {
                            slot.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                this.recent.cancel_clear();
                                cx.notify();
                            }))
                        })
                        .child(
                            Button::new("history-clear")
                                .ghost()
                                .xsmall()
                                .icon(gpui_kit::assets::IconName::ListX)
                                .accessibility_label(if self.recent.confirming_clear() {
                                    self.locale.text(text::HISTORY_CONFIRM)
                                } else {
                                    title
                                })
                                .tooltip(title)
                                .when(self.recent.confirming_clear(), |button| {
                                    button.label(self.locale.text(text::HISTORY_CONFIRM))
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.clear_recents(cx))),
                        ),
                )
            })
            .child(
                Button::new("dismiss-query")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip(self.locale.text(text::SEARCH_CLOSE_TOOLTIP))
                    .accessibility_label(if self.is_recent() {
                        self.locale.text(text::SEARCH_CLOSE_TOOLTIP)
                    } else if global {
                        self.locale.text(text::SEARCH_CLOSE)
                    } else {
                        self.locale.text(text::SEARCH_CLOSE_FILTER)
                    })
                    .on_click(cx.listener(|this, _, w, cx| this.dismiss_query(w, cx))),
            )
            .test_support()
    }

    pub(super) fn results(&self, search: &Search, p: Palette, cx: &Context<Self>) -> Div {
        use gpui_kit::assets::IconName;
        let body = div().relative().flex_1().min_h_0().overflow_hidden();
        let session = self.tabs.active_tab().unwrap().search().unwrap();
        let error = session.error();
        let state = cx.try_global::<Service>().map(|s| s.state());
        let setup = state.as_ref().and_then(|state| {
            if state.unavailable.is_some() {
                Some(text::INDEX_ERROR)
            } else if !state.loaded {
                Some(text::SEARCH_LOADING_INDEX)
            } else if state.paused {
                Some(text::INDEX_PAUSED)
            } else if state.locations.is_empty() {
                Some(text::SEARCH_ADD_LOCATIONS)
            } else if !state.locations.iter().any(|loc| loc.verified()) {
                Some(if state.collecting() {
                    text::SEARCH_INDEXING
                } else {
                    text::SEARCH_UNAVAILABLE
                })
            } else {
                None
            }
        });
        let message = match error {
            _ if setup.is_some() => self.locale.text(setup.unwrap()),
            Some(SearchError::UnsupportedQuery) => self.locale.text(text::SEARCH_UNSUPPORTED),
            _ if self.host.search.is_none() => self.locale.text(text::SEARCH_DISABLED),
            Some(SearchError::Unavailable) => self.locale.text(text::SEARCH_UNAVAILABLE),
            Some(SearchError::Disconnected) => self.locale.text(text::SEARCH_DISCONNECTED),
            Some(SearchError::TimedOut) => self.locale.text(text::SEARCH_TIMEOUT),
            Some(_) => self.locale.text(text::SEARCH_INVALID),
            None if session.query.is_empty() => self.locale.text(text::SEARCH_PROMPT),
            None if search.total.is_none() => self.locale.text(text::SEARCH_IN_PROGRESS),
            None if search.total == Some(0) && state.as_ref().is_some_and(|s| s.collecting()) => {
                self.locale.text(text::SEARCH_NO_RESULTS_YET)
            }
            None if search.total == Some(0) => self.locale.text(text::SEARCH_NO_RESULTS),
            None => unreachable!("populated searches render in the shared list"),
        };
        body.mr(PANE_INSET).child(
            div()
                .id("search-message")
                .aria_label(message)
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(SECTION_GAP)
                .px(SECTION_GAP)
                .text_color(p.dim)
                .child(icon(if error.is_some() && setup.is_none() {
                    IconName::TriangleAlert
                } else {
                    IconName::Search
                }))
                .child(message)
                .when(
                    state.is_some()
                        && (setup.is_some() || session.query.is_empty() || search.total == Some(0)),
                    |el| {
                        el.child(
                            Button::new("search-index-settings")
                                .small()
                                .label(self.locale.text(text::SETTINGS_INDEX))
                                .icon(IconName::Database)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_page(Some(InternalPage::Index), window, cx)
                                })),
                        )
                    },
                )
                .when(
                    setup.is_none()
                        && error.is_some_and(|e| e != SearchError::UnsupportedQuery)
                        && self.host.search.is_some(),
                    |el| {
                        el.child(
                            Button::new("retry-search")
                                .ghost()
                                .small()
                                .label(self.locale.text(text::RETRY))
                                .icon(IconName::RefreshCw)
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.dispatch(Intent::Refresh(Empty {}), w, cx)
                                })),
                        )
                    },
                )
                .test_support(),
        )
    }
}
