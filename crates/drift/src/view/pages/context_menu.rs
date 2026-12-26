use super::*;
use crate::{
    menu::{RowIcon, builtin_icon, command_visible},
    settings::MenuTab,
};
use gpui_kit::component::checkbox::Checkbox;

fn empty_message(locale: Locale, p: Palette) -> Div {
    div()
        .py(GROUP_GAP)
        .text_color(p.dim)
        .child(locale.text(text::SETTINGS_MENU_EMPTY))
}

impl Explorer {
    pub(super) fn context_menu_settings<P: ParentElement + FluentBuilder>(
        &self,
        mut content: P,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> P {
        let settings = &self.settings.context_menu;
        let Some((search, query)) = self.command_search("menu-search", p, window, cx) else {
            return content;
        };
        let locale = self.locale;
        let reset = Button::new("reset-context-menu")
            .small()
            .label(locale.text(text::SETTINGS_RESTORE_DEFAULTS))
            .disabled(self.settings.values.hidden_menu_commands.is_empty())
            .on_click(cx.listener(|this, _, _, cx| {
                this.change_settings(|prefs| prefs.hidden_menu_commands.clear(), cx);
            }));
        let tabs = horizontal()
            .w_full()
            .flex_wrap()
            .gap(TIGHT_GAP)
            .mt(INSET)
            .child(
                tab_button(
                    "menu-tab-builtins",
                    locale.text(text::SETTINGS_MENU_BUILTINS),
                    settings.tab == MenuTab::Builtins,
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.select_menu_tab(MenuTab::Builtins, cx)),
                ),
            )
            .child(
                tab_button(
                    "menu-tab-extensions",
                    locale.text(text::SETTINGS_MENU_EXTENSIONS),
                    settings.tab == MenuTab::Extensions,
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.select_menu_tab(MenuTab::Extensions, cx)),
                ),
            );
        content = content
            .child(
                horizontal()
                    .flex_wrap()
                    .gap(INSET)
                    .child(search)
                    .child(reset),
            )
            .child(
                div()
                    .py(INSET)
                    .secondary_text()
                    .text_color(p.dim)
                    .child(locale.text(text::SETTINGS_MENU_HINT)),
            )
            .child(tabs);

        let matches = |label: &str| label.to_lowercase().contains(&query);
        match settings.tab {
            MenuTab::Builtins => {
                let rows: Vec<_> = crate::menu::builtins()
                    .filter(|&message| matches(locale.text(message)))
                    .collect();
                if rows.is_empty() {
                    content = content.child(empty_message(locale, p));
                } else {
                    content = content.child(div().flex().flex_col().mt(INSET).children(
                        rows.into_iter().map(|message| {
                            self.menu_checkbox(
                                message.id(),
                                locale.text(message),
                                builtin_icon(message),
                                p,
                                cx,
                            )
                            .w_full()
                        }),
                    ));
                }
            }
            MenuTab::Extensions => {
                let rows: Vec<_> = settings
                    .extensions(locale)
                    .into_iter()
                    .filter(|extension| matches(&extension.label))
                    .collect();
                content = content
                    .child(
                        div()
                            .mt(INSET)
                            .secondary_text()
                            .text_color(p.dim)
                            .mb(INSET)
                            .child(locale.text(text::SETTINGS_MENU_DISCOVERY)),
                    )
                    .when(settings.failed, |content| {
                        content.child(
                            div()
                                .text_color(p.error)
                                .mb(INSET)
                                .child(locale.text(text::SETTINGS_MENU_STORAGE)),
                        )
                    });
                if rows.is_empty() {
                    if !query.is_empty() {
                        content = content.child(empty_message(locale, p));
                    }
                } else {
                    content = content.child(div().flex().flex_col().children(
                        rows.into_iter().map(|extension| {
                            let icon = settings.extension_icon(&extension);
                            self.menu_checkbox(extension.key, extension.label, icon, p, cx)
                                .w_full()
                        }),
                    ));
                }
            }
        }
        content
    }

    fn select_menu_tab(&mut self, tab: MenuTab, cx: &mut Context<Self>) {
        if self.settings.context_menu.tab != tab {
            self.settings.context_menu.tab = tab;
            cx.notify();
        }
    }

    fn menu_checkbox(
        &self,
        key: &str,
        label: impl Into<SharedString>,
        icon: RowIcon,
        p: Palette,
        cx: &Context<Self>,
    ) -> Checkbox {
        let label = label.into();
        let locked = key.is_empty();
        let checked = command_visible(&self.settings.values.hidden_menu_commands, key);
        let key = key.to_owned();
        let id = if locked {
            format!("menu-ambiguous:{label}")
        } else {
            format!("menu-command:{key}")
        };
        let icon_id = SharedString::from(format!("menu-icon:{key}:{label}"));
        let ambiguous = self.locale.text(text::SETTINGS_MENU_AMBIGUOUS);
        Checkbox::new(SharedString::from(id))
            .checked(checked)
            .disabled(locked)
            .accessibility_label(label.clone())
            .min_h(ROW_HEIGHT * p.zoom)
            .px(INSET)
            .py(TIGHT_GAP)
            .rounded(ROW_RADIUS)
            .items_center()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(ICON_GAP)
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id(icon_id)
                            .mt(scaled(px(0.75)))
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .child(icon.render(!locked))
                            .test_support(),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .whitespace_normal()
                            .child(label)
                            .when(locked, |row| {
                                row.child(div().secondary_text().text_color(p.dim).child(ambiguous))
                            }),
                    ),
            )
            .when(!locked, |row| {
                row.hover(|style| style.bg(p.states.hover))
                    .active(|style| style.bg(p.states.pressed))
                    .on_change(cx.listener(move |this, &visible, _, cx| {
                        this.set_menu_visible(&key, visible, cx)
                    }))
            })
    }
}
