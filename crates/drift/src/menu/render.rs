use super::*;

impl MenuSession {
    pub(crate) fn popup(&self, locale: Locale, cx: &App) -> gpui_kit::Div {
        use crate::theme::tokens::{GROUP_GAP, ICON_GAP};
        use gpui_kit::component::{ActiveTheme, Sizable, spinner::Spinner};

        let popup = div().flex().flex_col().child(self.view.clone());
        if !self.has_providers() {
            return popup;
        }
        // Keep the anchor height when progress ends. A menu against the
        // bottom edge would otherwise slide down and lose the hovered child.
        if !self.is_loading() {
            return popup.pb(scaled(ROW_HEIGHT));
        }
        popup.child(
            div()
                .flex()
                .items_center()
                .id("menu-progress")
                .test_support()
                .h(scaled(ROW_HEIGHT))
                .px(scaled(GROUP_GAP))
                .gap(scaled(ICON_GAP))
                .rounded(cx.theme().radius)
                .bg(cx.theme().popover)
                .text_color(cx.theme().muted_foreground)
                .body_text()
                .child(Spinner::new().xsmall())
                .child(locale.text(text::MENU_LOADING_MORE)),
        )
    }
}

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
        for (name, command) in local_actions(MenuKind::Folder, Some(true), false, false) {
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
                use gpui_kit::component::ActiveTheme;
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
        .child(icon.render(enabled))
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
                    let selection = selection.clone();
                    let keyboard = selection.clone();
                    let up = menu_focus.clone();
                    let down = menu_focus;
                    button
                        .on_action(move |_: &SelectUp, window, cx| {
                            up.focus(window, cx);
                            cx.propagate();
                        })
                        .on_action(move |_: &SelectDown, window, cx| {
                            down.focus(window, cx);
                            cx.propagate();
                        })
                        .on_action(move |_: &Confirm, window, cx| {
                            keyboard.run(Command::Run(choice), window, cx);
                        })
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            selection.run(Command::Run(choice), window, cx)
                        })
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

    fn toolbar(
        &self,
        actions: &[ToolbarAction],
        width: Pixels,
        menu_focus: FocusHandle,
    ) -> PopupMenuItem {
        let selection = self.clone();
        let actions = actions.to_vec();
        PopupMenuItem::element(move |_, _| {
            div()
                .id("menu-toolbar")
                .test_support()
                .flex()
                .flex_1()
                .min_w_0()
                .max_w(width)
                .gap(scaled(TIGHT_GAP))
                .children(actions.iter().enumerate().map(|(index, action)| {
                    let ToolbarAction {
                        label,
                        command,
                        enabled,
                    } = *action;
                    let label = selection.locale.text(label);
                    let icon = RowIcon::local(command, selection.kind);
                    let selection = selection.clone();
                    Button::new(("menu-action", index))
                        .ghost()
                        .flex_grow_1()
                        .min_w_0()
                        .h_auto()
                        .px(scaled(INSET))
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
                                .flex_col()
                                .items_center()
                                .gap(scaled(TIGHT_GAP))
                                .min_w_0()
                                .text_center()
                                .child(icon.render(enabled))
                                .child(label),
                        )
                        .when(enabled, |button| {
                            let keyboard = selection.clone();
                            let up = menu_focus.clone();
                            let down = menu_focus.clone();
                            button
                                .on_action(move |_: &SelectUp, window, cx| {
                                    up.focus(window, cx);
                                    cx.propagate();
                                })
                                .on_action(move |_: &SelectDown, window, cx| {
                                    down.focus(window, cx);
                                    cx.propagate();
                                })
                                .on_action(move |_: &Confirm, window, cx| {
                                    keyboard.run(command, window, cx);
                                })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    selection.run(command, window, cx);
                                })
                        })
                }))
        })
        // A hidden icon opts this row out of the popup's shared leading column.
        .icon(Icon::empty().hidden().invisible())
        .disabled(true)
    }

    fn child_popup(
        &self,
        menu: PopupMenu,
        choice: MenuChoice,
        parent: String,
        heading: Option<String>,
        window: &Window,
        cx: &Context<PopupMenu>,
    ) -> PopupMenu {
        let selection = self.clone();
        let child = cx.weak_entity();
        let started = Cell::new(false);
        let load = PopupMenuItem::element(move |window, cx| {
            if !started.replace(true) {
                let selection = selection.clone();
                let child = child.clone();
                let heading = heading.clone();
                let parent = parent.clone();
                let rx = selection.actions.clone().unwrap().expand(choice);
                let timeout = cx.background_executor().timer(LOOKUP_LIMIT);
                window
                    .spawn(cx, async move |cx| {
                        let mut page = match select(
                            std::pin::pin!(rx.recv()),
                            std::pin::pin!(timeout),
                        )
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
                                if view
                                    .menu_session
                                    .as_ref()
                                    .is_none_or(|s| s.view.entity_id() != selection.menu)
                                {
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
                            popup.rebuild(window, cx, |menu, window, cx| {
                                let items = page.as_ref().map_or(&[][..], |p| p.items.as_slice());
                                let labels = items
                                    .iter()
                                    .map(|item| item.label.as_str())
                                    .chain(heading.as_deref());
                                let size = MenuSize::child(window, cx, labels);
                                let mut menu = size.apply(menu);
                                if let Some(title) = heading {
                                    let wrap = size.wrap(window, &title);
                                    menu = menu.item(command_row(
                                        title,
                                        false,
                                        false,
                                        RowIcon::Empty,
                                        wrap,
                                        RowHint::None,
                                    ));
                                }
                                let Some(page) = page.filter(|p| !p.items.is_empty()) else {
                                    return menu
                                        .label(selection.locale.text(text::MENU_UNAVAILABLE));
                                };
                                selection.append(menu, &page.items, &size, window, cx)
                            });
                        });
                    })
                    .detach();
            }
            layout::label().child(selection.locale.text(text::MENU_LOADING))
        });
        MenuSize::child(window, cx, std::iter::empty())
            .apply(menu)
            .item(load.disabled(true))
    }

    fn append(
        &self,
        mut menu: PopupMenu,
        items: &[MenuItem],
        size: &MenuSize,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        for item in items {
            let Some(choice) = item.choice.filter(|c| c.request_id == self.menu.as_u64()) else {
                continue;
            };
            let label = item.label.clone();
            let wrap = size.wrap(window, &label);
            if item.separator_before {
                menu = menu.separator()
            }
            if item.submenu && item.enabled && self.actions.is_some() {
                // The child is constructed now but first rendered only when its row opens.
                let selection = self.clone();
                let icon = artwork::submenu_icon(item);
                let parent = item.visibility_key.clone();
                // The kit keeps submenu triggers on a single line. For an
                // oversized trigger expose the full caption inside the child.
                let heading = wrap.map(|_| label.clone());
                menu = menu.submenu_with_icon(
                    Some(icon),
                    label,
                    window,
                    cx,
                    move |menu, window, cx| {
                        platform::redraw_on_change(&cx.entity(), window, cx);
                        selection.child_popup(
                            menu,
                            choice,
                            parent.clone(),
                            heading.clone(),
                            window,
                            cx,
                        )
                    },
                );
            } else {
                // Partial snapshots retain their original token. Reuse a live
                // row's artwork instead of decoding it again on every rebuild.
                let icon = if cx.entity_id() == self.menu {
                    self.icons
                        .borrow_mut()
                        .entry(choice.token)
                        .or_insert_with(|| {
                            RowIcon::provided(item, choice, self.actions.as_ref(), cx)
                        })
                        .clone()
                } else {
                    RowIcon::provided(item, choice, self.actions.as_ref(), cx)
                };
                let focus = menu.focus_handle(cx);
                menu = menu.item(if item.provisional && item.preview_slot != 0 {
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
        }
        menu
    }
}

impl Contents {
    pub(super) fn append_to(
        &mut self,
        view: &Entity<PopupMenu>,
        start: usize,
        selection: &Selection,
        window: &mut Window,
        cx: &mut App,
    ) {
        let rows = &self.shown[start..];
        let size = MenuSize::measure(
            window,
            cx,
            self.width,
            rows.iter().map(|row| row.label.as_str()),
        )
        .with_footer(window);
        self.width = size.width;
        // The kit's builder takes ownership of the menu. Borrow an empty
        // value during the swap: rebuilding would clear keyboard selection
        // and destroy any open submenu. Only the original view is displayed.
        PopupMenu::build(window, cx, |spare, window, cx| {
            view.update(cx, |popup, cx| {
                let menu = std::mem::replace(popup, spare);
                let menu = selection.append(size.apply(menu), rows, &size, window, cx);
                cx.notify();
                std::mem::replace(popup, menu)
            })
        });
    }

    pub(super) fn render(
        &mut self,
        selection: &Selection,
        mut menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let mut rows = self
            .groups
            .first()
            .map(|_| self.provider_rows(0).cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        rows.extend_from_slice(&self.shown);
        let toolbar: Vec<_> = self
            .toolbar
            .iter()
            .copied()
            .filter(|item| command_visible(&self.hidden, item.label.id()))
            .collect();
        let first: Vec<_> = self
            .first
            .iter()
            .copied()
            .filter(|(name, _)| command_visible(&self.hidden, name.id()))
            .collect();
        retain_visible(&mut rows, &self.hidden, !first.is_empty());
        let labels = first
            .iter()
            .map(|(name, _)| selection.locale.text(*name))
            .chain(rows.iter().map(|i| i.label.as_str()));
        let any = !toolbar.is_empty() || !first.is_empty() || !rows.is_empty();
        let status = self
            .status()
            .or_else(|| (!any && self.pending == 0).then_some(text::MENU_UNAVAILABLE))
            .map(|message| selection.locale.text(message));
        let toolbar_labels = toolbar
            .iter()
            .map(|action| selection.locale.text(action.label));
        let toolbar_width = layout::toolbar_width(window, toolbar_labels);
        let size = MenuSize::root(window, cx, toolbar_width, labels.chain(status));
        let size = if self.groups.len() > 1 {
            size.with_footer(window)
        } else {
            size
        };
        self.width = size.width;
        let focus = menu.focus_handle(cx);
        menu = size.apply(menu);
        if !toolbar.is_empty() {
            menu = menu.item(selection.toolbar(&toolbar, toolbar_width, focus));
            if !first.is_empty() || !rows.is_empty() {
                menu = menu.separator();
            }
        }
        for &(message, command) in &first {
            let label = selection.locale.text(message);
            let enabled = match command {
                Command::File(FileAction::Paste) => selection.can_paste,
                Command::Analyze => selection.can_analyze,
                _ => true,
            };
            menu = menu.item(selection.row(
                label.into(),
                enabled,
                false,
                command,
                RowIcon::local(command, selection.kind),
                size.wrap(window, label),
            ));
        }
        menu = selection.append(menu, &rows, &size, window, cx);
        if let Some(label) = status {
            if any {
                menu = menu.separator();
            }
            menu = menu.item(command_row(
                label.into(),
                false,
                false,
                RowIcon::Empty,
                size.wrap(window, label),
                RowHint::None,
            ));
        }
        menu
    }
}
