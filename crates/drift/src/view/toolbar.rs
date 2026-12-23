use super::*;

const COPY_SIZE: Pixels = px(24.);

impl Explorer {
    fn control(id: &'static str, title: &'static str, image: IconName) -> Button {
        Button::new(id)
            .ghost()
            .icon(image)
            .small()
            .tooltip(title)
            .accessibility_label(title)
    }

    pub(super) fn completion_popup(
        &self,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let menu = self.completion.as_ref().unwrap();
        let input = self.address.read(cx);
        let x = input
            .range_to_bounds(&input.selected_range())
            .map_or(p.title_inset(), |b| b.left());
        let height = ROW_HEIGHT * p.zoom;
        let mut popup = div()
            .id("folder-choices")
            .occlude()
            .w(px(300.) * p.zoom)
            .p(INSET)
            .rounded(GROUP_GAP)
            .bg(p.paper)
            .border_1()
            .border_color(p.line)
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.completion = None;
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            });
        if let Some(message) = menu.status() {
            popup = popup.child(
                horizontal()
                    .h(height)
                    .px(PANE_INSET)
                    .text_color(p.dim)
                    .child(self.locale.text(message)),
            );
        } else {
            let count = menu.choices.len();
            let rows = uniform_list(
                "folder-options",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let Some(menu) = &this.completion else {
                        return vec![];
                    };
                    range
                        .filter_map(|i| {
                            let name = menu.choices.get(i)?.clone();
                            Some(
                                list_row(p, menu.selected == i, false)
                                    .id(("folder-option", i))
                                    .role(Role::MenuItem)
                                    .aria_label(name.clone())
                                    .h(height)
                                    .px(PANE_INSET)
                                    .gap(GROUP_GAP)
                                    .rounded(ROW_RADIUS)
                                    .hover(|s| s.bg(p.states.hover))
                                    .active(|s| s.bg(p.states.pressed))
                                    .child(icon(IconName::FolderClosed))
                                    .child(name_label(p.name_end).flex_1().child(name))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.choose_folder(i, window, cx);
                                        cx.stop_propagation();
                                    }))
                                    .test_support(),
                            )
                        })
                        .collect()
                }),
            )
            .track_scroll(&menu.scroll)
            .w_full()
            .h(height * count.min(8) as f32);
            popup = popup.child(rows);
        }
        deferred(
            anchored()
                .position(point(x, p.title_height() - INSET))
                .snap_to_window_with_margin(INSET)
                .child(popup.test_support()),
        )
        .with_priority(base::POPUP_PRIORITY)
    }

    fn title_input(&self, p: Palette, window: &Window, cx: &Context<Self>) -> AnyElement {
        let listing = self.active();
        let query = listing
            .field
            .as_ref()
            .filter(|_| self.page.is_none() && listing.is_query_tab());
        let input = query.map_or(&self.address, |field| &field.input);
        let editing = input.read(cx).focus_handle(cx).is_focused(window);
        let id = if query.is_some() {
            "query-bar"
        } else {
            "path-bar"
        };
        let bar = input_bar(id, editing, p)
            .occlude()
            .capture_any_mouse_down(cx.listener(Self::mouse_history))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .relative()
            .flex_1();
        if let Some(field) = query {
            return self.query_bar(bar, field, p, cx).into_any_element();
        }

        // Keep the canonical URI in the editor. A changing scan or a new
        // measurement must never replace a draft while the user is typing.
        if !editing
            && self.page.is_none()
            && let Some(a) = listing.analysis()
            && let Some(session) = self.session.active_tab().and_then(|tab| tab.analysis())
        {
            let title = self.analysis_title(session);
            let status = a.address_status(self.locale);
            return bar
                .group("path-actions")
                .items_center()
                .child(
                    horizontal()
                        .id("path")
                        .aria_label(format!("{title} · {status}"))
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .gap(GROUP_GAP)
                        .cursor_text()
                        .child(div().min_w_0().truncate().child(title))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p.dim)
                                .secondary_text()
                                .child(status),
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.edit_address(window, cx)))
                        .test_support(),
                )
                .child(
                    div()
                        .size(COPY_SIZE)
                        .when(!matches!(self.notice, Some(Notice::Copied)), |el| {
                            el.invisible()
                                .group_hover("path-actions", |el| el.visible())
                        })
                        .child(self.copy_control(cx)),
                )
                .test_support()
                .into_any_element();
        }

        let address = div()
            .id("address")
            .h_full()
            .cursor_text()
            .min_w_0()
            .flex_1()
            .relative()
            .overflow_hidden()
            .on_mouse_move(cx.listener(Self::address_move))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over && this.address_hover.take().is_some() {
                    cx.notify();
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                let input = this.address.read(cx);
                this.address_pressed = event.button == MouseButton::Left
                    && !event.modifiers.shift
                    && !input.focus_handle(cx).is_focused(window)
                    && input.selected_range().is_empty();
            }))
            .on_click(cx.listener(Self::address_click))
            .when_some(self.address_hover.clone(), |el, range| {
                let input = self.address.clone();
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, cx| {
                            if let Some(bounds) = input.read(cx).range_to_bounds(&range) {
                                window.paint_quad(
                                    fill(bounds.dilate(px(2.)), p.states.hover)
                                        .corner_radii(ROW_RADIUS),
                                );
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .child(bar_input(&self.address).id("path").aria_label(
                if self.internal_address().is_some() {
                    self.locale.text(text::ADDRESS_LABEL)
                } else {
                    self.locale.text(text::PATH_LABEL)
                },
            ))
            .when_some(
                self.address_hover.clone().filter(|_| !editing),
                |el, range| {
                    let input = self.address.clone();
                    el.child(
                        canvas(
                            move |_, window, cx| {
                                input.read(cx).range_to_bounds(&range).map(|bounds| {
                                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                })
                            },
                            |_, region, window, _| {
                                if let Some(hitbox) = region {
                                    window.set_cursor_style(CursorStyle::PointingHand, &hitbox)
                                }
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                },
            );
        bar.group("path-actions")
            .child(address)
            // Keep the input width and scroll offset stable across hover and edit.
            .child(div().w(COPY_SIZE).flex_shrink_0())
            .when(!editing, |bar| {
                bar.child(self.path_copy(design::INPUT_PADDING.pixels(&p.design), cx))
            })
            .test_support()
            .into_any_element()
    }

    pub(super) fn toolbar(
        &self,
        p: Palette,
        tab_width: Pixels,
        show_keys: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        // Only the buttons block the native drag region above the tab list.
        let leading = if self.page.is_some() {
            div().child(
                Self::control(
                    "toolbar-back",
                    self.locale.text(text::TABS_BACK_TOOLTIP),
                    IconName::ArrowLeft,
                )
                .on_click(cx.listener(|this, _, w, cx| this.show_page(None, w, cx))),
            )
        } else {
            self.add_trigger(show_keys, p, cx)
        };
        let inset = p.title_inset();
        // Own the spacing here so optional groups never consume the edge
        // inset. Empty gaps remain part of the native window drag region.
        let controls = horizontal()
            .flex_1()
            .h_full()
            .px(inset)
            .gap(inset)
            // Balance the bottom border reserved by TitleBar.
            .pt(px(1.))
            .when(
                self.settings.values.show_navigation_buttons && self.page.is_none(),
                |bar| {
                    let tab = self.session.active_tab().unwrap();
                    let nav = tab.navigation();
                    let mut group = horizontal()
                        .flex_shrink_0()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    for (id, action, icon, enabled) in [
                        (
                            "history-back",
                            Control::Back,
                            IconName::ArrowLeft,
                            nav.is_some_and(|n| n.cursor > 0),
                        ),
                        (
                            "history-forward",
                            Control::Forward,
                            IconName::ArrowRight,
                            nav.is_some_and(|n| n.cursor as usize + 1 < n.history.len()),
                        ),
                    ] {
                        group = group.child(keys::toolbar_button(
                            id,
                            action,
                            icon,
                            self,
                            None,
                            (!enabled).then_some(""),
                            cx,
                        ));
                    }
                    bar.child(group)
                },
            )
            .child(self.title_input(p, window, cx))
            .when(crate::settings::update::Updates::ready(cx), |bar| {
                bar.child(
                    horizontal()
                        .occlude()
                        .flex_shrink_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            update_button(
                                "update-available",
                                self.locale.text(text::UPDATE_TITLE),
                                p,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.show_page(Some(InternalPage::About), w, cx)
                            })),
                        ),
                )
            });

        TitleBar::new()
            .bg(transparent_black())
            .border_color(transparent_black())
            .h(p.title_height())
            .pl_0()
            .child(
                horizontal()
                    .id("window-drag")
                    .w(tab_width)
                    .flex_shrink_0()
                    .h_full()
                    .px(inset)
                    .justify_between()
                    .child(
                        leading
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    )
                    .when(self.page.is_none(), |bar| {
                        bar.child(self.search_button(show_keys, p, cx))
                    })
                    .test_support(),
            )
            .child(controls)
    }

    fn copy_control(&self, cx: &Context<Self>) -> Button {
        let copied = matches!(self.notice, Some(Notice::Copied));
        Self::control(
            "copy",
            if self.internal_address().is_some() {
                if copied {
                    self.locale.text(text::ADDRESS_COPY_DONE)
                } else {
                    self.locale.text(text::ADDRESS_COPY)
                }
            } else if copied {
                self.locale.text(text::PATH_COPY_DONE)
            } else {
                self.locale.text(text::PATH_COPY_FULL)
            },
            if copied {
                IconName::Check
            } else {
                IconName::Copy
            },
        )
        .on_click(cx.listener(|this, _, window, cx| {
            if let Some(uri) = this.internal_address() {
                this.copy_text(crate::filesystem::ClipboardText::Text(&uri.to_string()), cx);
            } else {
                this.dispatch(Intent::CopyPath(Empty {}), window, cx);
            }
        }))
    }

    fn path_copy(&self, padding: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
        let input = self.address.clone();
        let copied = matches!(self.notice, Some(Notice::Copied));
        let button = self.copy_control(cx);
        // Lay out after the input so a location change or resize uses the
        // current frame's glyph positions, including horizontal scrolling.
        canvas(
            move |bounds, window, cx| {
                let state = input.read(cx);
                let end = state.text().len();
                let right = state
                    .range_to_bounds(&(end..end))
                    .map_or(bounds.right(), |b| b.right() + ICON_GAP + COPY_SIZE)
                    .min(bounds.right());
                let mut overlay = horizontal()
                    .w(right - bounds.left())
                    .h(bounds.size.height)
                    .justify_end()
                    .child(
                        div()
                            .size(COPY_SIZE)
                            .when(!copied, |el| {
                                el.invisible()
                                    .group_hover("path-actions", |el| el.visible())
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .id("copy-slot")
                            .cursor_default()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(button),
                    )
                    .into_any_element();
                overlay.layout_as_root(bounds.size.into(), window, cx);
                overlay.prepaint_at(bounds.origin, window, cx);
                overlay
            },
            |_, mut overlay, window, cx| overlay.paint(window, cx),
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left(padding)
        .right(padding)
    }
}
