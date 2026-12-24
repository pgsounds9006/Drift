use super::*;
use crate::tree::{FolderTree, Insertion};
use drift_core::v1::{MoveTab, ShortcutDrag};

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
                moving: view
                    .drag
                    .shortcut()
                    .and_then(|drag| drag.source.as_ref())
                    .is_some_and(|s| s.id != 0),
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
            PreviewItem::Group | PreviewItem::Folder { moving: true, .. } => {
                self.locale.text(text::SHORTCUT_REORDER)
            }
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
                PreviewItem::Group => icon(IconName::ChevronRight).into_any_element(),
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

// Unlike a row gesture, a drag can outlive a tab switch. Only one drop
// preview can be visible, and its timers end with this drag.
#[derive(Default)]
pub(crate) struct DragSession {
    shortcut: Option<ShortcutDrag>,
    mark: Option<DropMark>,
    edge_scroll: Option<Task<()>>,
    hover_tab: Option<(u64, Task<()>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum DropMark {
    Shortcut(Insertion),
    Tab(MoveTab),
}

impl DragSession {
    pub(crate) fn shortcut(&self) -> Option<&ShortcutDrag> {
        self.shortcut.as_ref()
    }

    pub(super) fn insertion(&self) -> Option<Insertion> {
        match self.mark {
            Some(DropMark::Shortcut(slot)) => Some(slot),
            _ => None,
        }
    }

    pub(super) fn tab_drop(&self) -> Option<MoveTab> {
        match self.mark {
            Some(DropMark::Tab(placement)) => Some(placement),
            _ => None,
        }
    }

    pub(crate) fn hovered_tab(&self) -> Option<u64> {
        self.hover_tab.as_ref().map(|(id, _)| *id)
    }

    pub(super) fn hover(
        &mut self,
        target: Option<(u64, std::path::PathBuf)>,
        start: impl FnOnce((u64, std::path::PathBuf)) -> Task<()>,
    ) {
        if target.as_ref().map(|(id, _)| *id) != self.hovered_tab() {
            self.hover_tab = target.map(|target| (target.0, start(target)));
        }
    }

    pub(super) fn end_hover(&mut self) {
        self.hover_tab = None;
    }

    fn aim(
        &mut self,
        tree: Option<&FolderTree>,
        at: Point<Pixels>,
        files: bool,
        movement: Option<MoveTab>,
    ) -> bool {
        let slot = tree.and_then(|tree| {
            let mut slot = tree.aim(self.shortcut.as_mut()?, at)?;
            // Keep Trash stationary when aiming for the last shortcut gap.
            if files && slot.row == tree.trash_row() {
                slot.height = px(0.);
            }
            Some(slot)
        });
        let next = movement
            .map(DropMark::Tab)
            .or_else(|| slot.map(DropMark::Shortcut));
        let changed = self.mark != next;
        self.mark = next;
        changed
    }

    fn release(&mut self, tree: &FolderTree, at: Point<Pixels>) -> Option<ShortcutEdit> {
        let mut drag = std::mem::take(self).shortcut?;
        tree.aim(&mut drag, at);
        drag.release()
    }

    fn scroll_edges(
        &mut self,
        source: DragSource,
        window: &mut Window,
        cx: &mut Context<Explorer>,
    ) {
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
                        || (!entries && view.drag.shortcut().is_none())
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
}

impl Explorer {
    pub fn begin_shortcut(&mut self, source: Shortcut, cx: &mut Context<Self>) {
        self.clear_drag();
        self.drag.shortcut = self.tree.pick(source);
        cx.notify();
    }

    pub fn clear_drag(&mut self) {
        self.drag = DragSession::default();
        self.gesture.cancel_press();
    }

    #[cfg(feature = "onboarding")]
    pub fn aim_shortcut(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let tree = self.tab_has_tree().then_some(&self.tree);
        if self.drag.aim(tree, at, false, None) {
            cx.notify();
        }
    }

    pub fn release_shortcut(
        &mut self,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<ShortcutEdit> {
        let edit = self.drag.release(&self.tree, at);
        self.gesture.cancel_press();
        cx.notify();
        edit
    }

    pub(super) fn shortcut_source(
        &self,
        element: Stateful<Div>,
        path: &Path,
        occurrence: Option<u64>,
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
                    if let Some(id) = occurrence
                        && !window.modifiers().control
                    {
                        if let Some(source) = view.tree.shortcut_state().entry(id).cloned() {
                            view.begin_shortcut(source, cx);
                        } else {
                            view.clear_drag();
                        }
                    } else {
                        view.begin_shortcut(crate::tree::shortcut(&path), cx);
                    }
                    DragPreview::new(view, &path, offset, window.scale_factor())
                });
                cx.new(|_| preview)
            })
            .map(|el| Self::folder_source(el, cx))
    }

    pub(super) fn group_source(
        &self,
        element: Stateful<Div>,
        id: u64,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let view = cx.entity();
        element.on_drag(DragSource::Shortcut, move |_, offset, _, cx| {
            let preview = view.update(cx, |view, cx| {
                view.clear_drag();
                let mut name = String::new();
                if let Some(source) = view.tree.shortcut_state().entry(id).cloned() {
                    if let Some(group) = &source.group {
                        name = group.name.clone();
                    }
                    view.begin_shortcut(source, cx);
                }
                DragPreview {
                    name,
                    name_end: view.settings.values.name_ellipsis_at_end,
                    locale: view.locale,
                    item: PreviewItem::Group,
                    offset,
                    tab_strip: None,
                }
            });
            cx.new(|_| preview)
        })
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
            if self.drag.mark.take().is_some() {
                cx.notify();
            }
            pickup.preview_trash(window, cx);
            return;
        }
        let movement = match source {
            DragSource::Tab(id) => self.tab_target(*id, at),
            _ => None,
        };
        let tree = self.tab_has_tree().then_some(&self.tree);
        if self
            .drag
            .aim(tree, at, matches!(source, DragSource::Entries(_)), movement)
        {
            cx.notify();
        }
        if let DragSource::Entries(pickup) = source {
            pickup.preview_shortcut(self.drag.insertion().is_some());
        }
        let cursor = match self.drag.mark {
            Some(DropMark::Tab(_)) => CursorStyle::ClosedHand,
            Some(DropMark::Shortcut(_)) => CursorStyle::DragLink,
            None => CursorStyle::OperationNotAllowed,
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
        self.drag.scroll_edges(source, window, cx);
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
