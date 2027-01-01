use super::*;

const COPY_SIZE: Pixels = px(24.);

impl Explorer {
    pub(super) fn control(id: &'static str, title: &'static str, image: IconName) -> Button {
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
        let menu = self.address.completion().unwrap();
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
                this.address.dismiss();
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
                    let Some(menu) = this.address.completion() else {
                        return vec![];
                    };
                    range
                        .filter_map(|i| {
                            let name = menu.choices.get(i)?.clone();
                            Some(
                                RowFill::resolve(menu.selected == i, false)
                                    .row(p)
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

    pub(super) fn title_field(
        id: &'static str,
        editing: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        input_bar(id, editing, p)
            .occlude()
            .capture_any_mouse_down(cx.listener(Self::mouse_history))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .relative()
            .flex_1()
    }

    fn title_input(
        &self,
        p: Palette,
        show_keys: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let listing = self.active();
        let query = listing
            .field
            .as_ref()
            .filter(|_| self.page.is_none() && listing.is_query_tab());
        if let Some(field) = query {
            return self.query_bar(field, p, window, cx).into_any_element();
        }
        let editing = self
            .address
            .input()
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        // Reserve the same trailing space when the badge is hidden. Clamp the
        // copy overlay to this inset as well, even for a scrolled path.
        let right = p.design.input_padding + keys::SLOT * p.zoom + ICON_GAP;
        let mut bar = Self::title_field("path-bar", editing, p, cx).pr(right);
        if show_keys && let Some(binding) = self.settings.keyboard.map.badge(Control::Address) {
            bar = bar.child(
                horizontal()
                    .absolute()
                    .right(p.design.input_padding)
                    .h_full()
                    .child(keys::badge("address-key", binding, false, p)),
            );
        }

        if !editing
            && self.page.is_none()
            && let Some(c) = self
                .tabs
                .active_tab()
                .and_then(|t| t.collection())
                .and_then(|s| s.collection.as_ref())
        {
            return bar
                .child(div().flex_1().min_w_0().truncate().child(c.title.clone()))
                .into_any_element();
        }
        let analysis = listing.analysis().filter(|_| self.page.is_none());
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
                if !over && this.address.leave() {
                    cx.notify();
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.address.press(event, window, cx);
            }))
            .on_click(cx.listener(Self::address_click))
            .when_some(self.address.hover(), |el, range| {
                let input = self.address.input().clone();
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
            .child(bar_input(self.address.input()).id("path").aria_label(
                if analysis.is_none() && self.internal_address().is_some() {
                    self.locale.text(text::ADDRESS_LABEL)
                } else {
                    self.locale.text(text::PATH_LABEL)
                },
            ))
            .when_some(self.address.hover().filter(|_| !editing), |el, range| {
                let input = self.address.input().clone();
                el.child(
                    canvas(
                        move |_, window, cx| {
                            input
                                .read(cx)
                                .range_to_bounds(&range)
                                .map(|bounds| window.insert_hitbox(bounds, HitboxBehavior::Normal))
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
            });
        let field = bar
            .group("path-actions")
            .child(address)
            // Keep the input width and scroll offset stable across hover and edit.
            .child(div().w(COPY_SIZE).flex_shrink_0())
            .when(!editing, |bar| {
                bar.child(self.path_copy(p.design.input_padding, right, cx))
            })
            .test_support();
        if let Some(analysis) = analysis {
            self.analysis_controls(analysis, field.into_any_element(), p, window, cx)
        } else {
            field.into_any_element()
        }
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
                    let group = horizontal()
                        .flex_shrink_0()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(
                            [keys::Tool::Back, keys::Tool::Forward]
                                .map(|tool| self.toolbar_button(tool, None, cx)),
                        );
                    bar.child(group)
                },
            )
            .child(self.title_input(p, show_keys, window, cx))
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

    pub(super) fn copy_control(&self, cx: &Context<Self>) -> Button {
        let copied = matches!(self.feedback.notice(), Some(Notice::Copied));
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

    pub(super) fn copy_slot(&self, cx: &Context<Self>) -> Stateful<Div> {
        let copied = matches!(self.feedback.notice(), Some(Notice::Copied));
        div()
            .size(COPY_SIZE)
            .flex_shrink_0()
            .when(!copied, |el| {
                el.invisible()
                    .group_hover("path-actions", |el| el.visible())
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .id("copy-slot")
            .cursor_default()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(self.copy_control(cx))
    }

    fn path_copy(
        &self,
        left: Pixels,
        right: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let input = self.address.input().clone();
        let button = self.copy_slot(cx);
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
                    .child(button)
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
        .left(left)
        .right(right)
    }
}
