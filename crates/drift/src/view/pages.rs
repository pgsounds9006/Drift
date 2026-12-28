use super::*;
mod appearance;
mod context_menu;
mod index;
mod keyboard;
use gpui_kit::component::{
    Disableable, Selectable,
    button::ButtonGroup,
    menu::{DropdownMenu, PopupMenuItem},
    slider::{Slider, SliderState},
    switch::Switch,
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
    Hint(&'static str),
    Error(&'static str),
    Recording(String),
    BindingProblem(&'a str),
    Preview,
}

const SECTION_TOP: Pixels = px(16.);

fn heading(title: &'static str) -> Div {
    div()
        .mt(scaled(SECTION_TOP))
        .mb(INSET)
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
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
    let label = div().min_w(px(136.)).max_w_full().flex_grow(1.);
    let lines = || div().flex().flex_col().gap(TIGHT_GAP).child(title.clone());
    let label = match note {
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
    };
    horizontal()
        .w_full()
        .flex_wrap()
        .min_h(TWO_LINE_HEIGHT * p.zoom)
        .py(INSET)
        .gap(GROUP_GAP)
        .border_b_1()
        .border_color(p.line)
        .child(label)
        .child(control)
        .into_any_element()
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
        Ok(hint) => Note::Hint(hint),
        Err(error) => Note::Error(error),
    });
    annotated_row(label, note, switch, p)
}

fn slider_row(
    id: &'static str,
    label: &'static str,
    hint: Option<&'static str>,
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

impl Explorer {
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
        // Keep long groups on one line even at the minimum window width.
        let compact = choices.len() > 4;
        ButtonGroup::new(id)
            .small()
            .children(choices.map(|(value, key, label)| {
                Button::new(key)
                    .when(compact, |button| button.px_1())
                    .label(self.locale.text(label))
                    .selected(current == value)
                    .aria_selected(current == value)
                    .on_click(
                        cx.listener(move |this, _, window, cx| change(this, value, window, cx)),
                    )
            }))
    }

    fn choice_row<T: Copy + Eq + 'static, const N: usize>(
        &self,
        (id, title): (&'static str, Message),
        current: T,
        choices: [(T, &'static str, Message); N],
        change: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + Copy + 'static,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let buttons = self.choice_group(id, current, choices, change, cx);
        row(self.locale.text(title), buttons, p)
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
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let content = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(760.) * p.zoom)
            .p(SECTION_GAP)
            .child(
                div()
                    .title_text()
                    .font_weight(FontWeight::SEMIBOLD)
                    .mb(SECTION_GAP)
                    .child(label(page, self.locale).0),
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
            InternalPage::Index => self.index_settings(content, p, cx),
            InternalPage::Files => self.file_list_settings(content, p, cx),
            InternalPage::ContextMenu => self.context_menu_settings(content, p, window, cx),
            InternalPage::Appearance => self.appearance_settings(content, p, window, cx),
            InternalPage::Navigation => self.navigation_settings(content, p, cx),
            InternalPage::Shortcuts => self.keyboard_settings(content, p, window, cx),
            InternalPage::About => self.about_settings(content, p, cx),
            InternalPage::OpenTabs => self.open_tabs_view(content, p, cx),
        };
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
        offer: &drift_core::v1::UpdateManifest,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let busy = self.file_work_pending();
        let title = format!("{}  →  {}", env!("CARGO_PKG_VERSION"), offer.version);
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
        let notes = offer
            .notes
            .iter()
            .find(|n| n.language.eq_ignore_ascii_case(self.locale.tag()))
            .or_else(|| {
                offer
                    .notes
                    .iter()
                    .find(|n| n.language.eq_ignore_ascii_case(local))
            })
            .or_else(|| offer.notes.iter().find(|n| n.language == "en"));
        if let Some(notes) = notes {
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

    fn drag_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let custom = self.settings.values.drag_extra_width.is_some();
        let slider = self.settings.drag_slider();
        let width = slider.read(cx).value().end().round() as u32;
        content
            .child(self.choice_row(
                ("file-drag-area", text::SETTINGS_FILE_DRAG),
                custom,
                [
                    (false, "drag-columns", text::SETTINGS_DRAG_COLUMNS),
                    (true, "drag-custom", text::SETTINGS_DRAG_CUSTOM),
                ],
                move |this, custom, _, cx| {
                    this.change_settings(
                        |prefs| prefs.drag_extra_width = custom.then_some(width),
                        cx,
                    );
                },
                p,
                cx,
            ))
            .when(custom, |content| {
                content.child(slider_row(
                    "drag-extra-width",
                    self.locale.text(text::SETTINGS_DRAG_EXTRA),
                    Some(self.locale.text(text::SETTINGS_DRAG_HINT)),
                    slider,
                    text::settings_pixels(self.locale, width.to_string()),
                    true,
                    p,
                ))
            })
    }

    fn file_list_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let content = content
            .child(first_heading(self.locale.text(text::SETTINGS_FILE_COLUMNS)))
            .child(self.choice_row(
                ("folder-order", text::SETTINGS_FOLDER_ORDER),
                self.settings.values.folders_first,
                [
                    (false, "files-first", text::SETTINGS_FILES_FIRST),
                    (true, "folders-first", text::SETTINGS_FOLDERS_FIRST),
                ],
                |this, folders_first, _, cx| {
                    this.change_settings(|pref| pref.folders_first = folders_first, cx);
                },
                p,
                cx,
            ));
        let columns = self.settings.values.file_columns.unwrap_or_default();
        let content = content
            .children(
                [
                    (
                        Column::Modified,
                        "show-file-modified",
                        text::SETTINGS_SHOW_MODIFIED,
                        !columns.hide_modified,
                    ),
                    (
                        Column::Size,
                        "show-file-size",
                        text::SETTINGS_SHOW_SIZE,
                        !columns.hide_size,
                    ),
                ]
                .map(|(column, id, label, visible)| {
                    switch_row(
                        self.locale.text(label),
                        None,
                        Switch::new(id).checked(visible).on_change(cx.listener(
                            move |view, &show, _, cx| view.show_file_column(column, show, cx),
                        )),
                        p,
                    )
                }),
            )
            .child(row(
                self.locale.text(text::SETTINGS_FILE_NAME_EXTRA_WIDTH),
                self.name_extra_width_setting(cx),
                p,
            ))
            .when(self.active().is_directory(), |content| {
                content.child(row(
                    self.locale.text(text::SETTINGS_CURRENT_WIDTHS),
                    Button::new("auto-file-columns")
                        .small()
                        .label(self.locale.text(text::COLUMN_AUTO_WIDTH))
                        .on_click(cx.listener(|view, _, _, cx| view.auto_column_widths(cx))),
                    p,
                ))
            })
            .child(heading(self.locale.text(text::SETTINGS_DRAG_SELECTION)));
        self.drag_settings(content, p, cx).child(annotated_row(
            self.locale.text(text::SETTINGS_RESET_FILES).into(),
            Some(Note::Hint(self.locale.text(text::SETTINGS_KEEP_WIDTHS))),
            Button::new("reset-files")
                .small()
                .label(self.locale.text(text::SETTINGS_RESTORE_DEFAULTS))
                .on_click(cx.listener(|view, _, _, cx| view.reset_file_list(cx))),
            p,
        ))
    }

    fn navigation_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let content = content.child(first_heading(self.locale.text(text::SETTINGS_TABS)));
        let content = self
            .tab_settings(content, p, cx)
            .child(switch_row(
                self.locale.text(text::SETTINGS_HEADER_RULE),
                None,
                Switch::new("settings-header-rule")
                    .checked(p.design.header_rule)
                    .on_change(cx.listener(|this, &checked, _, cx| {
                        this.set_design(design::HEADER_RULE, u32::from(checked), cx)
                    })),
                p,
            ))
            .child(heading(self.locale.text(text::SETTINGS_ADDRESS_LOCATIONS)))
            .child(switch_row(
                self.locale.text(text::SETTINGS_NAVIGATION_BUTTONS),
                None,
                Switch::new("navigation-buttons")
                    .checked(self.settings.values.show_navigation_buttons)
                    .on_change(cx.listener(|this, &show: &bool, _, cx| {
                        this.change_settings(|prefs| prefs.show_navigation_buttons = show, cx);
                    })),
                p,
            ))
            .child(switch_row(
                self.locale.text(text::SETTINGS_TREE_PATHS),
                None,
                Switch::new("tree-paths")
                    .checked(!self.settings.values.hide_tree_paths)
                    .on_change(cx.listener(|this, &show: &bool, _, cx| {
                        this.change_settings(|prefs| prefs.hide_tree_paths = !show, cx);
                    })),
                p,
            ))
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
        self.option_rows(content, p, cx).child(annotated_row(
            self.locale.text(text::SETTINGS_RESET_NAVIGATION).into(),
            Some(Note::Hint(self.locale.text(text::SETTINGS_KEEP_PANES))),
            Button::new("reset-navigation")
                .small()
                .label(self.locale.text(text::SETTINGS_RESTORE_DEFAULTS))
                .on_click(cx.listener(|view, _, window, cx| view.reset_navigation(window, cx))),
            p,
        ))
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
            Switch::new("pin-in-explorer")
                .checked(self.settings.values.pin_in_system_favorites)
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
            Switch::new("quick-launch")
                .checked(matches!(state, State::On | State::RepairRequired))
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
            Switch::new("launch-shortcut")
                .checked(state == State::On)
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

    fn tab_settings<P: ParentElement>(&self, content: P, p: Palette, cx: &Context<Self>) -> P {
        let values = &self.settings.values;
        content
            .child(row(
                self.locale.text(text::SETTINGS_TAB_NUMBERS),
                Switch::new("tab-numbers")
                    .checked(values.always_show_tab_numbers)
                    .accessibility_label(self.locale.text(text::SETTINGS_TAB_NUMBERS_TOGGLE))
                    .on_change(cx.listener(|this, &checked, _, cx| {
                        this.change_settings(|pref| pref.always_show_tab_numbers = checked, cx);
                    })),
                p,
            ))
            .child(switch_row(
                self.locale.text(text::SETTINGS_CLOSE_BUTTONS),
                None,
                Switch::new("close-buttons")
                    .checked(values.always_show_close_buttons)
                    .on_change(cx.listener(|this, &checked, _, cx| {
                        this.change_settings(|pref| pref.always_show_close_buttons = checked, cx);
                    })),
                p,
            ))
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
