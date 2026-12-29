use super::*;
mod sections;

pub(super) const TREE_INDENT: f32 = 8.;

pub(super) fn tree_marker(
    artwork: Div,
    expanded: Option<bool>,
    revealable: bool,
    focused: bool,
    p: Palette,
) -> Div {
    let show_arrow = expanded == Some(true) || (revealable && focused);
    let arrow = if expanded == Some(true) {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let artwork = artwork
        .id("place-icon")
        .when(show_arrow, |el| el.invisible())
        .when(revealable, |el| {
            el.group_hover(TREE_ROW, |el| el.invisible())
        })
        .test_support();
    let caret = horizontal()
        .id("place-arrow")
        .absolute()
        .inset_0()
        .justify_center()
        .when(!show_arrow, |el| el.invisible())
        .when(revealable, |el| el.group_hover(TREE_ROW, |el| el.visible()))
        .child(icon(arrow))
        .test_support();
    div()
        .relative()
        .size(ICON_SIZE * p.zoom)
        .child(artwork)
        .when(expanded.is_some(), |el| el.child(caret))
}

struct TreeRowState {
    has_children: bool,
    selected: bool,
    pointed: bool,
    reveal: bool,
    modifiers: Modifiers,
}

fn tree_indent(depth: usize, width: Pixels) -> Pixels {
    let limit = (width - PANE_INSET * 2. - px(87.)).max(px(0.));
    px(depth as f32 * TREE_INDENT).min(limit)
}

fn insertion_slot(mark: crate::tree::Insertion, width: Pixels, p: Palette) -> impl IntoElement {
    let height = mark.height.max(px(2.));
    div()
        .id("shortcut-slot")
        .absolute()
        .left(PANE_INSET + tree_indent(mark.depth, width))
        .right(PANE_INSET)
        .top(PANE_INSET + mark.top + (mark.height - height))
        .h(height)
        .rounded(ROW_RADIUS)
        .bg(p.accent.opacity(0.12))
        .child(
            div()
                .id("shortcut-gap")
                .absolute()
                .left_0()
                .right_0()
                .top((height - px(2.)) * 0.5)
                .h(px(2.))
                .rounded(px(1.))
                .bg(p.accent)
                .test_support(),
        )
        .test_support()
}

impl Explorer {
    fn toggle_selected(&mut self, expand: Option<bool>, cx: &mut Context<Self>) {
        let Some(entry) = self.tree.state.read(cx).selected_entry() else {
            return;
        };
        if expand == Some(entry.is_expanded()) {
            return;
        }
        let id = entry.item().id.clone();
        self.toggle_location(&id, cx);
    }

    pub(super) fn sidebar(
        &self,
        p: Palette,
        width: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        use base::actions::{Confirm, SelectDown, SelectLeft, SelectRight, SelectUp};
        let focus = self.tree.state.read(cx).focus_handle(cx);
        let tree_focus = focus.clone();
        let current = self.current_path();
        let insertion = self
            .drag
            .insertion()
            .filter(|_| cx.has_active_drag() || self.pointer.is_some());
        // Keep TreeState's visible order and selection. Its built-in renderer
        // assumes every entry has the first row's height.
        let tree = base::v_virtual_list(
            cx.entity(),
            "tree-rows",
            self.tree.layout.sizes.clone(),
            move |this, range, window, cx| {
                let state = this.tree.state.read(cx);
                let focused = tree_focus.is_focused(window);
                range
                    .map(|index| {
                        let entry = state.entry(index).expect("one size per tree entry");
                        let item = entry.item();
                        let id = item.id.clone();
                        let hovered = id.clone();
                        let selected = state.selected_index() == Some(index);
                        let marked = this
                            .tree
                            .shortcut_id(&id)
                            .is_some_and(|id| this.tree.marked(id));
                        let reveal = (selected && focused && window.last_input_was_keyboard())
                            || window.last_input_was_touch();
                        let pointed = this.pointer.is_some_and(|at| {
                            this.tree.layout.scroll.bounds().contains(&at)
                                && this
                                    .tree
                                    .layout
                                    .visible_bounds(index)
                                    .is_some_and(|row| row.contains(&at))
                        });
                        let has_children = entry.is_expanded()
                            || !item.children.is_empty()
                            || this.tree.has_children(&id) == Some(true);
                        let row_state = TreeRowState {
                            has_children,
                            selected: marked || (selected && focused && !this.tree.has_marks()),
                            pointed: pointed && this.drag.shortcut().is_none(),
                            reveal: reveal || pointed,
                            modifiers: window.modifiers(),
                        };
                        let row = this
                            .place(entry, row_state, current.as_deref(), p, width, cx)
                            .h(this.tree.layout.height(index))
                            .when_some(insertion.filter(|mark| index >= mark.row), |row, mark| {
                                row.relative().top(mark.height)
                            });
                        div()
                            .id(id.clone())
                            .w_full()
                            .role(Role::TreeItem)
                            .aria_label(this.tree_label(item))
                            .when_some(this.tree.paths.get(&id), |row, path| {
                                let full = path.to_string_lossy().into_owned();
                                row.tooltip(move |window, cx| {
                                    path_tooltip(full.clone(), window, cx)
                                })
                            })
                            .aria_selected(marked || (selected && !this.tree.has_marks()))
                            .when(has_children, |row| row.aria_expanded(entry.is_expanded()))
                            .when(
                                !entry.is_disabled()
                                    && this.tree.group_edit.as_ref().is_none_or(|edit| {
                                        this.tree.shortcut_id(&id) != Some(edit.id)
                                    }),
                                |row| {
                                    row.on_hover(cx.listener(move |this, over: &bool, _, cx| {
                                        this.hover_folder(&hovered, *over, cx);
                                    }))
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, _, cx| {
                                            if !this.mark_location(&id, event, cx) {
                                                this.toggle_location(&id, cx);
                                            }
                                        },
                                    ))
                                },
                            )
                            .child(row)
                            .test_support()
                    })
                    .collect()
            },
        )
        .track_scroll(&self.tree.layout.scroll)
        .size_full();
        div()
            .id("places")
            .role(Role::Tree)
            .aria_label(self.locale.text(text::LOCATIONS))
            .track_focus(&focus)
            // A single-line input also propagates Enter to its parent. Never
            // let confirming a name toggle the branch being edited.
            .when(
                self.tree.group_edit.is_none() && self.rename.edit().is_none(),
                |tree| {
                    tree.key_context(base::tree_key_context())
                        .on_action(
                            cx.listener(|this, _: &SelectUp, _, cx| this.tree.step(false, cx)),
                        )
                        .on_action(
                            cx.listener(|this, _: &SelectDown, _, cx| this.tree.step(true, cx)),
                        )
                        .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                            this.toggle_selected(Some(false), cx)
                        }))
                        .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                            this.toggle_selected(Some(true), cx)
                        }))
                        .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                            if this
                                .tree
                                .state
                                .read(cx)
                                .selected_item()
                                .is_some_and(|item| item.id.as_ref() == crate::tree::TRASH)
                            {
                                this.dispatch(Intent::Navigate(Location::trash()), window, cx);
                            } else {
                                this.toggle_selected(None, cx);
                            }
                        }))
                },
            )
            .test_support()
            .relative()
            .on_drop(cx.listener(Self::drop_shortcut))
            .on_drop(cx.listener(|this, _: &transfer::Pickup, window, cx| {
                this.drop_shortcut(&DragSource::Shortcut, window, cx);
            }))
            .flex_shrink_0()
            .h_full()
            .w(width)
            .bg(p.paper)
            .p(PANE_INSET)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus.focus(window, cx)
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // The pane's padding stays available even if the last row
                    // fills the viewport and there's no space below Trash.
                    let layout = &this.tree.layout;
                    let viewport = layout.scroll.bounds();
                    let y = event.position.y;
                    if y < viewport.top()
                        || y >= viewport.bottom()
                        || layout
                            .visible_bounds(this.tree.trash_row())
                            .is_some_and(|row| y >= row.bottom())
                    {
                        cx.stop_propagation();
                        this.location_menu(None, event.position, window, cx);
                    }
                }),
            )
            .child(tree)
            .when(insertion.is_none(), |el| {
                el.child(self.sticky_parents(p, width, cx))
            })
            .when_some(insertion, |el, mark| {
                el.child(insertion_slot(mark, width, p))
            })
            .when(!self.tree.sections().is_empty(), |el| {
                el.child(self.section_bars(insertion, p, cx))
            })
            .vertical_scrollbar(&self.tree.layout.scroll)
    }

    fn sticky_parents(
        &self,
        p: Palette,
        width: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let explorer = cx.weak_entity();
        // The virtual list applies wheel, keyboard and scrollbar offsets during
        // layout. Read the result in the same frame, including after a collapse.
        canvas(
            move |bounds, window, cx| {
                let mut overlay = explorer
                    .update(cx, |this, cx| {
                        let parents = this.tree.sticky_rows();
                        if parents.is_empty() {
                            return None;
                        }
                        let state = this.tree.state.read(cx);
                        let current = this.current_path();
                        let mut stack = div().flex().flex_col().w_full();
                        for index in parents {
                            let entry = state.entry(index)?;
                            let id = entry.item().id.clone();
                            let selected = this
                                .tree
                                .shortcut_id(&id)
                                .is_some_and(|id| this.tree.marked(id))
                                || (state.selected_index() == Some(index)
                                    && !this.tree.has_marks()
                                    && state.focus_handle(cx).is_focused(window));
                            let reveal = (selected && window.last_input_was_keyboard())
                                || window.last_input_was_touch();
                            let row_state = TreeRowState {
                                has_children: true,
                                selected,
                                pointed: false,
                                reveal,
                                modifiers: window.modifiers(),
                            };
                            stack = stack.child(
                                div()
                                    .id(SharedString::from(format!("sticky-{id}")))
                                    .when_some(this.tree.paths.get(&id), |row, path| {
                                        let full = path.to_string_lossy().into_owned();
                                        row.tooltip(move |window, cx| {
                                            path_tooltip(full.clone(), window, cx)
                                        })
                                    })
                                    .test_support()
                                    .block_mouse_except_scroll()
                                    .bg(p.paper)
                                    .child(
                                        this.place(
                                            entry,
                                            row_state,
                                            current.as_deref(),
                                            p,
                                            width,
                                            cx,
                                        )
                                        .h(this.tree.layout.height(index)),
                                    )
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, _, cx| {
                                            cx.stop_propagation();
                                            if !this.mark_location(&id, event, cx) {
                                                this.toggle_location(&id, cx);
                                            }
                                        },
                                    )),
                            );
                        }
                        Some(stack.into_any_element())
                    })
                    .ok()??;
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
        .left(PANE_INSET)
        .right(PANE_INSET)
        .top(PANE_INSET)
        .bottom(PANE_INSET)
    }

    fn tree_label(&self, item: &base::TreeItem) -> SharedString {
        if item.is_disabled() || item.id.as_ref() == crate::tree::TRASH {
            return crate::tree::FolderTree::label(item, self.locale).into();
        }
        item.label.clone()
    }

    fn place(
        &self,
        entry: &base::TreeEntry,
        state: TreeRowState,
        current: Option<&Path>,
        p: Palette,
        width: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let item = entry.item();
        let slot = ICON_SIZE * p.zoom + ICON_GAP * 2.;
        let indent = tree_indent(entry.depth(), width);
        if item.id.as_ref() == crate::tree::TRASH {
            let name = horizontal()
                .id("place-trash")
                .flex_1()
                .h_full()
                .child(
                    horizontal()
                        .h_full()
                        .w(slot)
                        .flex_shrink_0()
                        .justify_center()
                        .child(icon(gpui_kit::assets::IconName::Trash).text_color(p.dim)),
                )
                .child(div().min_w_0().truncate().child(self.tree_label(item)));
            let row = RowFill::resolve(
                state.selected,
                !cx.has_active_drag() && (state.pointed || self.active().trash().is_some()),
            )
            .row(p);
            return Self::file_target(row, DropSite::TrashRow, p, cx).child(self.place_link(
                name,
                item.id.clone(),
                Location::trash(),
                cx,
            ));
        }
        let occurrence = self.tree.shortcut_id(&item.id);
        let Some(path) = self.tree.paths.get(&item.id) else {
            if let Some(id) = occurrence {
                return self.group_heading(id, entry, state, indent, p, cx);
            }
            return horizontal().w_full().pl(indent).child(
                status_text("tree-status-text", self.tree_label(item))
                    .ml(slot)
                    .secondary_text()
                    .text_color(p.dim),
            );
        };
        let row = RowFill::resolve(
            state.selected,
            state.pointed || Some(path.as_path()) == current,
        )
        .row(p)
        .group(TREE_ROW)
        .pl(indent);
        let expanded = entry.is_expanded();
        let hint = occurrence.and_then(|id| self.location_hint(id, state.modifiers));
        let root = entry.is_root() || occurrence.is_some();
        let expandable = entry.is_folder();
        let probe = if root || self.tree.placeholders.contains(&item.id) {
            Probe::Folder
        } else {
            Probe::Ordinary
        };
        // A location hint owns the visual slot, including on hovered or expanded
        // roots. Keep the same toggle and label hit targets in both states.
        let marker = if let Some(binding) = hint {
            keys::badge("location-key", binding, true, p)
        } else {
            // Expanded rows keep their collapse arrow even during a drag.
            // Only collapsed branches swap the icon on hover or keyboard focus.
            let revealable = state.has_children
                && !expanded
                && !cx.has_active_drag()
                && self.drag.shortcut().is_none();
            let hidden = (!root).then(|| self.tree.hidden.contains(&item.id));
            let (artwork, _) = self.item_icon(path, true, hidden, probe.clone(), p);
            tree_marker(
                artwork,
                expandable.then_some(expanded),
                revealable,
                state.reveal,
                p,
            )
            .into_any_element()
        };
        let leading = horizontal()
            .h_full()
            .w(slot)
            .flex_shrink_0()
            .justify_center()
            .text_color(if hint.is_some() { p.ink } else { p.dim })
            .child(marker);
        // A leaf retains the same icon and label bounds, but has no phantom
        // toggle. Clicking its icon activates the folder just like its name.
        let (toggle, plain) = if expandable {
            let toggle = leading
                .id(SharedString::from(format!("toggle-{}", item.id)))
                .role(Role::Button)
                .aria_label(if expanded {
                    text::tree_collapse(self.locale, item.label.as_ref())
                } else {
                    text::tree_expand(self.locale, item.label.as_ref())
                })
                .aria_expanded(expanded)
                .hover(|el| el.text_color(p.ink))
                .test_support();
            (Some(toggle), None)
        } else {
            (None, Some(leading))
        };
        if let Some(input) = self.rename.tree_input(path, &item.id) {
            return row
                .children(toggle)
                .children(plain)
                .child(self.rename_field(input));
        }
        let name = horizontal()
            .id(SharedString::from(format!("place-{}", item.id)))
            .map(|el| self.shortcut_source(el, path, occurrence, cx))
            .flex_1()
            .h_full()
            .pr(PANE_INSET)
            .children(plain)
            .map(|el| {
                if root {
                    let full = path.to_string_lossy().into_owned();
                    el.aria_label(full).child(Caption::TreeRoot.folder(
                        path,
                        item.label.to_string(),
                        self,
                        p,
                    ))
                } else {
                    el.child(name_label(p.name_end).child(item.label.clone()))
                }
            });
        Self::file_target(row, DropSite::TreeFolder(path), p, cx)
            .on_mouse_down(
                MouseButton::Right,
                self.menu_for(
                    path.clone(),
                    Target::Place {
                        root,
                        id: item.id.clone(),
                    },
                    probe,
                    cx,
                ),
            )
            .children(toggle)
            .child(self.place_link(name, item.id.clone(), location(path), cx))
    }

    fn place_link(
        &self,
        name: Stateful<Div>,
        id: SharedString,
        target: Location,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let middle = target.clone();
        name.on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
            if this.mark_location(&id, click, cx) {
                cx.stop_propagation();
                return;
            }
            // The first click navigates. The second bubbles to the same
            // tree toggle used by the arrow, in either expansion state.
            if click.click_count() == 2 {
                return;
            }
            cx.stop_propagation();
            if click.click_count() == 1 {
                this.dispatch(Intent::Navigate(target.clone()), window, cx);
                if let Some(occurrence) = this.tree.shortcut_id(&id) {
                    this.tree.mark(occurrence, false, false);
                }
                // Navigation normally focuses the contents. A click in the
                // tree leaves subsequent keyboard input in that same pane.
                this.tree.state.update(cx, |state, cx| {
                    state.set_selected_index(state.index_of(&id), cx);
                    state.focus(window, cx);
                });
            }
        }))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _, window, cx| {
                this.dispatch(Intent::OpenTab(middle.clone()), window, cx);
            }),
        )
        .test_support()
    }
}
