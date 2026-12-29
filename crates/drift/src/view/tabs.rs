//! The session owns tab identities and locations. Only visible rows need icons and captions.
use super::*;
use drift_core::v1::{MoveTab, TabHint};

type ButtonPosition<T> = std::rc::Rc<std::cell::Cell<Option<T>>>;
const TAB_ROW: &str = "tab-row";

#[derive(Default)]
pub(crate) struct TabButtons {
    pub add: ButtonPosition<Point<Pixels>>,
    pub close: ButtonPosition<(u64, Point<Pixels>)>,
    active_bounds: ButtonPosition<Bounds<Pixels>>,
}

#[derive(Clone, Copy)]
enum SideAction {
    Files,
    Settings,
    Category(InternalPage),
}

impl Explorer {
    // Reordering and opening a hovered tab must agree after scrolling and pixel snapping.
    pub(super) fn tab_at(&self, at: Point<Pixels>) -> Option<(usize, Pixels)> {
        let scroll = self.tab_scroll.0.borrow();
        let viewport = scroll.base_handle.bounds();
        if !viewport.contains(&at) {
            return None;
        }
        let y = at.y - viewport.top() - scroll.base_handle.offset().y;
        let height = scroll.base_handle.bounds_for_item(0)?.size.height;
        let row = (f32::from(y) / f32::from(height)) as usize;
        Some((row, y - height * (row as f32 + 0.5)))
    }

    pub(super) fn tab_target(&self, tab_id: u64, at: Point<Pixels>) -> Option<MoveTab> {
        let (row, offset) = self.tab_at(at)?;
        let gap = if let Some(target) = self.tabs.ordered().get(row) {
            // A drop exactly on an adjacent row's centre moves past that row.
            let after = if offset.abs() <= px(0.5) {
                self.tabs.ordered()[..row]
                    .iter()
                    .any(|tab| tab.id == tab_id)
            } else {
                offset > px(0.)
            };
            if target.id == tab_id {
                return None;
            }
            row + usize::from(after)
        } else {
            self.tabs.ordered().len()
        };
        let movement = MoveTab {
            tab_id,
            gap: gap as u64,
        };
        let preview = self.tabs.state().tab_placement(movement)?.preview();
        preview.changes_order().then_some(movement)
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
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let page = self.page.filter(|page| *page != InternalPage::OpenTabs);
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
                self.tabs.ordered().len(),
            )
        };
        let selected = match page {
            Some(page) => category_index(page),
            None => self
                .tabs
                .ordered()
                .iter()
                .position(|t| t.id == self.tabs.active_id()),
        };
        // Reveal on shrink, but allow manual scrolling past the active row on repaint.
        let previous = scroll.0.borrow().base_handle.bounds().size.height;
        if previous > height + px(0.5) {
            scroll.scroll_to_item(selected.unwrap_or(0), ScrollStrategy::Nearest);
        }
        let pitch = window.pixel_snap(TWO_LINE_HEIGHT * p.zoom);
        let occupied = pitch * count as f32;
        let drop = self
            .drag
            .tab_drop()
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
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                range
                    .map(|i| match page {
                        Some(_) => {
                            this.navigation_item(SideAction::Category(pages::CATEGORIES[i]), p, cx)
                        }
                        None => this.session_tab(i, window.modifiers(), close_inset, p, cx),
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
            .when_some(selected, |strip, _| {
                // Paint outside the list's clip so the first tab can curve into the header.
                let active = self.tab_buttons.active_bounds.clone();
                strip.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let Some(row) = active.take() else { return };
                            for (y, direction) in [(row.top(), -1.), (row.bottom(), 1.)] {
                                if (bounds.top()..=bounds.bottom()).contains(&y) {
                                    tab_corner(point(row.right(), y), direction, p, window);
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
                let y = pitch * movement.gap as f32 + offset;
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
            .child(self.mode_button(p, cx))
    }

    fn mode_button(&self, p: Palette, cx: &Context<Self>) -> Div {
        let action = if self.page.is_some() {
            SideAction::Files
        } else {
            SideAction::Settings
        };
        horizontal()
            .h(tab_footer_height() * p.zoom)
            .flex_shrink_0()
            .child(self.navigation_item(action, p, cx))
    }

    // Only category destinations participate in persistent selection and the active seam.
    fn navigation_item(&self, action: SideAction, p: Palette, cx: &Context<Self>) -> Div {
        let (id, name, symbol, tooltip, destination) = match action {
            SideAction::Settings => (
                "settings",
                self.locale.text(text::TABS_SETTINGS),
                icon(IconName::Settings),
                keys::title(self, Control::Settings),
                Some(InternalPage::Settings),
            ),
            SideAction::Files => (
                "back-to-files",
                self.locale.text(text::TABS_BACK),
                icon(IconName::ArrowLeft),
                self.locale.text(text::TABS_BACK_TOOLTIP).to_owned(),
                None,
            ),
            SideAction::Category(page) => {
                let (name, symbol) = pages::label(page, self.locale);
                (
                    page.as_str(),
                    name,
                    icon(symbol),
                    name.to_owned(),
                    Some(page),
                )
            }
        };
        let category = matches!(action, SideAction::Category(_));
        let selected = category && destination == self.page;
        let (row, target, feedback) = tab_row(
            id,
            name,
            selected.then_some(&self.tab_buttons.active_bounds),
            p,
            cx,
        );
        row.child(
            target
                .when(!category, |el| el.role(Role::Button))
                .pr(PANE_INSET)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.underline())
                // Focus consumes mouse-down on the way up. Keep the state
                // inside that target, which already starts at the row inset.
                .relative()
                .children(feedback.map(|layer| layer.left_0()))
                .child(marker_slot().child(symbol.text_color(p.dim)))
                .child(div().flex_1().truncate().child(name))
                .tooltip(move |w, cx| Tooltip::new(tooltip.clone()).build(w, cx))
                .on_click(cx.listener(move |this, _, w, cx| this.show_page(destination, w, cx)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.modifiers == Modifiers::default()
                        && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        this.show_page(destination, w, cx);
                    }
                }))
                .test_support(),
        )
    }

    fn session_tab(
        &self,
        index: usize,
        modifiers: Modifiers,
        close_inset: Pixels,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let tab = &self.tabs.ordered()[index];
        let id = tab.id;
        let active = id == self.tabs.active_id();
        let recent = tab.recent().is_some();
        let symbol = if tab.collection().is_some() {
            gpui_kit::assets::IconName::Layers
        } else if tab.analysis().is_some() {
            gpui_kit::assets::IconName::ChartPie
        } else if tab.is_trash() {
            gpui_kit::assets::IconName::Trash
        } else if recent {
            gpui_kit::assets::IconName::RotateCcwClock
        } else {
            gpui_kit::assets::IconName::Search
        };
        let folder = tab.location().and_then(path);
        let (title, subtitle, full) =
            if let Some(c) = tab.collection().and_then(|s| s.collection.as_ref()) {
                let kind = self.locale.text(text::COLLECTION_TITLE);
                (c.title.clone(), Some(kind), format!("{kind} · {}", c.title))
            } else if let Some(session) = tab.analysis() {
                let kind = self.locale.text(text::ANALYSIS_TITLE);
                let (name, path) = self.analysis_target(session);
                let full = match path {
                    Some(path) => format!("{kind} · {}", path.display()),
                    None => format!("{kind} · {name}"),
                };
                (name, Some(kind), full)
            } else if let Some(folder) = &folder {
                (label(folder), None, folder.to_string_lossy().into_owned())
            } else if let Some(search) = tab.search().filter(|s| !s.query.is_empty()) {
                (
                    search.query.clone(),
                    Some(self.locale.text(text::SEARCH_GLOBAL)),
                    text::search_tab_label(self.locale, search.query.as_str()),
                )
            } else {
                let title = self.locale.text(if tab.is_trash() {
                    text::TRASH_TITLE
                } else if recent {
                    text::SETTINGS_HISTORY
                } else {
                    text::SEARCH_GLOBAL
                });
                (title.to_owned(), None, title.to_owned())
            };
        let show_keys = keys::show_hints(modifiers);
        let hint = TabHint {
            alt: keys::show_alt_hints(modifiers),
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
        let caption = if let Some(folder) = &folder {
            Caption::Tab(id).folder(folder, title.clone(), self, p)
        } else {
            Caption::Tab(id).named(title.clone(), subtitle, p)
        };
        let close = (self.tabs.ordered().len() > 1)
            .then(|| self.tab_close(id, active, show_keys, p, cx).mr(close_inset));
        let (row, target, feedback) = tab_row(
            ("tab", id),
            full.clone(),
            active.then_some(&self.tab_buttons.active_bounds),
            p,
            cx,
        );
        // File tabs include the separate close slot in their feedback.
        let row = Self::file_target(row.children(feedback), DropSite::Tab(tab), p, cx);
        row.child(
            target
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
                                name: title.clone(),
                                name_end: view.settings.values.name_ellipsis_at_end,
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
                .on_click(
                    cx.listener(move |this, _, w, cx| {
                        this.dispatch(Intent::ActivateTab(id), w, cx)
                    }),
                )
                .child(marker)
                .child(caption)
                .when(
                    matches!(tab.directory_load(), Some(Load::Pending(_))),
                    |el| el.child(Spinner::new().xsmall().color(p.dim)),
                )
                .when(
                    matches!(tab.directory_load(), Some(Load::Failed(_))),
                    |el| el.child(icon(IconName::TriangleAlert).text_color(p.error)),
                )
                .test_support(),
        )
        .when_some(close, |row, close| row.gap(TIGHT_GAP).child(close))
        .when(
            cx.has_active_drag() && self.drag.tab_drop().is_some_and(|m| m.tab_id == id),
            |row| row.opacity(0.45),
        )
        // Activation focuses the new content on click. A press can also
        // reorder or close a tab while the current editor keeps focus.
        .on_any_mouse_down(|_, window, _| window.prevent_default())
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
        let request = self.active().scan_id;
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
                .hover(|el| el.bg(p.states.hover))
                .active(|el| el.bg(p.states.pressed))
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
                    if this.tabs.active_id() == id && this.active().scan_id == request {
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
                    if this.tabs.active_id() == id {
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
                |el| el.invisible().group_hover(TAB_ROW, |el| el.visible()),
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
    let radius = window.pixel_snap(p.design.pane_radius);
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

// The surface owns the active background and seam. Only the main target
// activates the tab, so a close control never activates the wrong folder.
// Footer actions, settings categories and folder tabs share the same text baseline and icon slot.
fn tab_content(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    p: Palette,
) -> Stateful<Div> {
    let marker_padding = (keys::SLOT - ICON_SIZE) * p.zoom * 0.5;
    horizontal()
        .id(id)
        .aria_label(label)
        .flex_1()
        .h_full()
        .pl(PANE_INSET - marker_padding)
        .gap(ICON_GAP - marker_padding)
        .body_text()
        .text_color(p.ink)
}

// The connected workspace and the temporary state are different surfaces.
// Even after auto-activation, the state ends before the seam with four round corners.
pub(super) fn tab_feedback(p: Palette) -> Div {
    list_surface(p).left(PANE_INSET).right(PANE_INSET)
}

fn tab_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: Option<&ButtonPosition<Bounds<Pixels>>>,
    p: Palette,
    cx: &App,
) -> (Div, Stateful<Div>, Option<Stateful<Div>>) {
    let id = id.into();
    let target = tab_content(id.clone(), label, p)
        .role(Role::Tab)
        .aria_selected(active.is_some());
    let row = horizontal()
        .group(TAB_ROW)
        .relative()
        .w_full()
        .h(TWO_LINE_HEIGHT * p.zoom)
        .pl(PANE_INSET)
        .when_some(active, |body, bounds| {
            let bounds = bounds.clone();
            // UniformList rounds its row pitch before positioning each item.
            // The first child is the actual painted surface, excluding the gap.
            body.child(
                row_background(p)
                    .left(PANE_INSET)
                    .rounded_tl(p.design.row_radius)
                    .rounded_bl(p.design.row_radius)
                    .bg(p.paper)
                    .border_t(DIVIDER_WIDTH)
                    .border_l(DIVIDER_WIDTH)
                    .border_b(DIVIDER_WIDTH)
                    .border_color(p.tab_border),
            )
            .on_children_prepainted(move |children, _, _| bounds.set(children.first().copied()))
        });
    let feedback = (!cx.has_active_drag()).then(|| {
        tab_feedback(p)
            .id((id, "feedback"))
            .when(active.is_none(), |surface| {
                surface.group_hover(TAB_ROW, |style| style.bg(p.states.hover))
            })
            .group_active(TAB_ROW, |style| style.bg(p.states.pressed))
    });
    (row, target, feedback)
}
