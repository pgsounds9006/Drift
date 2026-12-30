use super::*;
use crate::view::controls::Checkbox;
use crate::{
    menu::{RowIcon, builtin_icon, command_visible},
    settings::MenuTab,
};

const EXTENSION_ROW: &str = "extension-row";
const INDENT: Pixels = px(20.);
const REMOVE_SIZE: Pixels = px(24.);

fn indent(depth: usize) -> Pixels {
    INDENT * depth.min(8) as f32
}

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
            .disabled(
                self.settings.values.hidden_menu_commands.is_empty()
                    && self.settings.values.pinned_menu_commands.is_empty(),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.change_settings(
                    |prefs| {
                        prefs.hidden_menu_commands.clear();
                        prefs.pinned_menu_commands.clear();
                    },
                    cx,
                );
            }));
        let tabs = self
            .choice_group(
                "menu-command-tabs",
                settings.tab,
                [
                    (
                        MenuTab::Builtins,
                        "menu-tab-builtins",
                        text::SETTINGS_MENU_BUILTINS,
                    ),
                    (
                        MenuTab::Extensions,
                        "menu-tab-extensions",
                        text::SETTINGS_MENU_EXTENSIONS,
                    ),
                ],
                |this, tab, _, cx| this.select_menu_tab(tab, cx),
                cx,
            )
            .mt(INSET);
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
            .child(
                horizontal()
                    .flex_wrap()
                    .justify_between()
                    .gap(INSET)
                    .child(tabs)
                    .when(settings.tab == MenuTab::Extensions, |bar| {
                        bar.child(
                            Button::new("menu-clear")
                                .small()
                                .ghost()
                                .mt(INSET)
                                .label(locale.text(text::SETTINGS_MENU_CLEAR))
                                .tooltip(locale.text(text::SETTINGS_MENU_CLEAR_HINT))
                                .disabled(settings.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.settings.context_menu.forget(None, cx);
                                })),
                        )
                    }),
            );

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
                                false,
                                p,
                                cx,
                            )
                            .w_full()
                        }),
                    ));
                }
            }
            MenuTab::Extensions => {
                let mut rows = settings.extensions(locale);
                // Measure the unfiltered tree once per visit. Removing the longest
                // title must not move the next remove button under the pointer.
                let width = match settings.column_width.get() {
                    Some((lang, scale, width)) if lang == locale && scale == p.zoom => width,
                    _ => {
                        let longest = rows
                            .iter()
                            .map(|row| {
                                let arrow = if row.submenu {
                                    ICON_SIZE * p.zoom + ICON_GAP
                                } else {
                                    px(0.)
                                };
                                label_width(window, row.label.clone().into(), BODY_SIZE).ceil()
                                    + indent(row.depth) * p.zoom
                                    + arrow
                            })
                            .max()
                            .unwrap_or_default();
                        let width = longest
                            + (ICON_SIZE * 2. + REMOVE_SIZE + GROUP_GAP) * p.zoom
                            + INSET * 2.
                            + GROUP_GAP
                            + ICON_GAP;
                        settings.column_width.set(Some((locale, p.zoom, width)));
                        width
                    }
                };
                if !query.is_empty() {
                    // Keep the ancestors of a matching child for context.
                    let mut depth = None;
                    rows.reverse();
                    rows.retain(|row| {
                        if matches(&row.label) || depth.is_some_and(|d| row.depth < d) {
                            depth = Some(row.depth);
                            return true;
                        }
                        false
                    });
                    rows.reverse();
                }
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
                            let record = extension.record_key();
                            let id = SharedString::from(format!(
                                "menu-forget:{}:{}",
                                record.0,
                                record.1.as_deref().unwrap_or_default()
                            ));
                            let remove = locale.text(text::SETTINGS_MENU_FORGET);
                            horizontal()
                                .group(EXTENSION_ROW)
                                .w(width)
                                .max_w_full()
                                .gap(scaled(GROUP_GAP))
                                .pl(scaled(indent(extension.depth)))
                                .child(
                                    self.menu_checkbox(
                                        extension.key,
                                        extension.label,
                                        icon,
                                        extension.submenu,
                                        p,
                                        cx,
                                    )
                                    .min_w_0()
                                    .flex_1(),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .size(scaled(REMOVE_SIZE))
                                        .invisible()
                                        .group_hover(EXTENSION_ROW, |row| row.visible())
                                        .child(
                                            Button::new(id)
                                                .ghost()
                                                .xsmall()
                                                .size(scaled(REMOVE_SIZE))
                                                .icon(IconName::Close)
                                                .accessibility_label(remove)
                                                .tooltip(remove)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.settings
                                                        .context_menu
                                                        .forget(Some(record.clone()), cx);
                                                })),
                                        ),
                                )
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
            self.settings.context_menu.column_width.set(None);
            cx.notify();
        }
    }

    fn menu_checkbox(
        &self,
        key: &str,
        label: impl Into<SharedString>,
        artwork: RowIcon,
        submenu: bool,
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
        let arrow_id = SharedString::from(format!("menu-submenu:{key}:{label}"));
        let ambiguous = self.locale.text(text::SETTINGS_MENU_AMBIGUOUS);
        Checkbox::new(SharedString::from(id), checked)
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
                            .child(artwork.render(!locked))
                            .test_support(),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_normal()
                            .child(label)
                            .when(locked, |row| {
                                row.child(div().secondary_text().text_color(p.dim).child(ambiguous))
                            }),
                    )
                    .when(submenu, |row| {
                        row.child(
                            div()
                                .id(arrow_id)
                                .test_support()
                                .flex_shrink_0()
                                .text_color(p.dim)
                                .child(icon(IconName::ChevronRight)),
                        )
                    }),
            )
            .when(!locked, |row| {
                row.on_change(cx.listener(move |this, &visible, _, cx| {
                    this.set_menu_visible(&key, visible, cx)
                }))
            })
    }
}
