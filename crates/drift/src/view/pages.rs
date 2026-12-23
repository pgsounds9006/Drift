use super::*;
mod appearance;
mod keyboard;
use gpui_kit::component::{
    Disableable, Selectable,
    button::ButtonGroup,
    menu::{DropdownMenu, PopupMenuItem},
    slider::{Slider, SliderState},
    switch::Switch,
};

// Stable URI names and the visible settings navigation evolve independently.
pub(super) const CATEGORIES: [InternalPage; 6] = [
    InternalPage::Settings,
    InternalPage::Interaction,
    InternalPage::Appearance,
    InternalPage::Tabs,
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
        InternalPage::Interaction => (text::SETTINGS_INTERACTION, IconName::MousePointerClick),
        InternalPage::Appearance => (text::SETTINGS_APPEARANCE, IconName::Palette),
        InternalPage::Tabs => (text::SETTINGS_TABS, IconName::PanelLeft),
        InternalPage::Shortcuts => (text::SETTINGS_SHORTCUTS, IconName::BookOpen),
        InternalPage::OpenTabs => (text::TABS_OPEN, IconName::PanelLeft),
        InternalPage::About => (text::SETTINGS_ABOUT, IconName::Info),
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

fn slider_row(
    id: &'static str,
    label: &'static str,
    state: &Entity<SliderState>,
    value: String,
    enabled: bool,
    p: Palette,
) -> Div {
    horizontal()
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
        )
}

impl Explorer {
    // Only read existing state here. A dormant tab starts loading on activation.
    fn open_tabs_view(&self, content: Div, p: Palette, cx: &Context<Self>) -> Div {
        let copy_label = self.locale.text(text::TABS_COPY_ADDRESS);
        content.children(self.session.tabs.iter().map(|tab| {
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
                    list_row(p, self.session.active_tab_id == id, false)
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

        let content = match page {
            InternalPage::Settings => self.general_settings(content, p, cx),
            InternalPage::Interaction => self.interaction_settings(content, p, cx),
            InternalPage::Appearance => self.appearance_settings(content, p, window, cx),
            InternalPage::Tabs => self.tab_settings(content, p, cx),
            InternalPage::Shortcuts => self.keyboard_settings(content, p, window, cx),
            InternalPage::About => content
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
            InternalPage::OpenTabs => self.open_tabs_view(content, p, cx),
        };
        let pane = div().flex_1().min_w_0().h_full().child(content);
        pane.overflow_y_scrollbar()
            .id(("page", page as usize))
            .into_any_element()
    }

    fn update_details(
        &self,
        mut body: Div,
        offer: &drift_core::v1::UpdateManifest,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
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

    fn interaction_settings(&self, content: Div, p: Palette, cx: &Context<Self>) -> Div {
        let navigation = self.locale.text(text::SETTINGS_NAVIGATION_BUTTONS);
        let custom = self.settings.values.drag_extra_width.is_some();
        let slider = self.settings.drag_slider();
        let width = slider.read(cx).value().end().round() as u32;
        let mode = ButtonGroup::new("file-drag-area")
            .small()
            .child(
                Button::new("drag-columns")
                    .label(self.locale.text(text::SETTINGS_DRAG_COLUMNS))
                    .selected(!custom),
            )
            .child(
                Button::new("drag-custom")
                    .label(self.locale.text(text::SETTINGS_DRAG_CUSTOM))
                    .selected(custom),
            )
            .on_click(cx.listener(move |this, indices: &Vec<usize>, _, cx| {
                if let Some(&index) = indices.first() {
                    this.change_settings(
                        |prefs| prefs.drag_extra_width = (index == 1).then_some(width),
                        cx,
                    );
                }
            }));
        content
            .child(row(
                navigation,
                Switch::new("navigation-buttons")
                    .checked(self.settings.values.show_navigation_buttons)
                    .accessibility_label(navigation)
                    .on_change(cx.listener(|this, &show: &bool, _, cx| {
                        this.change_settings(|prefs| prefs.show_navigation_buttons = show, cx);
                    })),
                p,
            ))
            .child(row(self.locale.text(text::SETTINGS_FILE_DRAG), mode, p))
            .when(custom, |content| {
                let label = self.locale.text(text::SETTINGS_DRAG_EXTRA);
                let description = div().flex().flex_col().gap(TIGHT_GAP).child(label).child(
                    div()
                        .secondary_text()
                        .text_color(p.dim)
                        .child(self.locale.text(text::SETTINGS_DRAG_HINT)),
                );
                content.child(row(
                    description,
                    slider_row(
                        "drag-extra-width",
                        label,
                        slider,
                        text::settings_pixels(self.locale, width.to_string()),
                        true,
                        p,
                    ),
                    p,
                ))
            })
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
        use drift_core::v1::RegistrationState as State;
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
        row(
            div()
                .flex()
                .flex_col()
                .gap(TIGHT_GAP)
                .child(label.clone())
                .child(
                    div()
                        .secondary_text()
                        .text_color(if settings.launch_error || failed {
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
