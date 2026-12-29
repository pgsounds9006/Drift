use super::*;
use crate::theme::tokens::{GROUP_GAP, ICON_GAP, TWO_LINE_HEIGHT};
use gpui_kit::{
    FontWeight,
    assets::IconName,
    component::{ActiveTheme, tooltip::Tooltip},
    prelude::*,
};

enum RowHint {
    None,
    Shortcut(String),
    #[cfg(feature = "onboarding")]
    Pointer {
        target: Rc<Cell<Option<gpui_kit::Bounds<Pixels>>>>,
        hovered: Rc<Cell<bool>>,
    },
}

// The demonstration measures the same label as a live command but binds no shell action.
#[cfg(feature = "onboarding")]
pub(crate) fn removal_demo(
    locale: Locale,
    target: Rc<Cell<Option<gpui_kit::Bounds<Pixels>>>>,
    hovered: Rc<Cell<bool>>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PopupMenu> {
    PopupMenu::build(window, cx, |menu, window, cx| {
        let mut menu = popup(window, cx, menu);
        for (name, command) in local_actions(MenuKind::Folder, Some(true)) {
            let hint = if matches!(command, Command::Unpin) {
                RowHint::Pointer {
                    target: target.clone(),
                    hovered: hovered.clone(),
                }
            } else {
                RowHint::None
            };
            menu = menu.item(command_row(
                locale.text(name).into(),
                true,
                false,
                RowIcon::local(command, MenuKind::Folder),
                None,
                hint,
            ));
        }
        menu
    })
}

fn command_row(
    label: String,
    enabled: bool,
    checked: bool,
    icon: RowIcon,
    wrap: Option<Wrap>,
    hint: RowHint,
) -> PopupMenuItem {
    let name = label.clone();
    PopupMenuItem::element(move |window, _cx| {
        let row = command_body(&name, enabled, &icon, wrap, window);
        match &hint {
            RowHint::None => row,
            RowHint::Shortcut(key) => {
                row.child(div().secondary_text().opacity(0.65).child(key.clone()))
            }
            #[cfg(feature = "onboarding")]
            RowHint::Pointer { target, hovered } => {
                let target = target.clone();
                row.when(hovered.get(), |row| {
                    row.rounded(_cx.theme().radius)
                        .bg(_cx.theme().accent)
                        .text_color(_cx.theme().accent_foreground)
                })
                .on_children_prepainted(move |children, _, _| {
                    target.set(children.last().copied());
                })
            }
        }
    })
    // The kit's normal slot accepts single-color SVGs only. Use the row's
    // own fixed slot for both full-color artwork and themed symbols.
    .icon(Icon::empty().hidden().invisible())
    .accessibility_label(label)
    .checked(checked)
    .disabled(!enabled)
}

fn command_body(
    label: &str,
    enabled: bool,
    icon: &RowIcon,
    wrap: Option<Wrap>,
    window: &Window,
) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .flex_1()
        .min_w(px(0.))
        .min_h(wrap.map_or(ROW_HEIGHT * zoom(window), |w| w.height))
        // Match the kit's submenu icon-to-label gap.
        .gap_x_1()
        .cursor(if enabled {
            CursorStyle::Arrow
        } else {
            CursorStyle::OperationNotAllowed
        })
        .child(
            icon.render(enabled)
                .group_hover(panel::PIN_ROW, |icon| icon.invisible()),
        )
        .child(
            layout::label()
                .flex_1()
                .min_w(px(0.))
                .when_some(wrap, |el, w| el.max_w(w.limit))
                .child(label.to_owned()),
        )
}

fn retain_visible(rows: &mut Vec<MenuItem>, hidden: &[String], mut preceded: bool) {
    let mut separator = false;
    rows.retain_mut(|item| {
        separator |= item.separator_before;
        if !command_visible(hidden, &item.visibility_key) {
            return false;
        }
        item.separator_before = std::mem::take(&mut separator) && preceded;
        preceded = true;
        true
    });
}

impl Selection {
    // A cached leaf without a unique native ID has no click handler. Paint a
    // fresh control in the same space once the provider supplies a live choice.
    fn live_slot(
        &self,
        slot: u64,
        label: String,
        checked: bool,
        icon: RowIcon,
        wrap: Option<Wrap>,
        menu_focus: FocusHandle,
    ) -> PopupMenuItem {
        let selection = self.clone();
        PopupMenuItem::element(move |window, _| {
            let choice = selection
                .live_slots
                .borrow()
                .iter()
                .find(|row| {
                    row.preview_slot == slot && row.label == label && row.checked == checked
                })
                .and_then(|row| row.choice);
            let menu_focus = menu_focus.clone();
            Button::new(("menu-live", slot))
                .ghost()
                .w_full()
                .p_0()
                .h_auto()
                .disabled(choice.is_none())
                .tab_stop(choice.is_some())
                .accessibility_label(label.clone())
                .child(command_body(&label, choice.is_some(), &icon, wrap, window))
                .when_some(choice, |button, choice| {
                    selection.bind_button(button, Command::Run(choice), menu_focus)
                })
        })
        .icon(Icon::empty().hidden().invisible())
        .checked(checked)
        .disabled(true)
    }

    fn row(
        &self,
        label: String,
        enabled: bool,
        checked: bool,
        command: Command,
        icon: RowIcon,
        wrap: Option<Wrap>,
    ) -> PopupMenuItem {
        let selection = self.clone();
        let hint = self
            .shortcut(command)
            .map_or(RowHint::None, RowHint::Shortcut);
        command_row(label, enabled, checked, icon, wrap, hint)
            .on_click(move |_, window, cx| selection.run(command, window, cx))
    }

    fn shortcut(&self, command: Command) -> Option<String> {
        let key = match command {
            Command::File(action) => action.binding().1,
            Command::Refresh => drift_core::v1::control_binding::Command::Refresh,
            Command::NewFolder => drift_core::v1::control_binding::Command::NewFolder,
            Command::Reveal => drift_core::v1::control_binding::Command::RevealResult,
            _ => return None,
        };
        Some(self.keymap.primary(key)?.chord())
    }

    fn header(&self, open: bool, tab: bool, focus: FocusHandle) -> PopupMenuItem {
        let selection = self.clone();
        let locale = self.locale;
        let (icon, title) = match self.kind {
            MenuKind::Selection => (
                IconName::Layers,
                text::selected_count(locale, self.items.len()),
            ),
            kind => (
                if kind == MenuKind::File {
                    IconName::FileText
                } else {
                    IconName::FolderOpen
                },
                self.path
                    .file_name()
                    .unwrap_or(self.path.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
            ),
        };
        let label = if open {
            locale.text(text::MENU_OPEN).to_owned()
        } else {
            title.clone()
        };
        let row = PopupMenuItem::element(move |window, cx| {
            // Use the list's path, scan and physical icon size, including for .lnk files.
            let artwork = selection.owner.upgrade().and_then(|owner| {
                if selection.kind == MenuKind::Selection {
                    return None;
                }
                let view = owner.read(cx);
                let scale = window.scale_factor() * view.settings.scale();
                view.host
                    .icons
                    .as_ref()?
                    .get(&selection.path, scale, selection.icon_probe.clone())
                    .image
            });
            let name = title.clone();
            let hint = if open {
                format!("{} · {name}", locale.text(text::MENU_OPEN))
            } else {
                name.clone()
            };
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(scaled(ICON_GAP))
                .cursor(CursorStyle::Arrow)
                .min_h(scaled(TWO_LINE_HEIGHT))
                .child(
                    div()
                        .id("menu-target")
                        .test_support()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(scaled(GROUP_GAP))
                        .text_color(cx.theme().popover_foreground)
                        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                        .child(
                            div()
                                .size(scaled(px(20.)))
                                .flex_shrink_0()
                                .child(match artwork {
                                    Some(image) => div()
                                        .id("menu-target-image")
                                        .test_support()
                                        .size_full()
                                        .child(gpui_kit::img(image).size_full())
                                        .into_any_element(),
                                    None => Icon::new(icon)
                                        .size_full()
                                        .text_color(cx.theme().caret)
                                        .into_any_element(),
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    layout::label()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name),
                                )
                                .when(!selection.detail.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .secondary_text()
                                            .truncate()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(selection.detail.clone()),
                                    )
                                }),
                        ),
                )
                .when(tab, |el| {
                    let label = locale.text(text::MENU_OPEN_TAB);
                    let button = Button::new("menu-open-tab")
                        .ghost()
                        .tooltip(label)
                        .accessibility_label(label)
                        .child(RowIcon::local(Command::OpenTab, selection.kind).render(true));
                    el.child(selection.bind_button(button, Command::OpenTab, focus.clone()))
                })
        })
        .accessibility_label(label)
        .icon(Icon::empty().hidden().invisible())
        .disabled(!open);
        let selection = self.clone();
        row.on_click(move |_, window, cx| {
            if open {
                selection.run(Command::Open, window, cx);
            }
        })
    }

    fn bind_button(&self, button: Button, command: Command, focus: FocusHandle) -> Button {
        let keyboard = self.clone();
        let selection = self.clone();
        let up = focus.clone();
        button
            .tab_stop(true)
            .on_action(move |_: &SelectUp, window, cx| {
                up.focus(window, cx);
                cx.propagate();
            })
            .on_action(move |_: &SelectDown, window, cx| {
                focus.focus(window, cx);
                cx.propagate();
            })
            .on_action(move |_: &Confirm, window, cx| {
                keyboard.run(command, window, cx);
            })
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                selection.run(command, window, cx);
            })
    }

    fn toolbar(
        &self,
        actions: Vec<ToolbarAction>,
        edit: bool,
        menu_focus: FocusHandle,
    ) -> PopupMenuItem {
        let selection = self.clone();
        PopupMenuItem::element(move |_, _| {
            div()
                .id(if edit { "menu-edit" } else { "menu-toolbar" })
                .test_support()
                .flex()
                .flex_1()
                .min_w_0()
                .gap(scaled(TIGHT_GAP))
                .children(actions.iter().enumerate().map(|(index, action)| {
                    let ToolbarAction {
                        label,
                        command,
                        enabled,
                    } = *action;
                    let label = selection.locale.text(label);
                    let icon = RowIcon::local(command, selection.kind);
                    Button::new(("menu-action", index))
                        .ghost()
                        .flex_1()
                        .min_w_0()
                        .h_auto()
                        .px(scaled(TIGHT_GAP))
                        .py(scaled(INSET))
                        .cursor(CursorStyle::Arrow)
                        .disabled(!enabled)
                        .tab_stop(enabled)
                        .accessibility_label(label)
                        .when_some(selection.shortcut(command), |button, shortcut| {
                            button.tooltip(format!("{label}  {shortcut}"))
                        })
                        .child(
                            layout::label()
                                .flex()
                                .when(!edit, |el| el.flex_col())
                                .items_center()
                                .gap(scaled(if edit { ICON_GAP } else { TIGHT_GAP }))
                                .min_w_0()
                                .text_center()
                                .child(icon.render(enabled))
                                .child(label),
                        )
                        .when(enabled, |button| {
                            selection.bind_button(button, command, menu_focus.clone())
                        })
                }))
        })
        .icon(Icon::empty().hidden().invisible())
        .disabled(true)
    }

    fn child_popup(
        &self,
        menu: &mut Panel,
        choice: MenuChoice,
        parent: String,
        window: &Window,
        cx: &Context<Panel>,
    ) {
        let selection = self.clone();
        let child = cx.weak_entity();
        let started = Cell::new(false);
        let load =
            PopupMenuItem::element(move |window, cx| {
                if !started.replace(true) {
                    let selection = selection.clone();
                    let child = child.clone();
                    let parent = parent.clone();
                    let rx = selection.actions.clone().unwrap().expand(choice);
                    let timeout = cx.background_executor().timer(LOOKUP_LIMIT);
                    window
                        .spawn(cx, async move |cx| {
                            let mut page =
                                match select(std::pin::pin!(rx.recv()), std::pin::pin!(timeout))
                                    .await
                                {
                                    Either::Left((Ok(page), _))
                                        if page.valid_for(choice.request_id)
                                            && !page.is_pending()
                                            && !page.items.is_empty() =>
                                    {
                                        Some(page)
                                    }
                                    _ => None,
                                };
                            if let Some(page) = &mut page {
                                let _ = selection.owner.update(cx, |view, cx| {
                                    if view.menu_session.as_ref().is_none_or(|s| {
                                        s.view.entity_id() != selection.menu.entity_id()
                                    }) {
                                        return;
                                    }
                                    view.settings.context_menu.observe_children(
                                        &parent,
                                        &mut page.items,
                                        selection.actions.as_ref(),
                                        cx,
                                    );
                                    retain_visible(
                                        &mut page.items,
                                        &view.settings.values.hidden_menu_commands,
                                        false,
                                    );
                                });
                            }
                            let _ = child.update_in(cx, |popup, window, cx| {
                                let menu = popup;
                                let items = page.as_ref().map_or(&[][..], |p| p.items.as_slice());
                                let labels = items.iter().map(|item| item.label.as_str());
                                let size = MenuSize::child(window, cx, labels);
                                menu.reset(&size);

                                if let Some(page) = page.filter(|p| !p.items.is_empty()) {
                                    selection.append(menu, &page.items, &size, window, cx);
                                } else {
                                    let label = selection.locale.text(text::MENU_UNAVAILABLE);
                                    menu.item(command_row(
                                        label.into(),
                                        false,
                                        false,
                                        RowIcon::Empty,
                                        None,
                                        RowHint::None,
                                    ));
                                }
                                if menu.focus_handle(cx).is_focused(window) {
                                    menu.step(true, cx);
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                }
                layout::label().child(selection.locale.text(text::MENU_LOADING))
            });
        menu.reset(&MenuSize::child(window, cx, std::iter::empty()));
        menu.item(load.disabled(true));
    }

    fn append(
        &self,
        menu: &mut Panel,
        items: &[MenuItem],
        size: &MenuSize,
        window: &mut Window,
        cx: &mut Context<Panel>,
    ) {
        for item in items {
            let Some(choice) = item
                .choice
                .filter(|c| c.request_id == self.menu.entity_id().as_u64())
            else {
                continue;
            };
            let label = item.label.clone();
            let wrap = size.wrap(window, &label);
            if item.separator_before && !menu.in_extensions() {
                menu.separator()
            }
            let icon = self.icon(item, choice, cx);
            if item.submenu && item.enabled && self.actions.is_some() {
                let parent = item.visibility_key.clone();
                let trigger = command_row(label, true, item.checked, icon, wrap, RowHint::None);
                menu.branch(trigger, window, cx, |child, window, cx| {
                    self.child_popup(child, choice, parent, window, cx);
                });
            } else {
                let focus = menu.focus_handle(cx);
                menu.item(if item.provisional && item.preview_slot != 0 {
                    self.live_slot(item.preview_slot, label, item.checked, icon, wrap, focus)
                } else {
                    self.row(
                        label,
                        item.enabled,
                        item.checked,
                        Command::Run(choice),
                        icon,
                        wrap,
                    )
                });
            }
            menu.decorate_extension(item);
        }
    }

    fn icon(&self, item: &MenuItem, choice: MenuChoice, cx: &Context<Panel>) -> RowIcon {
        let icon = RowIcon::provided(item, choice, self.actions.as_ref(), cx);
        if cx.entity_id() == self.menu.entity_id() {
            self.icons.borrow_mut().remember(item, choice, &icon);
        }
        icon
    }
}

impl Contents {
    pub(super) fn append_to(
        &self,
        view: &Entity<Panel>,
        start: usize,
        selection: &Selection,
        window: &mut Window,
        cx: &mut App,
    ) {
        let rows = &self.shown[start..];
        view.update(cx, |menu, cx| {
            let size = menu.extension_size(window, cx, rows);
            menu.resize(&size);
            selection.append(menu, rows, &size, window, cx);
            cx.notify();
        });
    }

    pub(super) fn render(
        &self,
        selection: &Selection,
        pins: &[String],
        menu: &mut Panel,
        window: &mut Window,
        cx: &mut Context<Panel>,
    ) {
        let locale = selection.locale;
        let mut immediate = self
            .groups
            .first()
            .map(|_| self.provider_rows(0).cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        retain_visible(&mut immediate, &self.hidden, false);
        let (edit, clipboard): (Vec<_>, Vec<_>) = self
            .toolbar
            .iter()
            .copied()
            .filter(|a| command_visible(&self.hidden, a.label.id()))
            .partition(ToolbarAction::edit);
        let first: Vec<_> = self
            .first
            .iter()
            .copied()
            .filter(|(name, _)| command_visible(&self.hidden, name.id()))
            .collect();
        let open = first.iter().any(|(_, c)| matches!(c, Command::Open));
        let tab = first.iter().any(|(_, c)| matches!(c, Command::OpenTab));
        let any =
            !clipboard.is_empty() || !edit.is_empty() || !first.is_empty() || !immediate.is_empty();
        let status = self
            .status()
            .or_else(|| {
                (!any && self.shown.is_empty() && self.pending == 0)
                    .then_some(text::MENU_UNAVAILABLE)
            })
            .map(|message| locale.text(message));
        let toolbar_width =
            layout::toolbar_width(window, clipboard.iter().map(|a| locale.text(a.label)));
        let labels = first
            .iter()
            .map(|(name, _)| locale.text(*name))
            .chain(immediate.iter().map(|i| i.label.as_str()));
        let primary = MenuSize::primary(window, cx, toolbar_width, labels);
        menu.reset(&primary);
        let focus = menu.focus_handle(cx);
        if open
            || tab
            || (any && matches!(selection.kind, MenuKind::Selection | MenuKind::Background))
        {
            menu.item(selection.header(open, tab, focus.clone()));
        }
        if !clipboard.is_empty() {
            menu.group(|menu| menu.item(selection.toolbar(clipboard, false, focus.clone())));
        }
        if !edit.is_empty() {
            menu.group(|menu| menu.item(selection.toolbar(edit, true, focus)));
        }
        let local = |menu: &mut Panel, name: Message, command, window: &Window| {
            let label = locale.text(name);
            menu.item(selection.row(
                label.into(),
                true,
                false,
                command,
                RowIcon::local(command, selection.kind),
                primary.wrap(window, label),
            ));
        };
        let mut locations = Vec::new();
        menu.group(|menu| {
            for (label, command) in first {
                match command {
                    Command::Open | Command::OpenTab => {}
                    Command::Pin | Command::Unpin | Command::Wrap { .. } => {
                        locations.push((label, command))
                    }
                    _ => local(menu, label, command, window),
                }
            }
            selection.append(menu, &immediate, &primary, window, cx);
        });
        menu.group(|menu| {
            for (label, command) in locations {
                local(menu, label, command, window);
            }
        });
        if let Some(label) = status {
            menu.group(|menu| {
                menu.item(command_row(
                    label.into(),
                    false,
                    false,
                    RowIcon::Empty,
                    primary.wrap(window, label),
                    RowHint::None,
                ))
            });
        }
        menu.begin_extensions(selection, pins, window, cx);
        let size = menu.extension_size(window, cx, &self.shown);
        menu.resize(&size);
        selection.append(menu, &self.shown, &size, window, cx);
    }
}
