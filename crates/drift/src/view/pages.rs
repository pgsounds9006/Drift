use super::*;
mod appearance;
use gpui_kit::component::{
    Disableable, Selectable,
    button::ButtonGroup,
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
};

// Stable URI names and the visible settings navigation evolve independently.
pub(super) const CATEGORIES: [InternalUri; 5] = [
    InternalUri::Settings,
    InternalUri::Appearance,
    InternalUri::Tabs,
    InternalUri::Shortcuts,
    InternalUri::About,
];

pub(crate) fn category_index(page: InternalUri) -> Option<usize> {
    CATEGORIES.iter().position(|&item| item == page)
}

pub(super) fn label(page: InternalUri, locale: Locale) -> (&'static str, IconName) {
    let (label, icon) = match page {
        InternalUri::Settings => (text::SETTINGS_GENERAL, IconName::Settings2),
        InternalUri::Appearance => (text::SETTINGS_APPEARANCE, IconName::Palette),
        InternalUri::Tabs => (text::SETTINGS_TABS, IconName::PanelLeft),
        InternalUri::Shortcuts => (text::SETTINGS_SHORTCUTS, IconName::BookOpen),
        InternalUri::History => (text::SETTINGS_HISTORY, IconName::RotateCw),
        InternalUri::About => (text::SETTINGS_ABOUT, IconName::Info),
    };
    (locale.text(label), icon)
}

fn row(title: impl IntoElement, control: impl IntoElement, p: Palette) -> Div {
    horizontal()
        .w_full()
        .flex_wrap()
        .min_h(TWO_LINE_HEIGHT * p.zoom)
        .py(INSET)
        .gap(GROUP_GAP)
        .border_b_1()
        .border_color(p.line)
        .child(
            div()
                .min_w(px(136.))
                .max_w_full()
                .flex_grow(1.)
                .child(title),
        )
        .child(control)
}

impl Explorer {
    pub(super) fn page_view(
        &self,
        page: InternalUri,
        p: Palette,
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
            .when_some(self.settings.warning, |body, message| {
                body.child(
                    div()
                        .text_color(p.error)
                        .mb(GROUP_GAP)
                        .child(self.locale.text(message)),
                )
            });

        let content = match page {
            InternalUri::Settings => self.general_settings(content, p, cx),
            InternalUri::Appearance => self.appearance_settings(content, p, cx),
            InternalUri::Tabs => self.tab_settings(content, p, cx),
            InternalUri::Shortcuts => self.keyboard_settings(content, p, cx),
            InternalUri::About => content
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
                            State::Ready => {
                                return body.child(row(
                                    self.locale.text(text::UPDATE_TITLE),
                                    self.locale.text(text::UPDATE_EXIT),
                                    p,
                                ));
                            }
                            State::Message(message) => (
                                self.locale.text(*message).to_owned(),
                                self.locale.text(text::UPDATE_RETRY),
                            ),
                        };
                        body.child(row(
                            self.locale.text(text::UPDATE_TITLE),
                            horizontal().flex_wrap().gap(GROUP_GAP).child(status).child(
                                Button::new("check-update").small().label(label).on_click(
                                    cx.listener(|_, _, _, cx| {
                                        crate::settings::update::Updates::check(cx)
                                    }),
                                ),
                            ),
                            p,
                        ))
                    },
                )
                .child(row(
                    self.locale.text(text::SETTINGS_LICENSE),
                    env!("CARGO_PKG_LICENSE"),
                    p,
                )),
            InternalUri::History => unreachable!("history opens a tab"),
        };
        let pane = div().flex_1().min_w_0().h_full().child(content);
        pane.overflow_y_scrollbar()
            .id(("page", page as usize))
            .into_any_element()
    }

    fn keyboard_settings(&self, mut content: Div, p: Palette, cx: &Context<Self>) -> Div {
        let keyboard = &self.settings.keyboard;
        if keyboard.path.is_some() {
            let controls = horizontal()
                .gap(INSET)
                .flex_wrap()
                .child(
                    Button::new("edit-keybindings")
                        .small()
                        .label(self.locale.text(text::KEYBOARD_EDIT))
                        .on_click(cx.listener(|this, _, window, cx| this.edit_config(window, cx))),
                )
                .child(
                    Button::new("reload-keybindings")
                        .small()
                        .label(self.locale.text(text::KEYBOARD_RELOAD))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.reload_config(window, cx)),
                        ),
                );
            content = content.child(row("config.toml", controls, p));
            if let Some(error) = keyboard.error.as_ref() {
                content = content.child(
                    div()
                        .py(INSET)
                        .text_color(p.error)
                        .child(text::keyboard_error(self.locale, error.as_str())),
                );
            }
        }
        let mut groups = std::collections::BTreeMap::new();
        for binding in &keyboard.map.bindings {
            groups
                .entry((binding.command(), binding.tab_index))
                .or_insert_with(Vec::new)
                .push(binding.chord());
        }
        // Keep the usual numeric range compact, but show each custom
        // position explicitly after a remap or the addition of an alias.
        let tabs: Vec<_> = keyboard
            .map
            .bindings
            .iter()
            .filter(|b| b.command() == Control::ActivateTab)
            .collect();
        let numeric = tabs.len() == 9
            && tabs.iter().enumerate().all(|(i, b)| {
                b.ctrl_only()
                    && b.tab_index == Some(i as u32)
                    && b.key.as_bytes() == [b'1' + i as u8]
            });
        for ((command, index), keys) in groups {
            let mut name = control_name(self.locale, command).to_owned();
            let keys = if numeric && command == Control::ActivateTab {
                if index != Some(0) {
                    continue;
                }
                format!("{}–{}", keys[0], tabs.last().unwrap().key)
            } else {
                if let Some(i) = index {
                    name.push_str(&format!(" {}", i + 1));
                }
                keys.join(" / ")
            };
            content = content.child(row(name, div().text_color(p.dim).child(keys), p));
        }
        content.child(row(
            self.locale.text(text::SETTINGS_ESCAPE),
            div().text_color(p.dim).child("Esc"),
            p,
        ))
    }

    fn general_settings(&self, content: Div, p: Palette, cx: &Context<Self>) -> Div {
        let folders_first = self.settings.values.folders_first;
        let order = ButtonGroup::new("folder-order")
            .small()
            .child(
                Button::new("files-first")
                    .label(self.locale.text(text::SETTINGS_FILES_FIRST))
                    .selected(!folders_first),
            )
            .child(
                Button::new("folders-first")
                    .label(self.locale.text(text::SETTINGS_FOLDERS_FIRST))
                    .selected(folders_first),
            )
            .on_click(cx.listener(|this, selected: &Vec<usize>, _, cx| {
                if let Some(&index) = selected.first() {
                    this.change_settings(|pref| pref.folders_first = index == 1, cx);
                }
            }));
        let content = content.child(row(self.locale.text(text::SETTINGS_FOLDER_ORDER), order, p));
        let hint_label = self.locale.text(text::SETTINGS_TREE_PATHS);
        let general = content
            .child(self.language_setting(p, cx))
            .child(row(
                hint_label,
                Switch::new("tree-paths")
                    .checked(!self.settings.values.hide_tree_paths)
                    .accessibility_label(hint_label)
                    .on_change(cx.listener(|this, &show: &bool, _, cx| {
                        this.change_settings(|prefs| prefs.hide_tree_paths = !show, cx);
                    })),
                p,
            ))
            .child(row(
                self.locale.text(text::SETTINGS_FILE_COLUMNS),
                self.column_settings(cx),
                p,
            ))
            .child(row(
                self.locale.text(text::SETTINGS_FILE_NAME_EXTRA_WIDTH),
                self.name_extra_width_setting(cx),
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
            ));
        #[cfg(feature = "onboarding")]
        let general = general.child(row(
            self.locale.text(text::FAVORITES_TITLE),
            Button::new("import-favorites")
                .small()
                .label(self.locale.text(text::FAVORITES_IMPORT))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(crate::onboarding::Import))),
            p,
        ));
        let title = self.locale.text(text::FAVORITES_PIN);
        let general = general.child(row(
            div().flex().flex_col().gap(TIGHT_GAP).child(title).child(
                div()
                    .secondary_text()
                    .text_color(p.dim)
                    .child(self.locale.text(text::FAVORITES_PIN_HINT)),
            ),
            Switch::new("pin-in-explorer")
                .checked(self.settings.values.pin_in_system_favorites)
                .accessibility_label(title)
                .on_change(cx.listener(|this, &checked, _, cx| {
                    this.change_settings(|pref| pref.pin_in_system_favorites = checked, cx);
                })),
            p,
        ));
        general
            .when(!drift_launch::packaged(), |body| {
                body.child(self.launch_setting(p, cx))
            })
            .child(self.quick_setting(p, cx))
    }

    fn quick_setting(&self, p: Palette, cx: &Context<Self>) -> Div {
        use drift_core::v1::quick_launch::State;
        let settings = &self.settings;
        let state = settings.quick.state();
        let hint = match state {
            _ if settings.quick_busy => self.locale.text(text::QUICK_CHECKING),
            _ if settings.quick_error => self.locale.text(text::QUICK_ERROR),
            State::Unavailable => self.locale.text(text::SETTINGS_INSTALLED_ONLY),
            State::Conflict => self.locale.text(text::QUICK_CONFLICT),
            State::RepairRequired => self.locale.text(text::QUICK_REPAIR),
            State::On | State::Off => self.locale.text(text::QUICK_HINT),
        };
        row(
            div()
                .flex()
                .flex_col()
                .gap(TIGHT_GAP)
                .child(self.locale.text(text::QUICK_TITLE))
                .child(
                    div()
                        .secondary_text()
                        .text_color(if settings.quick_error { p.error } else { p.dim })
                        .child(hint),
                ),
            Switch::new("quick-launch")
                .checked(matches!(state, State::On | State::RepairRequired))
                .disabled(
                    settings.quick_busy
                        || settings.launch_busy
                        || matches!(state, State::Unavailable | State::Conflict),
                )
                .accessibility_label(self.locale.text(text::QUICK_TITLE))
                .on_change(
                    cx.listener(|this, &enabled, _, cx| this.configure_quick(Some(enabled), cx)),
                ),
            p,
        )
    }

    fn launch_setting(&self, p: Palette, cx: &Context<Self>) -> Div {
        use drift_core::v1::launch_shortcut::State;
        let settings = &self.settings;
        let state = settings.launch.state();
        let hint = match state {
            _ if settings.launch_busy => self.locale.text(text::LAUNCH_CHECKING),
            _ if settings.launch_error => self.locale.text(text::LAUNCH_ERROR),
            State::Unavailable => self.locale.text(text::SETTINGS_INSTALLED_ONLY),
            State::Conflict => self.locale.text(text::LAUNCH_CONFLICT),
            State::RepairRequired => self.locale.text(text::LAUNCH_REPAIR),
            State::On | State::Off => self.locale.text(text::LAUNCH_HINT),
        };
        let keys = &settings.launch.label;
        let label = if keys.is_empty() {
            self.locale.text(text::LAUNCH_TITLE).to_owned()
        } else {
            text::launch_with_keys(self.locale, keys.as_str())
        };
        row(
            div()
                .flex()
                .flex_col()
                .gap(TIGHT_GAP)
                .child(label.clone())
                .child(
                    div()
                        .secondary_text()
                        .text_color(if settings.launch_error {
                            p.error
                        } else {
                            p.dim
                        })
                        .child(hint),
                ),
            Switch::new("launch-shortcut")
                .checked(state == State::On)
                .disabled(
                    settings.launch_busy
                        || settings.quick_busy
                        || settings.launch_error
                        || !matches!(state, State::Off | State::On),
                )
                .accessibility_label(label)
                .on_change(
                    cx.listener(|this, &enabled, _, cx| this.configure_launch(Some(enabled), cx)),
                ),
            p,
        )
    }

    fn language_setting(&self, p: Palette, cx: &Context<Self>) -> Div {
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

    fn tab_settings(&self, content: Div, p: Palette, cx: &Context<Self>) -> Div {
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
            .child(row(
                self.locale.text(text::SETTINGS_CLOSE_BUTTONS),
                Switch::new("close-buttons")
                    .checked(values.always_show_close_buttons)
                    .accessibility_label(self.locale.text(text::SETTINGS_CLOSE_BUTTONS))
                    .on_change(cx.listener(|this, &checked, _, cx| {
                        this.change_settings(|pref| pref.always_show_close_buttons = checked, cx);
                    })),
                p,
            ))
    }
}
