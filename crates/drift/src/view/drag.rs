use super::*;

impl Render for DragPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let over_tabs = self.tab_strip.as_ref().is_some_and(|strip| {
            strip
                .0
                .borrow()
                .base_handle
                .bounds()
                .contains(&window.mouse_position())
        });
        self.draw(over_tabs, cx)
            .relative()
            .left(self.offset.x + px(15.))
            .top(self.offset.y + px(12.))
    }
}

impl DragPreview {
    pub fn new(view: &Explorer, path: &Path, offset: Point<Pixels>, scale: f32) -> Self {
        let probe = view.host.places.folder_probe(path, Probe::Folder);
        Self {
            name: label(path),
            name_end: view.settings.values.name_ellipsis_at_end,
            locale: view.locale,
            item: PreviewItem::Folder {
                moving: view.tree.pinned(path),
                image: view
                    .host
                    .icons
                    .as_ref()
                    .and_then(|icons| icons.get(path, scale, probe).image),
            },
            offset,
            tab_strip: None,
        }
    }

    pub fn draw(&self, over_tabs: bool, cx: &App) -> Div {
        let theme = cx.theme();
        let action = match &self.item {
            PreviewItem::Virtual(_) => self.locale.text(text::TABS_MOVE),
            PreviewItem::Folder { .. } if over_tabs => self.locale.text(text::TABS_MOVE),
            PreviewItem::Folder { moving: true, .. } => self.locale.text(text::SHORTCUT_REORDER),
            PreviewItem::Folder { .. } => self.locale.text(text::SHORTCUT_DROP),
        };
        horizontal()
            .px(GROUP_GAP)
            .h(px(32.))
            .gap(ICON_GAP)
            .rounded(ROW_RADIUS)
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .body_text()
            .text_color(theme.foreground)
            .child(match &self.item {
                PreviewItem::Virtual(symbol) => icon(*symbol).into_any_element(),
                PreviewItem::Folder {
                    image: Some(image), ..
                } => img(image.clone()).size(ICON_SIZE).into_any_element(),
                PreviewItem::Folder { .. } => icon(IconName::FolderClosed).into_any_element(),
            })
            .child(
                name_label(self.name_end)
                    .max_w(px(165.))
                    .child(self.name.clone()),
            )
            .child(
                div()
                    .secondary_text()
                    .text_color(theme.muted_foreground)
                    .child(action),
            )
    }
}

impl Explorer {
    pub fn begin_shortcut(&mut self, source: Shortcut, cx: &mut Context<Self>) {
        self.clear_drag();
        self.shortcut_drag = self.tree.pick(source);
        cx.notify();
    }

    pub fn clear_drag(&mut self) {
        self.shortcut_drag = None;
        self.tab_drop = None;
        self.insertion = None;
        self.pressed = None;
        self.edge_scroll = None;
        self.hover_tab = None;
    }

    #[cfg(feature = "onboarding")]
    pub fn aim_shortcut(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.preview_shortcut(at, false, cx);
    }

    fn preview_shortcut(&mut self, at: Point<Pixels>, files: bool, cx: &mut Context<Self>) {
        let mut mark = if self.tab_has_tree() {
            self.shortcut_drag
                .as_mut()
                .and_then(|drag| self.tree.aim(drag, at))
        } else {
            None
        };
        // Keep the delete target stationary. Show just the line at its edge
        // so that aiming for the final shortcut never slides Trash under a file.
        if files
            && let Some(slot) = &mut mark
            && slot.row == self.tree.trash_row()
        {
            slot.height = px(0.);
        }
        if self.insertion != mark {
            self.insertion = mark;
            cx.notify();
        }
    }

    pub fn release_shortcut(
        &mut self,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<ShortcutEdit> {
        let mut drag = self.shortcut_drag.take()?;
        self.insertion = None;
        self.edge_scroll = None;
        self.hover_tab = None;
        self.pressed = None;
        self.tree.aim(&mut drag, at);
        cx.notify();
        drag.release()
    }

    pub(super) fn shortcut_source(
        &self,
        element: Stateful<Div>,
        path: &Path,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        if !self.tree.can_pin(path) {
            return element;
        }
        let view = cx.entity();
        let path = path.to_owned();
        element
            .on_drag(DragSource::Shortcut, move |_, offset, window, cx| {
                let preview = view.update(cx, |view, cx| {
                    view.begin_shortcut(crate::tree::shortcut(&path), cx);
                    DragPreview::new(view, &path, offset, window.scale_factor())
                });
                cx.new(|_| preview)
            })
            .map(|el| Self::folder_source(el, cx))
    }

    fn preview_drag(
        &mut self,
        source: &DragSource,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only captured entries can be recycled. A tab or a shortcut always
        // uses the tree's ordinary insertion zones, including the final gap.
        if let DragSource::Entries(pickup) = source
            && self.tab_has_tree()
            && self.tree.over_trash(at)
        {
            if self.insertion.take().is_some() {
                cx.notify();
            }
            pickup.preview_trash(window, cx);
            return;
        }
        self.preview_shortcut(at, matches!(source, DragSource::Entries(_)), cx);
        let movement = match source {
            DragSource::Tab(id) => self.tab_target(*id, at),
            DragSource::Shortcut => None,
            DragSource::Entries(pickup) => {
                pickup.preview_shortcut(self.insertion.is_some());
                None
            }
        };
        if self.tab_drop != movement {
            self.tab_drop = movement;
            cx.notify();
        }
        let cursor = if movement.is_some() {
            CursorStyle::ClosedHand
        } else if self.insertion.is_some() {
            CursorStyle::DragLink
        } else {
            CursorStyle::OperationNotAllowed
        };
        if cx.active_drag_cursor_style() != Some(cursor) {
            cx.set_active_drag_cursor_style(cursor, window);
        }
    }

    pub(super) fn drag_move(
        &mut self,
        event: &DragMoveEvent<DragSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.track_drag(event.drag(cx).clone(), event.event.position, window, cx);
    }

    pub(super) fn track_drag(
        &mut self,
        source: DragSource,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preview_drag(&source, at, window, cx);
        if self.edge_scroll.is_some() {
            return;
        }
        // Keep scrolling when the pointer is held on an edge. Resolve the gap
        // against the current tree, including children that finished loading.
        self.edge_scroll = Some(cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(35))
                    .await;
                let active = view.update_in(cx, |view, window, cx| {
                    if !cx.has_active_drag() {
                        view.clear_drag();
                        cx.notify();
                        return false;
                    }
                    let at = window.mouse_position();
                    let tabs = view.tab_scroll.0.borrow().base_handle.clone();
                    let files = view.active().scroll.0.borrow().base_handle.clone();
                    let entries = matches!(source, DragSource::Entries(_));
                    let file_list = entries && files.bounds().contains(&at);
                    let tab_strip = tabs.bounds().contains(&at);
                    let scroll = if file_list {
                        files
                    } else if tab_strip
                        || !view.tab_has_tree()
                        || (!entries && view.shortcut_drag.is_none())
                    {
                        tabs
                    } else {
                        view.tree.layout.scroll.base_handle().clone()
                    };
                    let viewport = scroll.bounds();
                    if viewport.contains(&at) {
                        let step = if at.y < viewport.top() + px(20.) {
                            px(12.)
                        } else if at.y > viewport.bottom() - px(20.) {
                            -px(12.)
                        } else {
                            px(0.)
                        };
                        let old = scroll.offset();
                        let y = (old.y + step).clamp(-scroll.max_offset().y, px(0.));
                        if old.y != y {
                            scroll.set_offset(point(old.x, y));
                            cx.notify();
                        }
                        if !file_list && (!tab_strip || !entries) {
                            view.preview_drag(&source, at, window, cx);
                        }
                    }
                    true
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        }));
    }

    pub(super) fn drop_shortcut(
        &mut self,
        _: &DragSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = window.mouse_position();
        if self.tab_has_tree()
            && let Some(edit) = self.release_shortcut(at, cx)
        {
            self.apply_shortcut(edit, cx);
        }
        self.clear_drag();
        cx.notify();
    }
}
