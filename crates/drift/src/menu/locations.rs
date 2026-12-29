//! These menus have no filesystem target. Never ask the shell to supply
//! commands for a section, a group or a multi-selection of registrations.
use super::*;
use crate::theme::tokens::{ICON_GAP, SECTION_COLORS, section_color};
use gpui_kit::component::ActiveTheme;

#[derive(Clone, Copy)]
enum Action {
    Create { parent: u64, section: bool },
    Wrap { parent: u64, section: bool },
    Rename(u64),
    Convert(u64),
    Color(u64, u32),
    Ungroup(u64),
}

impl Explorer {
    pub(crate) fn location_menu(
        &mut self,
        target: Option<u64>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let locale = self.locale;
        let mut actions = Vec::new();
        let mut members = Vec::new();
        let mut can_wrap = false;
        if let Some(id) = target {
            let Some(item) = self.tree.shortcut_state().entry(id) else {
                return;
            };
            let parent = item.parent;
            let section = item.group.as_ref().is_some_and(|group| group.section);
            members = self.tree.members_for(id);
            let single = members.len() == 1;
            if single {
                let Some(group) = &item.group else {
                    return;
                };
                actions.push((text::FILE_RENAME, Action::Rename(id)));
                if group.section {
                    actions.push((text::SECTION_COLOR, Action::Color(id, group.color)));
                }
                if self.tree.shortcut_state().can_group(id, &[]) {
                    actions.push((
                        text::NEW_GROUP,
                        Action::Create {
                            parent: id,
                            section: false,
                        },
                    ));
                }
                if parent == 0 {
                    actions.push((
                        if group.section {
                            text::CONVERT_GROUP
                        } else {
                            text::CONVERT_SECTION
                        },
                        Action::Convert(id),
                    ));
                }
            }
            if !section {
                can_wrap = self.tree.shortcut_state().can_group(parent, &members);
                if parent == 0 {
                    actions.push((
                        text::WRAP_SECTION,
                        Action::Wrap {
                            parent,
                            section: true,
                        },
                    ));
                }
                actions.push((
                    text::WRAP_GROUP,
                    Action::Wrap {
                        parent,
                        section: false,
                    },
                ));
            }
            if single {
                let label = if section {
                    text::REMOVE_SECTION
                } else {
                    text::REMOVE_GROUP
                };
                actions.push((label, Action::Ungroup(id)));
            }
        } else {
            actions.push((
                text::NEW_SECTION,
                Action::Create {
                    parent: 0,
                    section: true,
                },
            ));
            actions.push((
                text::NEW_GROUP,
                Action::Create {
                    parent: 0,
                    section: false,
                },
            ));
        }
        let hidden = &self.settings.values.hidden_menu_commands;
        actions.retain(|(label, _)| command_visible(hidden, label.id()));
        if members.len() <= 1 {
            self.tree.clear_marks();
            self.tree.select_shortcut(target, cx);
        }
        let owner = cx.weak_entity();
        let popup = PopupMenu::build(window, cx, |menu, window, cx| {
            let token = cx.entity_id();
            let row = move |label: Message, action| {
                let owner = owner.clone();
                let members = members.clone();
                let title = locale.text(label);
                let item = match action {
                    Action::Color(_, index) => PopupMenuItem::element(move |_, cx| {
                        layout::label()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(scaled(ICON_GAP))
                            .child(
                                div()
                                    .size(scaled(px(10.)))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(section_color(index, cx.theme().is_dark())),
                            )
                            .child(title)
                    }),
                    _ => {
                        let icon = match action {
                            Action::Create { section, .. } | Action::Wrap { section, .. } => {
                                RowIcon::location(section)
                            }
                            Action::Convert(_) => RowIcon::location(label == text::CONVERT_SECTION),
                            Action::Ungroup(_) => RowIcon::location(label == text::REMOVE_SECTION),
                            _ => builtin_icon(label),
                        };
                        PopupMenuItem::element(move |_, _| {
                            layout::label()
                                .flex()
                                .items_center()
                                .gap(scaled(ICON_GAP))
                                .child(icon.render(true))
                                .child(title)
                        })
                    }
                };
                item.accessibility_label(title).on_click(move |_, w, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        if view
                            .menu_session
                            .as_ref()
                            .is_none_or(|m| m.view.entity_id() != token)
                        {
                            return;
                        }
                        view.close_menu(w, cx);
                        match action {
                            Action::Create { parent, section } => {
                                view.create_group(parent, section, Vec::new(), w, cx)
                            }
                            Action::Wrap { parent, section } => {
                                view.create_group(parent, section, members.clone(), w, cx)
                            }
                            Action::Rename(id) => view.rename_group(id, w, cx),
                            Action::Convert(id) => {
                                view.update_group(id, |g| g.section = !g.section, cx)
                            }
                            Action::Color(id, color) => {
                                view.update_group(id, |g| g.color = color, cx)
                            }
                            Action::Ungroup(id) => view.ungroup(id, cx),
                        }
                    });
                })
            };
            if actions.is_empty() {
                let label = locale.text(text::MENU_UNAVAILABLE);
                return MenuSize::root(window, cx, px(0.), [label].into_iter())
                    .apply(menu)
                    .item(PopupMenuItem::new(label).disabled(true));
            }
            let labels = actions.iter().map(|(label, _)| locale.text(*label));
            let mut menu = MenuSize::root(window, cx, px(0.), labels).apply(menu);
            for (label, action) in actions {
                if let Action::Color(id, current) = action {
                    let color_row = row.clone();
                    menu = menu.submenu(locale.text(label), window, cx, move |menu, w, cx| {
                        let labels = SECTION_COLORS.iter().map(|&(name, ..)| locale.text(name));
                        let mut menu = MenuSize::child(w, cx, labels).apply(menu);
                        for (index, (name, ..)) in SECTION_COLORS.into_iter().enumerate() {
                            menu = menu.item(
                                color_row(name, Action::Color(id, index as u32))
                                    .checked(index == current as usize % SECTION_COLORS.len()),
                            );
                        }
                        menu
                    });
                    continue;
                }
                if matches!(action, Action::Ungroup(_)) {
                    menu = menu.separator();
                }
                let disabled = matches!(action, Action::Wrap { .. }) && !can_wrap;
                menu = menu.item(row(label, action).disabled(disabled));
            }
            menu
        });
        platform::redraw_on_change(&popup, window, cx);
        let dismiss = cx.subscribe_in(&popup, window, |this, menu, _: &DismissEvent, w, cx| {
            if this
                .menu_session
                .as_ref()
                .is_some_and(|m| m.view.entity_id() == menu.entity_id())
            {
                this.close_menu(w, cx);
            }
        });
        let focus = popup.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        self.menu_session = Some(MenuSession {
            view: popup.into(),
            position,
            row_targets: None,
            focus,
            return_focus: self.tree.state.read(cx).focus_handle(cx),
            _dismiss: dismiss,
            _load: Vec::new(),
            contents: Default::default(),
        });
        cx.notify();
    }
}
