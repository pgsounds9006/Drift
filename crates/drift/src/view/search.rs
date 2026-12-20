use super::*;
use crate::search::{QueryField, Search, SearchRow};
use drift_core::v1::{SearchAvailability, SearchError};

fn visit_time(locale: Locale, started_at: i64) -> String {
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

pub(super) fn tip(
    locale: Locale,
    state: SearchAvailability,
    hint: &'static str,
    shortcut: String,
) -> Tooltip {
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
            .when(state == SearchAvailability::NotDetected, |el| {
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
}

impl Explorer {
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
        let locale = self.locale;
        let slot = div()
            .id(("search-trigger", self.search_availability as usize))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let hint = self.search_hint();
        let button = keys::toolbar_button(
            "new-search",
            Control::Search,
            IconName::Search,
            self,
            show_keys.then_some(p),
            hint,
            cx,
        );
        let Some(hint) = hint else {
            return slot.child(button);
        };
        let state = self.search_availability;
        let shortcut = self.settings.keyboard.chord(Control::Search);
        // Explain a disabled search immediately. Keep the normal hover grace
        // period so the pointer can travel from the button to the download link.
        slot.when(!matches!(self.notice, Some(Notice::SearchHint)), |el| {
            el.tooltip_show_delay(Duration::ZERO)
                .hoverable_tooltip(move |window, cx| {
                    tip(locale, state, hint, shortcut.clone()).build(window, cx)
                })
        })
        .child(button)
    }

    pub(super) fn query_bar(
        &self,
        bar: Stateful<Div>,
        field: &QueryField,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let global = self.active().search.is_some();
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
                        .when(self.recent.confirm_clear, |slot| {
                            slot.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                this.recent.confirm_clear = false;
                                cx.notify();
                            }))
                        })
                        .child(
                            Button::new("history-clear")
                                .ghost()
                                .xsmall()
                                .icon(gpui_kit::assets::IconName::ListX)
                                .accessibility_label(if self.recent.confirm_clear {
                                    self.locale.text(text::HISTORY_CONFIRM)
                                } else {
                                    title
                                })
                                .tooltip(title)
                                .when(self.recent.confirm_clear, |button| {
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
        let recent = search.recent.is_some();
        let message = match search.error {
            _ if recent && !self.recent.has_entries() => self.locale.text(text::HISTORY_EMPTY),
            _ if !recent && self.host.search.is_none() => self.locale.text(text::SEARCH_DISABLED),
            Some(SearchError::Unavailable) => self.locale.text(text::SEARCH_UNAVAILABLE),
            Some(SearchError::Disconnected) => self.locale.text(text::SEARCH_DISCONNECTED),
            Some(SearchError::TimedOut) => self.locale.text(text::SEARCH_TIMEOUT),
            Some(_) => self.locale.text(text::SEARCH_INVALID),
            None if !recent && search.query.is_empty() => self.locale.text(text::SEARCH_PROMPT),
            None if search.total.is_none() => self.locale.text(text::SEARCH_IN_PROGRESS),
            None if search.total == Some(0) => self.locale.text(text::SEARCH_NO_RESULTS),
            None => {
                let id = self.session.active_tab_id;
                let generation = self.active().displayed_request;
                let scroll = &self.active().scroll;
                let list = uniform_list(
                    ("search-rows", id),
                    search.total.unwrap(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        if this.session.active_tab_id != id
                            || this.active().displayed_request != generation
                        {
                            return Vec::new();
                        }
                        if !recent {
                            this.fetch_pages(range.clone(), cx);
                        }
                        let search = this.active().search.as_ref().unwrap();
                        range
                            .map(|index| match search.hit(index) {
                                Some(hit) => this
                                    .result_row(
                                        index,
                                        hit,
                                        search.selected.contains_key(&index),
                                        p,
                                        cx,
                                    )
                                    .into_any_element(),
                                None => div().h(TWO_LINE_HEIGHT * p.zoom).into_any_element(),
                            })
                            .collect()
                    }),
                )
                .track_scroll(scroll)
                .size_full();
                return body.child(
                    div()
                        .id("results")
                        .size_full()
                        .pr(SCROLLBAR_GUTTER)
                        .child(list)
                        .vertical_scrollbar(scroll)
                        .test_support(),
                );
            }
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
                .child(icon(if recent {
                    IconName::Clock
                } else if search.error.is_some() {
                    IconName::TriangleAlert
                } else {
                    IconName::Search
                }))
                .child(message)
                .when(search.error.is_some() && self.host.search.is_some(), |el| {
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

    fn result_row(
        &self,
        index: usize,
        row: &SearchRow,
        selected: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = self.session.active_tab_id;
        let generation = self.active().displayed_request;
        let hit = &row.item;
        let path = &hit.path;
        let full = path.to_string_lossy().into_owned();
        let visited = self
            .active()
            .search
            .as_ref()
            .and_then(|s| s.recent.as_ref())
            .and_then(|rows| rows.get(index))
            .map(|(_, t)| *t);
        let menu = visited
            .is_none()
            .then(|| self.menu_for(path.clone(), Target::Search(index), cx));
        let target = hit.clone();
        let picked = hit.clone();
        let probe = if row.may_be_placeholder {
            Probe::Search(generation)
        } else {
            Probe::Ordinary
        };
        let (image, availability) = self.item_icon(path, hit.directory, Some(row.hidden), probe, p);
        if let Some(editor) = self.rename_field(path, None) {
            return horizontal()
                .id(("result", index))
                .w_full()
                .h(TWO_LINE_HEIGHT * p.zoom)
                .px(PANE_INSET)
                .gap(ICON_GAP)
                .child(image)
                .child(editor)
                .test_support();
        }
        list_row(p, selected, false)
            .id(("result", index))
            .when(visited.is_none(), |el| {
                Self::file_source(el, cx, move |view| {
                    if view.session.active_tab_id != id
                        || view.active().displayed_request != generation
                    {
                        return None;
                    }
                    view.active().search.as_ref()?.drag_paths(index, &picked)
                })
            })
            .when(hit.directory && visited.is_none(), |el| {
                Self::drop_target(el, path, p.selected, cx)
            })
            .aria_label(full.clone())
            .aria_selected(selected)
            .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
            .h(TWO_LINE_HEIGHT * p.zoom)
            .px(PANE_INSET)
            .gap(ICON_GAP)
            .child(image)
            .child(Caption::Result(index).folder(path, label(path), self, p))
            .when_some(visited, |el, at| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .secondary_text()
                        .text_color(p.dim)
                        .child(visit_time(self.locale, at)),
                )
            })
            .when_some(availability, |el, state| {
                el.child(availability_icon(state, self.locale, p))
            })
            .on_click(cx.listener(move |this, click: &ClickEvent, w, cx| {
                if this.session.active_tab_id != id || this.active().displayed_request != generation
                {
                    return;
                }
                let Some(search) = this.listings.get_mut(&id).and_then(|v| v.search.as_mut())
                else {
                    return;
                };
                if search.hit(index).map(|row| &row.item) != Some(&target) {
                    return;
                }
                let toggle = click.modifiers().control;
                let open = !toggle
                    && click.click_count() == 2
                    && search.selected.get(&index) == Some(&target);
                search.select(index, toggle);
                this.focus.focus(w, cx);
                if open {
                    this.open_result(false, w, cx);
                }
                cx.notify();
            }))
            .when(hit.directory, |el| {
                let folder = path.clone();
                el.on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, w, cx| {
                        if visited.is_some() {
                            this.open_recent_folder(folder.clone(), w, cx);
                        } else {
                            this.dispatch(Intent::OpenTab(location(&folder)), w, cx);
                        }
                    }),
                )
            })
            .when_some(menu, |el, menu| el.on_mouse_down(MouseButton::Right, menu))
            .test_support()
    }
}
