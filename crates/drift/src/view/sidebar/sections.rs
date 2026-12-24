use super::*;
use crate::tree::{Insertion, SectionSpan};

impl Explorer {
    pub(super) fn mark_location(
        &mut self,
        item: &SharedString,
        click: &ClickEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let mods = click.modifiers();
        if (mods.control || mods.shift)
            && let Some(id) = self.tree.shortcut_id(item)
            && !self
                .tree
                .shortcut_state()
                .entry(id)
                .and_then(|s| s.group.as_ref())
                .is_some_and(|g| g.section)
        {
            self.tree.mark(id, mods.control, mods.shift);
            self.tree.select_shortcut(None, cx);
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn location_numbers_visible(&self, window: &Window) -> bool {
        self.page.is_none()
            && self.tab_has_tree()
            && self
                .tree
                .numbered_locations()
                .any(|item| self.location_hint(item.id, window.modifiers()).is_some())
    }

    pub(super) fn location_hint(&self, id: u64, modifiers: Modifiers) -> Option<&ControlBinding> {
        let control = keys::show_hints(modifiers);
        let alt = keys::show_alt_hints(modifiers);
        if self.tree.hide_location_hints || (!control && !alt) {
            return None;
        }
        let position = self.tree.numbered_locations().position(|s| s.id == id)?;
        self.settings.keyboard.map.position_badge(
            Control::OpenCustomLocation,
            position as u32,
            control,
            alt,
        )
    }

    pub(super) fn group_heading(
        &self,
        id: u64,
        entry: &base::TreeEntry,
        state: TreeRowState,
        indent: Pixels,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let group = self
            .tree
            .shortcut_state()
            .entry(id)
            .unwrap()
            .group
            .as_ref()
            .unwrap();
        let slot = ICON_SIZE * p.zoom + ICON_GAP * 2.;
        let drop_target = self
            .drag
            .insertion()
            .is_some_and(|mark| mark.into == Some(id));
        let row = RowFill::resolve(state.selected, state.pointed)
            .row(p)
            .pl(indent)
            .when(drop_target, |row| {
                row.child(list_surface(p).bg(p.states.drop_target))
            });
        if let Some(edit) = self.tree.group_edit.as_ref().filter(|edit| edit.id == id) {
            // Empty space and non-focusable controls need not produce Blur.
            let field = self
                .name_field(&edit.input, "location-name", text::LOCATION_NAME)
                .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                    this.finish_group_name(true, false, window, cx);
                }));
            return row.child(div().w(slot)).child(field);
        }
        let hint = self
            .location_hint(id, state.modifiers)
            .filter(|_| !group.section);
        let marker = horizontal()
            .w(slot)
            .h_full()
            .justify_center()
            .flex_shrink_0()
            .text_color(if hint.is_some() { p.ink } else { p.dim })
            .map(|el| {
                if let Some(binding) = hint {
                    el.child(keys::badge("location-key", binding, true, p))
                } else if state.has_children {
                    el.child(icon(if entry.is_expanded() {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    }))
                } else {
                    el
                }
            });
        let name = entry.item().label.clone();
        row.child(
            horizontal()
                .id(("location-group", id))
                .aria_label(name.clone())
                .w_full()
                .h_full()
                .pr(PANE_INSET)
                .rounded(p.design.row_radius)
                .when(!drop_target && !cx.has_active_drag(), |el| {
                    el.hover(|el| el.text_color(p.ink))
                        .active(|el| el.bg(p.states.pressed))
                })
                .text_color(p.dim)
                .child(marker)
                .child(name_label(p.name_end).child(name.clone()))
                .tooltip(move |w, cx| path_tooltip(name.to_string(), w, cx))
                .map(|el| self.group_source(el, id, cx))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        this.location_menu(Some(id), event.position, w, cx);
                    }),
                )
                .test_support(),
        )
    }

    // The bar occupies the existing margin, independent of row indentation.
    // Measure after virtual-list layout so scrolling updates both its hit area
    // and the centered number in the same frame.
    pub(super) fn section_bars(
        &self,
        insertion: Option<Insertion>,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let explorer = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let mut overlay = explorer
                    .update(cx, |this, cx| {
                        let mut overlay = div().relative().size_full();
                        for section in this.tree.sections() {
                            if let Some(bar) = this.section_bar(
                                section,
                                insertion,
                                bounds.size.height,
                                p,
                                window,
                                cx,
                            ) {
                                overlay = overlay.child(bar);
                            }
                        }
                        overlay.into_any_element()
                    })
                    .ok()?;
                overlay.layout_as_root(bounds.size.into(), window, cx);
                overlay.prepaint_at(bounds.origin, window, cx);
                Some(overlay)
            },
            |_, overlay, window, cx| {
                if let Some(mut overlay) = overlay {
                    overlay.paint(window, cx);
                }
            },
        )
        .absolute()
        // Keep the entire hit area inside the scroll viewport so even a
        // straight vertical drag along the outer edge can be dropped.
        .left(PANE_INSET)
        .top(PANE_INSET)
        .bottom(PANE_INSET)
        .w(ICON_GAP)
    }

    fn section_bar(
        &self,
        section: &SectionSpan,
        insertion: Option<Insertion>,
        height: Pixels,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let id = section.id;
        let layout = &self.tree.layout;
        let offset = layout.scroll.offset().y;
        let mut top = layout.edge(section.rows.start)? + offset;
        let mut bottom = layout.edge(section.rows.end)? + offset;
        if let Some(mark) = insertion {
            if mark.row < section.rows.start
                || (mark.row == section.rows.start && mark.section != Some(id))
            {
                top += mark.height;
            }
            if mark.row < section.rows.end
                || (mark.row == section.rows.end && mark.section == Some(id))
            {
                bottom += mark.height;
            }
        }
        let top = (top + px(2.)).max(px(0.));
        let bottom = (bottom - px(2.)).min(height);
        if bottom <= top {
            return None;
        }
        let group = self.tree.shortcut_state().entry(id)?.group.as_ref()?;
        let color = section_color(group.color, cx.theme().is_dark());
        let name = group.name.clone();
        let hint = self
            .location_hint(id, window.modifiers())
            .filter(|_| bottom - top >= px(15.));
        let handle = div()
            .absolute()
            .left_0()
            .top(top)
            .h(bottom - top)
            .w_full()
            .id(("section-bar", id))
            .role(Role::Button)
            .aria_label(name.clone())
            .aria_expanded(!group.collapsed)
            .group("section-handle")
            .cursor_pointer()
            .active(|el| el.bg(p.states.pressed))
            .child(
                div()
                    .absolute()
                    .h_full()
                    .left(px(1.))
                    .w(px(3.))
                    .rounded(px(1.5))
                    .bg(color)
                    .group_hover("section-handle", |el| el.left_0().w(px(5.))),
            )
            .when_some(hint, |el, binding| {
                el.child(
                    horizontal()
                        .id("location-key")
                        .aria_label(binding.key.clone())
                        .absolute()
                        .left(px(-4.))
                        .top((bottom - top - px(15.)) * 0.5)
                        .w(px(14.))
                        .h(px(15.))
                        .rounded(px(3.))
                        .justify_center()
                        .bg(color)
                        .text_color(if cx.theme().is_dark() {
                            black()
                        } else {
                            white()
                        })
                        .text_size(px(11.))
                        .child(binding.key.clone())
                        .test_support(),
                )
            })
            .tooltip(move |w, cx| path_tooltip(name.clone(), w, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    this.location_menu(Some(id), event.position, w, cx);
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_group(id, cx);
            }));
        Some(
            self.group_source(handle, id, cx)
                .test_support()
                .into_any_element(),
        )
    }
}
