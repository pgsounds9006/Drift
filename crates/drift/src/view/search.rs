use super::*;
use crate::search::{QueryField, Search};
use drift_core::v1::{SearchAvailability, SearchError};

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

const DOWNLOAD: &str = "https://www.voidtools.com/downloads/";

impl Explorer {
    pub(super) fn search_tip(&self) -> Option<impl Fn() -> Tooltip + use<>> {
        let hint = self.search_hint()?;
        let locale = self.locale;
        let download = self.search_availability == SearchAvailability::NotDetected;
        let shortcut = self.settings.keyboard.chord(Control::Search);
        Some(move || {
            let shortcut = shortcut.clone();
            Tooltip::element(move |_, cx| {
                let dim = cx.theme().muted_foreground;
                div()
                    .id("search-hint")
                    .occlude()
                    .aria_label(hint)
                    .flex()
                    .flex_col()
                    .w(px(246.))
                    .py(PANE_INSET)
                    .gap(INSET)
                    .secondary_text()
                    .child(
                        horizontal()
                            .justify_between()
                            .gap(GROUP_GAP)
                            .child(
                                div()
                                    .min_w_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(locale.text(text::SEARCH_GLOBAL)),
                            )
                            .child(div().text_color(dim).child(shortcut.clone())),
                    )
                    .child(div().text_color(dim).child(hint))
                    .when(download, |el| {
                        el.child(
                            horizontal()
                                .id("everything-download")
                                .role(Role::Link)
                                .aria_label(locale.text(text::SEARCH_DOWNLOAD))
                                .cursor_pointer()
                                .hover(|style| style.underline())
                                .on_click(|_, _, cx| cx.open_url(DOWNLOAD))
                                .gap(INSET)
                                .child(div().min_w_0().child(locale.text(text::SEARCH_DOWNLOAD)))
                                .child("↗")
                                .test_support(),
                        )
                    })
                    .test_support()
            })
        })
    }

    pub(super) fn search_hint(&self) -> Option<&'static str> {
        match self.search_availability {
            SearchAvailability::Ready => None,
            SearchAvailability::Stopped => Some(self.locale.text(text::SEARCH_STOPPED)),
            SearchAvailability::NotDetected => Some(self.locale.text(text::SEARCH_NOT_INSTALLED)),
            SearchAvailability::Unresponsive => Some(self.locale.text(text::SEARCH_UNRESPONSIVE)),
            SearchAvailability::Disabled => Some(self.locale.text(text::SEARCH_DISABLED)),
            SearchAvailability::Unspecified => Some(self.locale.text(text::SEARCH_CHECKING)),
        }
    }

    pub(super) fn search_button(
        &self,
        show_keys: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let slot = div()
            .id(("search-trigger", self.search_availability as usize))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let button = self.toolbar_button(keys::Tool::Search, show_keys.then_some(p), cx);
        let Some(tip) = self.search_tip() else {
            return slot.child(button);
        };
        // Explain a disabled search immediately. Keep the normal hover grace
        // period so the pointer can travel from the button to the download link.
        slot.when(
            !matches!(self.feedback.notice(), Some(Notice::SearchHint)),
            |el| {
                el.tooltip_show_delay(Duration::ZERO)
                    .hoverable_tooltip(move |window, cx| tip().build(window, cx))
            },
        )
        .child(button)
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
        let message = match error {
            _ if self.host.search.is_none() => self.locale.text(text::SEARCH_DISABLED),
            Some(SearchError::Unavailable) => self.locale.text(text::SEARCH_UNAVAILABLE),
            Some(SearchError::Disconnected) => self.locale.text(text::SEARCH_DISCONNECTED),
            Some(SearchError::TimedOut) => self.locale.text(text::SEARCH_TIMEOUT),
            Some(_) => self.locale.text(text::SEARCH_INVALID),
            None if session.query.is_empty() => self.locale.text(text::SEARCH_PROMPT),
            None if search.total.is_none() => self.locale.text(text::SEARCH_IN_PROGRESS),
            None if search.total == Some(0) => self.locale.text(text::SEARCH_NO_RESULTS),
            None => unreachable!("populated searches render in the shared list"),
        };
        body.mr(PANE_INSET).child(
            div()
                .id("search-message")
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(SECTION_GAP)
                .px(SECTION_GAP)
                .text_color(p.dim)
                .child(icon(if error.is_some() {
                    IconName::TriangleAlert
                } else {
                    IconName::Search
                }))
                .child(message)
                .when(error.is_some() && self.host.search.is_some(), |el| {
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
                })
                .test_support(),
        )
    }
}
