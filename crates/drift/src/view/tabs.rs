//! The session owns tab identities and locations. Only visible rows need icons and captions.
use super::*;
use drift_core::v1::{MoveTab, TabHint, placement_preview::Effect};

type ButtonPosition<T> = std::rc::Rc<std::cell::Cell<Option<T>>>;

#[derive(Default)]
pub(crate) struct TabButtons {
    pub add: ButtonPosition<Point<Pixels>>,
    pub close: ButtonPosition<(u64, Point<Pixels>)>,
}

impl Explorer {
    pub(super) fn tab_target(&self, tab_id: u64, at: Point<Pixels>) -> Option<MoveTab> {
        let scroll = self.tab_scroll.0.borrow();
        let viewport = scroll.base_handle.bounds();
        if !viewport.contains(&at) {
            return None;
        }
        let y = at.y - viewport.top() - scroll.base_handle.offset().y;
        let height = TWO_LINE_HEIGHT * self.settings.scale();
        let row = (f32::from(y) / f32::from(height)) as usize;
        let gap = if let Some(target) = self.session.tabs.get(row) {
            let center = height * (row as f32 + 0.5);
            // A drop exactly on an adjacent row's centre moves past that row.
            let after = if (y - center).abs() <= px(0.5) {
                self.session.tabs[..row].iter().any(|tab| tab.id == tab_id)
            } else {
                y > center
            };
            if target.id == tab_id {
                return None;
            }
            row + usize::from(after)
        } else {
            self.session.tabs.len()
        };
        let movement = MoveTab {
            tab_id,
            gap: gap as u64,
        };
        let preview = self.session.tab_placement(movement)?.preview();
        (preview.effect() == Effect::Move).then_some(movement)
    }

    fn drop_tab(&mut self, source: &DragSource, window: &mut Window, cx: &mut Context<Self>) {
        if let DragSource::Tab(id) = *source
            && let Some(movement) = self.tab_target(id, window.mouse_position())
        {
            self.dispatch(Intent::MoveTab(movement), window, cx);
        }
        self.clear_drag();
        cx.notify();
    }

    pub(super) fn vertical_tabs(
        &self,
        p: Palette,
        width: Pixels,
        height: Pixels,
        show_keys: bool,
        cx: &Context<Self>,
    ) -> Div {
        let page = self.page;
        let (id, label, scroll, count) = if page.is_some() {
            (
                "categories",
                self.locale.text(text::SETTINGS_CATEGORIES),
                &self.category_scroll,
                pages::CATEGORIES.len(),
            )
        } else {
            (
                "tabs",
                self.locale.text(text::SETTINGS_TABS),
                &self.tab_scroll,
                self.session.tabs.len(),
            )
        };
        let selected = match page {
            Some(page) => category_index(page),
            None => self
                .session
                .tabs
                .iter()
                .position(|t| t.id == self.session.active_tab_id),
        };
        // Reveal on shrink, but allow manual scrolling past the active row on repaint.
        let previous = scroll.0.borrow().base_handle.bounds().size.height;
        if previous > height + px(0.5) {
            scroll.scroll_to_item(selected.unwrap_or(0), ScrollStrategy::Nearest);
        }
        let occupied = TWO_LINE_HEIGHT * p.zoom * count as f32;
        let drop = self
            .tab_drop
            .filter(|_| page.is_none() && cx.has_active_drag());
        // The overlay scrollbar intercepts clicks across its entire track.
        let close_inset = if occupied > height {
            SCROLLBAR_GUTTER
        } else {
            PANE_INSET
        };
        let rows = uniform_list(
            "tab-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| match page {
                        Some(active) => this.category_tab(pages::CATEGORIES[i], active, p, cx),
                        None => this.session_tab(i, show_keys, close_inset, p, cx),
                    })
                    .collect()
            }),
        )
        .track_scroll(scroll)
        .size_full();
        let list = div()
            .id(id)
            .role(Role::TabList)
            .aria_label(label)
            .when(page.is_none(), |el| el.on_drop(cx.listener(Self::drop_tab)))
            .relative()
            .flex_shrink_0()
            .w_full()
            .h(height)
            .child(rows)
            .when_some(selected, |strip, index| {
                // Paint outside the list's clip so the first tab can curve into the header.
                let scroll = scroll.clone();
                strip.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let offset = scroll.0.borrow().base_handle.offset().y;
                            let top = bounds.top() + TWO_LINE_HEIGHT * p.zoom * index + offset;
                            let bottom =
                                top + TWO_LINE_HEIGHT * p.zoom - design::ROW_GAP.pixels(&p.design);
                            for (y, direction) in [(top, -1.), (bottom, 1.)] {
                                if (bounds.top()..=bounds.bottom()).contains(&y) {
                                    tab_corner(point(bounds.right(), y), direction, p, window);
                                }
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .when(occupied < height && !cx.has_active_drag(), |strip| {
                strip.child(
                    div()
                        .id("tab-blank")
                        .absolute()
                        .left_0()
                        .right(INSET)
                        .top(occupied)
                        .bottom_0()
                        .window_control_area(WindowControlArea::Drag)
                        .test_support(),
                )
            })
            .when_some(drop, |strip, movement| {
                let offset = scroll.0.borrow().base_handle.offset().y;
                let y = TWO_LINE_HEIGHT * p.zoom * movement.gap as f32 + offset;
                strip.child(
                    div()
                        .id("tab-gap")
                        .absolute()
                        .left(PANE_INSET)
                        .right(PANE_INSET)
                        .top((y - px(2.)).clamp(px(0.), (height - px(4.)).max(px(0.))))
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(p.accent)
                        .test_support(),
                )
            })
            .vertical_scrollbar(scroll)
            .test_support();
        div()
            .flex()
            .flex_col()
            .w(width)
            .h_full()
            .flex_shrink_0()
            .child(list)
            .child(self.mode_button(cx))
    }

    fn mode_button(&self, cx: &Context<Self>) -> Div {
        let (id, name, tooltip, symbol, next) = if self.page.is_some() {
            (
                "back-to-files",
                self.locale.text(text::TABS_BACK),
                self.locale.text(text::TABS_BACK_TOOLTIP).to_owned(),
                IconName::ArrowLeft,
                None,
            )
        } else {
            (
                "settings",
                self.locale.text(text::TABS_SETTINGS),
                keys::title(self, Control::Settings),
                IconName::Settings,
                Some(InternalUri::Settings),
            )
        };
        horizontal()
            .h(tab_footer_height() * self.settings.scale())
            .flex_shrink_0()
            .px(PANE_INSET)
            .child(
                Button::new(id)
                    .ghost()
                    .w_full()
                    .h(FOOTER_BUTTON_HEIGHT * self.settings.scale())
                    .accessibility_label(name)
                    .tooltip(tooltip)
                    .child(
                        horizontal()
                            .w_full()
                            .gap(ICON_GAP)
                            .child(marker_slot().child(icon(symbol)))
                            .child(div().min_w_0().truncate().child(name)),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| this.show_page(next, w, cx))),
            )
    }

    fn category_tab(
        &self,
        page: InternalUri,
        active: InternalUri,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let (name, symbol) = pages::label(page, self.locale);
        tab_row(
            page.as_str(),
            name,
            page == active,
            p,
            |target| {
                target
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.bg(p.selected))
                    .child(marker_slot().child(icon(symbol).text_color(p.dim)))
                    .child(div().flex_1().truncate().child(name))
                    .tooltip(move |w, cx| Tooltip::new(name).build(w, cx))
                    .on_click(cx.listener(move |this, _, w, cx| this.show_page(Some(page), w, cx)))
            },
            None,
        )
    }

    fn session_tab(
        &self,
        index: usize,
        show_keys: bool,
        close_inset: Pixels,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let tab = &self.session.tabs[index];
        let id = tab.id;
        let active = id == self.session.active_tab_id;
        let recent = matches!(tab.load, Some(Load::Recent(_)));
        let symbol = if recent {
            gpui_kit::assets::IconName::Clock
        } else {
            gpui_kit::assets::IconName::Search
        };
        let folder =
            (!tab.is_virtual()).then(|| tab.location().and_then(path).expect("filesystem tab"));
        let query = self
            .listings
            .get(&id)
            .and_then(|v| v.search.as_ref())
            .map(|s| s.query.clone())
            .unwrap_or_default();
        let full = if let Some(folder) = &folder {
            folder.to_string_lossy().into_owned()
        } else if recent {
            self.locale.text(text::SETTINGS_HISTORY).to_owned()
        } else if query.is_empty() {
            self.locale.text(text::SEARCH_GLOBAL).to_owned()
        } else {
            text::search_tab_label(self.locale, query.as_str())
        };
        let hint = TabHint {
            index: index as u32,
            active,
            control: show_keys,
            can_open_terminal: active && show_keys && self.terminal_target().is_some(),
            always_show_number: self.settings.values.always_show_tab_numbers,
        };
        let marker = self.tab_hint(id, hint, p, cx).unwrap_or_else(|| {
            marker_slot()
                .id(("tab-icon", id))
                .child(if let Some(folder) = &folder {
                    self.item_icon(folder, true, None, Probe::Folder, p)
                        .0
                        .into_any_element()
                } else {
                    icon(symbol).text_color(p.dim).into_any_element()
                })
                .test_support()
                .into_any_element()
        });
        let view = cx.entity();
        let drag_name = if recent {
            full.clone()
        } else if query.is_empty() {
            self.locale.text(text::SEARCH_GLOBAL).to_owned()
        } else {
            query.clone()
        };
        let caption = if let Some(folder) = &folder {
            Caption::Tab(id).folder(folder, label(folder), self, p)
        } else {
            Caption::Tab(id).search(
                drag_name.clone(),
                !recent && !query.is_empty(),
                self.locale,
                p,
            )
        };
        let close = (self.session.tabs.len() > 1)
            .then(|| self.tab_close(id, active, show_keys, p, cx).mr(close_inset));
        tab_row(
            ("tab", id),
            full.clone(),
            active,
            p,
            |target| {
                target
                    .when_some(folder.as_deref(), |el, path| {
                        Self::drop_target(el, path, p.selected, cx)
                    })
                    // The tab strip only consumes the ID. A folder tab may also
                    // offer its original native path to the shortcut destination.
                    .on_drag(DragSource::Tab(id), move |_, offset, window, cx| {
                        let preview = view.update(cx, |view, cx| {
                            if let Some(folder) = &folder {
                                view.begin_shortcut(crate::tree::shortcut(folder), cx);
                                let mut preview =
                                    DragPreview::new(view, folder, offset, window.scale_factor());
                                preview.tab_strip = Some(view.tab_scroll.clone());
                                preview
                            } else {
                                view.clear_drag();
                                DragPreview {
                                    name: drag_name.clone(),
                                    locale: view.locale,
                                    item: PreviewItem::Virtual(symbol),
                                    offset,
                                    tab_strip: None,
                                }
                            }
                        });
                        cx.new(|_| preview)
                    })
                    .tooltip(move |w, cx| path_tooltip(full.clone(), w, cx))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.dispatch(Intent::ActivateTab(id), w, cx)
                    }))
                    .child(marker)
                    .child(caption)
                    .when(matches!(tab.load, Some(Load::Pending(_))), |el| {
                        el.child(Spinner::new().xsmall().color(p.dim))
                    })
                    .when(matches!(tab.load, Some(Load::Failed(_))), |el| {
                        el.child(icon(IconName::TriangleAlert).text_color(p.error))
                    })
            },
            close,
        )
        .when(
            cx.has_active_drag() && self.tab_drop.is_some_and(|m| m.tab_id == id),
            |row| row.opacity(0.45),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _, w, cx| this.dispatch(Intent::CloseTab(id), w, cx)),
        )
    }

    fn tab_hint(
        &self,
        id: u64,
        hint: TabHint,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let binding = hint.binding(&self.settings.keyboard.map)?;
        let badge = keys::badge(("tab-key", id), binding, hint.active, p);
        if binding.command() != Control::Terminal {
            return Some(badge);
        }
        let title = keys::title(self, binding.command());
        let request = self.active().request_id;
        Some(
            horizontal()
                .id(("tab-terminal", id))
                .role(Role::Button)
                .aria_label(title.clone())
                .tooltip(move |w, cx| Tooltip::new(title.clone()).build(w, cx))
                .flex_col()
                .justify_center()
                .w(keys::SLOT * p.zoom)
                .h(TWO_LINE_HEIGHT * p.zoom - ROW_GAP)
                .flex_shrink_0()
                .rounded(ROW_RADIUS)
                .hover(|el| el.bg(p.hover))
                .child(
                    div()
                        .id(("terminal-icon", id))
                        .size(ICON_SIZE * p.zoom)
                        .child(
                            Icon::new(gpui_kit::assets::IconName::SquareTerminal)
                                .size(ICON_SIZE * p.zoom),
                        )
                        .test_support(),
                )
                .child(badge)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, w, cx| {
                    cx.stop_propagation();
                    if this.session.active_tab_id == id && this.active().request_id == request {
                        this.invoke_control(Control::Terminal, None, w, cx);
                    }
                }))
                .test_support()
                .into_any_element(),
        )
    }

    fn tab_close(
        &self,
        id: u64,
        active: bool,
        show_keys: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let shortcut = self.settings.keyboard.map.badge(Control::CloseTab);
        let close = Button::new(("close", id))
            .ghost()
            .xsmall()
            .map(|button| {
                if active
                    && show_keys
                    && let Some(shortcut) = shortcut
                {
                    button
                        .size_5()
                        .p_0()
                        .child(keys::badge(("close-key", id), shortcut, true, p))
                } else {
                    button.icon(IconName::Close)
                }
            })
            .accessibility_label(control_name(self.locale, Control::CloseTab))
            .when(active, |button| {
                button.tooltip(keys::title(self, Control::CloseTab))
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                cx.stop_propagation();
                if active {
                    if this.session.active_tab_id == id {
                        this.invoke_control(Control::CloseTab, None, w, cx);
                    }
                } else {
                    this.dispatch(Intent::CloseTab(id), w, cx)
                }
            }));
        // Reserve the close button's width even while it is hidden.
        let button = self.tab_buttons.close.clone();
        div()
            .flex_shrink_0()
            .when(active, |el| {
                el.on_children_prepainted(move |bounds, _, _| {
                    button.set(bounds.first().map(|b| (id, b.center())));
                })
            })
            .when(
                !active && !self.settings.values.always_show_close_buttons,
                |el| el.invisible().group_hover("tab-row", |el| el.visible()),
            )
            .child(close)
    }
}

fn marker_slot() -> Div {
    horizontal()
        .size(scaled(keys::SLOT))
        .justify_center()
        .flex_shrink_0()
}

// The tab and workspace already have a border. Painting a translucent stroke
// across either one darkens the join. Use two concentric, opaque fills instead.
fn tab_corner(at: Point<Pixels>, direction: f32, p: Palette, window: &mut Window) {
    let radius = window.pixel_snap(design::PANE_RADIUS.pixels(&p.design));
    if radius == px(0.) {
        return;
    }
    let at = window.pixel_snap_point(at);
    let width = window.pixel_snap(DIVIDER_WIDTH);
    let center = at + point(-radius - width, radius * direction);
    let inside = at - point(px(0.), width * direction);
    for (r, color) in [
        (radius, p.paper.blend(p.tab_border)),
        (radius + width, p.paper),
    ] {
        let mut path = PathBuilder::fill();
        path.move_to(center - point(px(0.), r * direction));
        path.arc_to(
            point(r, r),
            px(0.),
            false,
            direction > 0.,
            center + point(r, px(0.)),
        );
        path.line_to(point(inside.x, center.y));
        path.line_to(inside);
        path.line_to(point(center.x, inside.y));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

// The surface owns the hover and selection paint. Only the main target
// activates the tab, so a close control never activates the wrong folder.
fn tab_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    p: Palette,
    populate: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
    close: Option<Div>,
) -> Div {
    // A shortcut badge and the centered icon share a fixed-width slot.
    let marker_padding = (keys::SLOT - ICON_SIZE) * p.zoom * 0.5;
    let target = horizontal()
        .id(id)
        .role(Role::Tab)
        .aria_label(label)
        .aria_selected(active)
        .flex_1()
        .h_full()
        .pl(PANE_INSET - marker_padding)
        .gap(ICON_GAP - marker_padding)
        .body_text()
        .text_color(p.ink);
    let body = horizontal()
        .relative()
        .size_full()
        .when(active, |body| {
            let radius = design::ROW_RADIUS.pixels(&p.design);
            body.child(
                row_background(p)
                    .rounded_tl(radius)
                    .rounded_bl(radius)
                    .bg(p.paper)
                    .border_t(DIVIDER_WIDTH)
                    .border_l(DIVIDER_WIDTH)
                    .border_b(DIVIDER_WIDTH)
                    .border_color(p.tab_border),
            )
        })
        .child(populate(target).test_support())
        .when_some(close, |body, close| body.gap(TIGHT_GAP).child(close));
    horizontal()
        .group("tab-row")
        .w_full()
        .h(TWO_LINE_HEIGHT * p.zoom)
        .pl(PANE_INSET)
        .child(body)
}
