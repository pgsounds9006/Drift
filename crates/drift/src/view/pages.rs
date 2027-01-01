use super::*;
mod appearance;
mod choices;
use choices::Layout;
mod context_menu;
mod files;
mod index;
use crate::settings::preferences::{self, Preference};
use crate::view::controls::Switch;
mod keyboard;
use gpui_kit::component::{
    Disableable, Selectable,
    button::ButtonGroup,
    menu::{DropdownMenu, PopupMenuItem},
    slider::{Slider, SliderState},
};

// Stable URI names and the visible settings navigation evolve independently.
pub(super) const CATEGORIES: [InternalPage; 8] = [
    InternalPage::Settings,
    InternalPage::Files,
    InternalPage::ContextMenu,
    InternalPage::Navigation,
    InternalPage::Index,
    InternalPage::Appearance,
    InternalPage::Shortcuts,
    InternalPage::About,
];

pub(crate) fn category_index(page: InternalPage) -> Option<usize> {
    CATEGORIES.iter().position(|&item| item == page)
}

pub(super) fn label(
    page: InternalPage,
    locale: Locale,
) -> (&'static str, gpui_kit::assets::IconName) {
    use gpui_kit::assets::IconName;
    let (label, icon) = match page {
        InternalPage::Settings => (text::SETTINGS_GENERAL, IconName::Settings2),
        InternalPage::Index => (text::SETTINGS_INDEX, IconName::Database),
        InternalPage::Files => (text::SETTINGS_FILES, IconName::List),
        InternalPage::ContextMenu => (text::SETTINGS_CONTEXT_MENU, IconName::MouseRight),
        InternalPage::Appearance => (text::SETTINGS_APPEARANCE, IconName::Palette),
        InternalPage::Navigation => (text::SETTINGS_NAVIGATION, IconName::PanelLeft),
        InternalPage::Shortcuts => (text::SETTINGS_SHORTCUTS, IconName::BookOpen),
        InternalPage::OpenTabs => (text::TABS_OPEN, IconName::PanelLeft),
        InternalPage::About => (text::SETTINGS_ABOUT, IconName::Info),
    };
    (locale.text(label), icon)
}

// Most settings need only a label. Keep explanatory text and recording
// feedback in the label column, outside the control's hit target.
enum Note<'a> {
    Hint(SharedString),
    Error(&'static str),
    Recording(String),
    BindingProblem(&'a str),
    Preview,
}

const SECTION_TOP: Pixels = px(20.);

fn heading(title: impl Into<SharedString>) -> Div {
    div()
        .mt(scaled(SECTION_TOP))
        .mb(INSET)
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.into())
}

// A page title already supplies the separation above its first heading.
fn first_heading(title: &'static str) -> Div {
    heading(title).mt(GROUP_GAP)
}

fn row(title: impl Into<SharedString>, control: impl IntoElement, p: Palette) -> AnyElement {
    annotated_row(title.into(), None, control, p)
}

fn annotated_row(
    title: SharedString,
    note: Option<Note<'_>>,
    control: impl IntoElement,
    p: Palette,
) -> AnyElement {
    let label = setting_label(title, note, p);
    setting_row(p)
        .flex_wrap()
        .child(label)
        .child(control)
        .into_any_element()
}

fn setting_label(title: SharedString, note: Option<Note<'_>>, p: Palette) -> Div {
    let label = div()
        .min_w_0()
        .max_w_full()
        .flex_grow(1.)
        .when(note.is_some(), |label| label.flex_basis(px(172.) * p.zoom));
    let lines = || div().flex().flex_col().gap(TIGHT_GAP).child(title.clone());
    match note {
        None => label.child(title),
        Some(Note::Preview) => label.child(div().text_color(p.dim).child(title)),
        Some(Note::Hint(hint)) => {
            label.child(lines().child(div().secondary_text().text_color(p.dim).child(hint)))
        }
        Some(Note::Error(error)) => {
            label.child(lines().child(div().secondary_text().text_color(p.error).child(error)))
        }
        Some(Note::Recording(chord)) => {
            label.child(lines().child(div().text_color(p.dim).child(chord)))
        }
        Some(Note::BindingProblem(problem)) => {
            label.child(lines().child(keyboard::binding_problem(problem, p)))
        }
    }
}

// A leading rule separates each item from its heading or previous sibling.
// The last item needs no special case when the list changes.
fn setting_item(body: Div, p: Palette) -> Div {
    body.border_t_1().border_color(p.line)
}

fn setting_row(p: Palette) -> Div {
    setting_item(horizontal(), p)
        .w_full()
        .min_h(TWO_LINE_HEIGHT * p.zoom)
        .py(INSET)
        .gap(GROUP_GAP)
}

fn switch_row(
    label: impl Into<SharedString>,
    hint: Option<Result<&'static str, &'static str>>,
    switch: Switch,
    p: Palette,
) -> AnyElement {
    let label = label.into();
    let switch = switch.accessibility_label(label.clone());
    let note = hint.map(|hint| match hint {
        Ok(hint) => Note::Hint(hint.into()),
        Err(error) => Note::Error(error),
    });
    toggle_row(label, note, switch, p)
}

fn toggle_row(
    label: SharedString,
    note: Option<Note<'_>>,
    switch: Switch,
    p: Palette,
) -> AnyElement {
    setting_row(p)
        .child(setting_label(label, note, p).flex_1())
        .child(switch)
        .into_any_element()
}

fn slider_row(
    id: &'static str,
    label: &'static str,
    hint: Option<SharedString>,
    state: &Entity<SliderState>,
    value: String,
    enabled: bool,
    p: Palette,
) -> AnyElement {
    let control = horizontal()
        .w(px(208.))
        .max_w_full()
        .gap(GROUP_GAP)
        .flex_shrink_0()
        .when(!enabled, |el| el.opacity(0.5))
        .child(
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .child(
                    Slider::new(state)
                        .accessibility_label(label)
                        .bg(p.ink)
                        .text_color(p.paper)
                        .disabled(!enabled),
                )
                .test_support(),
        )
        .child(
            div()
                .min_w(px(52.))
                .text_right()
                .text_color(p.dim)
                .child(value),
        );
    annotated_row(label.into(), hint.map(Note::Hint), control, p)
}

fn reset_button(id: &'static str, title: &'static str) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .icon(gpui_kit::assets::IconName::Undo2)
        .label(title)
}

impl Explorer {
    fn preference_switch(&self, setting: Preference<bool>, cx: &Context<Self>) -> Switch {
        Switch::new(setting.id, (setting.read)(&self.settings.values))
            .accessibility_label(self.locale.text(setting.title))
            .on_change(cx.listener(move |this, &show, _, cx| {
                this.change_settings(|prefs| (setting.write)(prefs, show), cx);
            }))
    }

    fn page_reset(
        &self,
        page: InternalPage,
        layout: Layout<'_>,
        cx: &Context<Self>,
    ) -> Option<Button> {
        let locale = self.locale;
        let page_title = label(page, locale).0;
        let reset = |id, message| {
            let title = locale.text(message);
            let width = label_width(layout.window, page_title.into(), px(22.))
                + label_width(layout.window, title.into(), px(14.))
                + px(56.) * layout.p.zoom;
            Button::new(id)
                .small()
                .ghost()
                .icon(gpui_kit::assets::IconName::Undo2)
                .accessibility_label(title)
                .when(width <= layout.width, |button| button.label(title))
        };
        Some(match page {
            InternalPage::Files => reset("reset-files", text::SETTINGS_RESET_FILES)
                .tooltip(locale.text(text::SETTINGS_KEEP_WIDTHS))
                .on_click(cx.listener(|view, _, _, cx| view.reset_file_list(cx))),
            InternalPage::Navigation => reset("reset-navigation", text::SETTINGS_RESET_NAVIGATION)
                .tooltip(locale.text(text::SETTINGS_KEEP_PANES))
                .on_click(cx.listener(|view, _, window, cx| view.reset_navigation(window, cx))),
            InternalPage::Appearance => reset("reset-display", text::SETTINGS_RESET_DISPLAY)
                .tooltip(locale.text(text::SETTINGS_KEEP_DESIGN))
                .on_click(cx.listener(|view, _, window, cx| view.reset_display(window, cx))),
            _ => return None,
        })
    }

    fn command_search(
        &self,
        id: &'static str,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(Stateful<Div>, String)> {
        let search = self.settings.command_search.as_ref()?;
        let input = search.input.read(cx);
        let bar = input_bar(
            "command-search-bar",
            input.focus_handle(cx).is_focused(window),
            p,
        )
        .min_w(px(164.))
        .flex_1()
        .child(icon(IconName::Search).text_color(p.dim))
        .child(
            bar_input(&search.input)
                .id(id)
                .aria_label(self.locale.text(search.label)),
        );
        Some((bar, input.value().trim().to_lowercase()))
    }

    // Use the same connected segments and single shared edge for inline
    // choices and section tabs. Bind the handler to its displayed value.
    fn choice_group<T: Copy + Eq + 'static>(
        &self,
        id: &'static str,
        current: T,
        choices: impl IntoIterator<Item = (T, &'static str, Message), IntoIter: ExactSizeIterator>,
        change: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + Copy + 'static,
        cx: &Context<Self>,
    ) -> ButtonGroup {
        let choices = choices.into_iter();
        let compact = choices.len() > 4;
        choices::segments(
            id,
            compact,
            current,
            choices.map(|(value, key, label)| (value, key, self.locale.text(label))),
            change,
            cx,
        )
    }

    // Only read existing state here. A dormant tab starts loading on activation.
    fn open_tabs_view<P: ParentElement>(&self, content: P, p: Palette, cx: &Context<Self>) -> P {
        let copy_label = self.locale.text(text::TABS_COPY_ADDRESS);
        content.children(self.tabs.ordered().iter().map(|tab| {
            let id = tab.id;
            let title = tab
                .location()
                .and_then(crate::filesystem::path)
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.context_title(tab));
            let label = if tab.analysis().is_some() {
                format!("{} · {title}", self.locale.text(text::MENU_ANALYZE))
            } else {
                title
            };
            horizontal()
                .w_full()
                .gap(INSET)
                .child(
                    RowFill::resolve(self.tabs.active_id() == id, false)
                        .row(p)
                        .id(("open-tab", id))
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .flex_1()
                        .min_w_0()
                        .px(PANE_INSET)
                        .h(ROW_HEIGHT * p.zoom)
                        .rounded(ROW_RADIUS)
                        .hover(|row| row.bg(p.states.hover))
                        .active(|row| row.bg(p.states.pressed))
                        .child(div().truncate().child(label))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.dispatch(Intent::ActivateTab(id), window, cx);
                        }))
                        .test_support(),
                )
                .child(
                    Button::new(("copy-tab", id))
                        .small()
                        .ghost()
                        .icon(IconName::Copy)
                        .tooltip(copy_label)
                        .accessibility_label(copy_label)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let uri = view.tab_address(id).to_string();
                            view.copy_text(crate::filesystem::ClipboardText::Text(&uri), cx);
                        })),
                )
        }))
    }

    pub(super) fn page_view(
        &self,
        page: InternalPage,
        available: Pixels,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let max_width = px(848.) * p.zoom;
        let inset = if available >= px(640.) * p.zoom {
            px(22.) * p.zoom
        } else {
            SECTION_GAP
        };
        let layout = Layout {
            window,
            width: available.min(max_width) - inset * 2.,
            p,
            locale: self.locale,
        };
        let content = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(max_width)
            .px(inset)
            .py(SECTION_GAP)
            .child(
                horizontal()
                    .flex_wrap()
                    .justify_between()
                    .gap(INSET)
                    .mb(SECTION_GAP)
                    .child(
                        div()
                            .title_text()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label(page, self.locale).0),
                    )
                    .children(self.page_reset(page, layout, cx)),
            )
            .when_some(
                self.settings
                    .warning
                    .filter(|_| page != InternalPage::OpenTabs),
                |body, message| {
                    body.child(
                        div()
                            .text_color(p.error)
                            .mb(GROUP_GAP)
                            .child(self.locale.text(message)),
                    )
                },
            );

        // Sections may append children, but cannot restyle or replace the
        // page, its title or the settings warning.
        let content = match page {
            InternalPage::Settings => self.general_settings(content, p, cx),
            InternalPage::Index => self.index_settings(content, layout, cx),
            InternalPage::Files => self.file_list_settings(content, layout, cx),
            InternalPage::ContextMenu => self.context_menu_settings(content, p, window, cx),
            InternalPage::Appearance => self.appearance_settings(content, layout, cx),
            InternalPage::Navigation => self.navigation_settings(content, layout, cx),
            InternalPage::Shortcuts => self.keyboard_settings(content, p, window, cx),
            InternalPage::About => self.about_settings(content, p, cx),
            InternalPage::OpenTabs => self.open_tabs_view(content, p, cx),
        };
        if page == InternalPage::Index {
            let scroll = &self.settings.index_page.scroll;
            return div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(
                    div()
                        .id(("page", page as usize))
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .child(content),
                )
                .vertical_scrollbar(scroll)
                .into_any_element();
        }
        let pane = div().flex_1().min_w_0().h_full().child(content);
        pane.overflow_y_scrollbar()
            .id(("page", page as usize))
            .into_any_element()
    }

    fn about_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        content
            .child(row(
                self.locale.text(text::SETTINGS_VERSION),
                env!("CARGO_PKG_VERSION"),
                p,
            ))
            .child(annotated_row(
                self.locale.text(text::SETTINGS_FILE_LOG).into(),
                Some(Note::Hint(
                    self.locale.text(text::SETTINGS_FILE_LOG_HINT).into(),
                )),
                Button::new("copy-file-log")
                    .small()
                    .label(self.locale.text(text::FILE_LOG_COPY))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_file_log(cx))),
                p,
            ))
            .when_some(
                crate::settings::update::Updates::visible(cx),
                |body, updates| {
                    use crate::settings::update::State;
                    let (status, label) = match &updates.state {
                        State::Idle => (String::new(), self.locale.text(text::UPDATE_CHECK)),
                        State::Checking => {
                            return body.child(row(
                                self.locale.text(text::UPDATE_TITLE),
                                self.locale.text(text::UPDATE_CHECKING),
                                p,
                            ));
                        }
                        State::Ready(offer) => return self.update_details(body, offer, p, cx),
                        State::Message(message) => (
                            self.locale.text(*message).to_owned(),
                            self.locale.text(text::UPDATE_RETRY),
                        ),
                    };
                    body.child(row(
                        self.locale.text(text::UPDATE_TITLE),
                        horizontal().flex_wrap().gap(GROUP_GAP).child(status).child(
                            Button::new("check-update")
                                .small()
                                .label(label)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    crate::settings::update::Updates::check(cx)
                                })),
                        ),
                        p,
                    ))
                },
            )
            .child(row(
                self.locale.text(text::SETTINGS_LICENSE),
                env!("CARGO_PKG_LICENSE"),
                p,
            ))
    }

    fn update_details<P: ParentElement>(
        &self,
        mut body: P,
        offer: &drift_update::Changelog,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let busy = self.file_work_pending();
        let title = format!("{}  →  {}", env!("CARGO_PKG_VERSION"), offer.latest.version);
        body = body
            .child(row(
                title,
                update_button("install-update", self.locale.text(text::UPDATE_NOW), p, cx)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.file_work_pending() {
                            crate::settings::update::Updates::install_now(cx)
                        }
                    })),
                p,
            ))
            .child(
                div()
                    .secondary_text()
                    .text_color(p.dim)
                    .py(INSET)
                    .child(self.locale.text(if busy {
                        text::UPDATE_BUSY
                    } else {
                        text::UPDATE_EXIT
                    })),
            );
        let local = self.locale.tag().split('-').next().unwrap_or("en");
        for release in std::iter::once(&offer.latest).chain(&offer.earlier) {
            let Some(notes) = [self.locale.tag(), local, "en"]
                .into_iter()
                .find_map(|lang| {
                    release
                        .notes
                        .iter()
                        .find(|n| n.language.eq_ignore_ascii_case(lang))
                })
            else {
                continue;
            };
            if !offer.earlier.is_empty() {
                body = body.child(
                    heading(release.version.clone())
                        .id(format!("update-version-{}", release.version))
                        .test_support(),
                );
            }
            for (label, items) in [
                (text::UPDATE_FEATURES, &notes.features),
                (text::UPDATE_IMPROVEMENTS, &notes.improvements),
                (text::UPDATE_FIXES, &notes.fixes),
            ] {
                if items.is_empty() {
                    continue;
                }
                body = body.child(
                    div()
                        .mt(GROUP_GAP)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.locale.text(label)),
                );
                for line in items {
                    body = body.child(div().py(TIGHT_GAP).child(format!("•  {line}")));
                }
            }
        }
        body
    }

    fn navigation_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        layout: Layout<'_>,
        cx: &Context<Self>,
    ) -> P {
        let p = layout.p;
        let content = content.child(first_heading(self.locale.text(text::SETTINGS_TABS)));
        let content = content
            .children(preferences::TABS.map(|(setting, label)| {
                toggle_row(
                    self.locale.text(label).into(),
                    None,
                    self.preference_switch(setting, cx),
                    p,
                )
            }))
            .child(switch_row(
                self.locale.text(text::SETTINGS_HEADER_RULE),
                None,
                Switch::new("settings-header-rule", p.design.header_rule).on_change(cx.listener(
                    |this, &checked, _, cx| {
                        this.set_design(design::HEADER_RULE, u32::from(checked), cx)
                    },
                )),
                p,
            ));
        let content = self
            .backdrop_settings(content, layout, cx)
            .child(heading(self.locale.text(text::SETTINGS_ADDRESS_LOCATIONS)))
            .children(preferences::NAVIGATION.map(|setting| {
                toggle_row(
                    self.locale.text(setting.title).into(),
                    None,
                    self.preference_switch(setting, cx),
                    p,
                )
            }))
            .child(row(
                self.locale.text(text::SETTINGS_PANE_WIDTHS),
                Button::new("reset-panes")
                    .small()
                    .label(self.locale.text(text::SETTINGS_RESTORE_DEFAULTS))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panes = PaneWidths::default();
                        this.notify(Notice::Message(text::SETTINGS_PANES_RESTORED), cx);
                    })),
                p,
            ))
            .child(heading(self.locale.text(text::SETTINGS_DRIVES)));
        self.option_rows(content, layout, cx)
    }

    fn general_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let general = content
            .child(self.language_setting(p, cx))
            .child(heading(self.locale.text(text::SETTINGS_WINDOWS_LAUNCH)))
            .child(self.quick_setting(p, cx))
            .when(!drift_launch::packaged(), |body| {
                body.child(self.launch_setting(p, cx))
            })
            .child(heading(self.locale.text(text::SETTINGS_WINDOWS_EXPLORER)));
        #[cfg(feature = "onboarding")]
        let general = general.child(row(
            self.locale.text(text::FAVORITES_TITLE),
            Button::new("import-favorites")
                .small()
                .label(self.locale.text(text::FAVORITES_IMPORT))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(crate::onboarding::Import))),
            p,
        ));
        general.child(switch_row(
            self.locale.text(text::FAVORITES_PIN),
            Some(Ok(self.locale.text(text::FAVORITES_PIN_HINT))),
            Switch::new(
                "pin-in-explorer",
                self.settings.values.pin_in_system_favorites,
            )
            .on_change(cx.listener(|this, &checked, _, cx| {
                this.change_settings(|pref| pref.pin_in_system_favorites = checked, cx);
            })),
            p,
        ))
    }

    fn quick_setting(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        use drift_core::v1::RegistrationState as State;
        let settings = &self.settings;
        let state = settings.quick.state();
        let hint = match state {
            _ if settings.quick_busy => self.locale.text(text::QUICK_CHECKING),
            _ if settings.quick_error => self.locale.text(text::QUICK_ERROR),
            State::Unavailable => self.locale.text(text::SETTINGS_INSTALLED_ONLY),
            State::Conflict => self.locale.text(text::QUICK_CONFLICT),
            State::RepairRequired => self.locale.text(text::QUICK_REPAIR),
            State::On if settings.launch_requires_quick && settings.launch.state() == State::On => {
                self.locale.text(text::QUICK_SHORTCUT_DEPENDENCY)
            }
            State::On | State::Off => self.locale.text(text::QUICK_HINT),
        };
        switch_row(
            self.locale.text(text::QUICK_TITLE),
            Some(if settings.quick_error {
                Err(hint)
            } else {
                Ok(hint)
            }),
            Switch::new(
                "quick-launch",
                matches!(state, State::On | State::RepairRequired),
            )
            .disabled(
                settings.quick_busy
                    || settings.launch_busy
                    || matches!(state, State::Unavailable | State::Conflict),
            )
            .on_change(
                cx.listener(|this, &enabled, _, cx| this.configure_quick(Some(enabled), cx)),
            ),
            p,
        )
    }

    fn launch_setting(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        use crate::platform::launch::ShortcutStatus;
        use drift_core::v1::RegistrationState as State;
        let settings = &self.settings;
        let state = settings.launch.state();
        let status = crate::lifetime::tray(cx)
            .map(|tray| tray.shortcut_status())
            .unwrap_or_default();
        let failed = state == State::On && status == ShortcutStatus::Failed;
        let hint = match state {
            _ if settings.launch_busy => self.locale.text(text::LAUNCH_CHECKING),
            _ if settings.launch_error => self.locale.text(text::LAUNCH_ERROR),
            State::Unavailable => self.locale.text(text::SETTINGS_INSTALLED_ONLY),
            State::Conflict => self.locale.text(text::LAUNCH_CONFLICT),
            State::RepairRequired => self.locale.text(text::LAUNCH_REPAIR),
            State::On if failed => self.locale.text(text::LAUNCH_SHORTCUT_FAILED),
            State::On if status == ShortcutStatus::Listening => {
                self.locale.text(text::LAUNCH_FROM_TRAY)
            }
            State::On | State::Off if settings.launch_requires_quick => {
                self.locale.text(text::LAUNCH_REQUIRES_QUICK)
            }
            State::On | State::Off => self.locale.text(text::LAUNCH_HINT),
        };
        let keys = &settings.launch.label;
        let label = if keys.is_empty() {
            self.locale.text(text::LAUNCH_TITLE).to_owned()
        } else {
            text::launch_with_keys(self.locale, keys.as_str())
        };
        switch_row(
            label,
            Some(if settings.launch_error || failed {
                Err(hint)
            } else {
                Ok(hint)
            }),
            Switch::new("launch-shortcut", state == State::On)
                .disabled(
                    settings.launch_busy
                        || settings.quick_busy
                        || settings.launch_error
                        || (state == State::Off
                            && settings.launch_requires_quick
                            && settings.quick.state() != State::On)
                        || !matches!(state, State::Off | State::On),
                )
                .on_change(
                    cx.listener(|this, &enabled, _, cx| this.configure_launch(Some(enabled), cx)),
                ),
            p,
        )
    }

    fn language_setting(&self, p: Palette, cx: &Context<Self>) -> AnyElement {
        let locale = self.locale;
        let current = &self.settings.values.ui_language;
        let system = locale.text(text::LANGUAGE_SYSTEM);
        let language = if current.is_empty() {
            system
        } else {
            locale.text(text::LANGUAGE_NAME)
        };
        let view = cx.weak_entity();
        let current = if current.is_empty() { "" } else { locale.tag() };
        let control = Button::new("ui-language")
            .small()
            .label(language)
            .accessibility_label(text::language_selection(locale, language))
            .icon(IconName::ChevronDown)
            .dropdown_menu(move |mut menu, window, cx| {
                crate::platform::redraw_on_change(&cx.entity(), window, cx);
                let options = std::iter::once(("", system)).chain(
                    Locale::all().map(|locale| (locale.tag(), locale.text(text::LANGUAGE_NAME))),
                );
                for (tag, name) in options {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(current == tag).on_click(
                        move |_, window, cx| {
                            let _ =
                                view.update(cx, |this, cx| this.change_language(tag, window, cx));
                        },
                    ));
                }
                menu
            });
        row(locale.text(text::SETTINGS_LANGUAGE), control, p)
    }
}

#[cfg(test)]
mod tests {
    use super::{CATEGORIES, Locale, label};
    use crate::icons::AppAssets;
    use gpui_kit::AssetSource;

    #[test]
    fn settings_category_icons_are_in_the_application_bundle() {
        let missing: Vec<_> = CATEGORIES
            .iter()
            .map(|&page| label(page, Locale::english()).1.path())
            .filter(|path| !matches!(AppAssets.load(path), Ok(Some(_))))
            .collect();
        assert!(missing.is_empty(), "missing settings icons: {missing:?}");
    }
}
