//! Widths are local to a window. Fitting a small window leaves the preferences intact.
use super::*;
use gpui_kit::base::{ResizeHandleState, Transition, resize_handle, transition};

const MIN_TABS: Pixels = px(136.);
const MIN_TREE: Pixels = px(144.);
const MIN_FILES: Pixels = px(220.);

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct PaneWidths {
    pub(crate) tabs: Pixels,
    pub(crate) tree: Pixels,
}

impl Default for PaneWidths {
    fn default() -> Self {
        Self {
            tabs: px(184.),
            tree: px(226.),
        }
    }
}

impl PaneWidths {
    pub(crate) fn restored(tabs: u32, tree: u32) -> Self {
        let mut panes = Self::default();
        // Saved widths are logical, before the user's zoom is applied.
        let max_zoom = *crate::settings::SCALES.last().unwrap() as f32 / 100.;
        for (width, min, target) in [
            (tabs, MIN_TABS, &mut panes.tabs),
            (tree, MIN_TREE, &mut panes.tree),
        ] {
            let logical = px(width as f32);
            if width <= u16::MAX as u32 && logical >= (min / max_zoom).round() {
                *target = logical;
            }
        }
        panes
    }

    pub(super) fn scaled(self, factor: f32) -> Self {
        Self {
            tabs: self.tabs * factor,
            tree: self.tree * factor,
        }
    }

    pub(super) fn fit(self, width: Pixels, show_tree: bool) -> Self {
        if !show_tree {
            return Self {
                tabs: self.tabs.min((width - MIN_FILES).max(MIN_TABS)),
                tree: px(0.),
            };
        }
        let available = (width - MIN_FILES).max(MIN_TABS + MIN_TREE);
        if self.tabs + self.tree <= available {
            return self;
        }
        let excess = self.tabs + self.tree - MIN_TABS - MIN_TREE;
        let fraction = (self.tabs - MIN_TABS) / excess;
        let tabs = MIN_TABS + ((available - MIN_TABS - MIN_TREE) * fraction).round();
        Self {
            tabs,
            tree: (available - tabs).max(MIN_TREE),
        }
    }
}

// A divider drag must never be accepted as a folder drop by the sidebar.
#[derive(Clone, Copy)]
pub(super) enum Divider {
    Tabs,
    Tree,
}

impl Render for Divider {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::Empty
    }
}

impl Divider {
    fn line(
        self,
        state: ResizeHandleState,
        options: &Design,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let duration = design::HOVER_MS.value(options);
        let target = if state == ResizeHandleState::Idle {
            0_f32
        } else {
            1.
        };
        let hover = if duration == 0 {
            target
        } else {
            transition(
                "divider-hover",
                target,
                Transition::new(Duration::from_millis(duration.into())),
                window,
                cx,
            )
        };
        let radius = design::PANE_RADIUS.pixels(options);
        let inset = design::DIVIDER_INSET.pixels(options);
        let theme = cx.theme();
        let (width, color) = match state {
            ResizeHandleState::Pressed => (
                design::ACTIVE_WIDTH.pixels(options),
                theme
                    .caret
                    .opacity(design::PRESSED_OPACITY.fraction(options)),
            ),
            ResizeHandleState::Dragging => (
                design::ACTIVE_WIDTH.pixels(options),
                theme.caret.opacity(design::DRAG_OPACITY.fraction(options)),
            ),
            ResizeHandleState::Idle | ResizeHandleState::Hovered => {
                let neutral = theme.border.blend(
                    theme
                        .muted_foreground
                        .opacity(design::HOVER_TINT.fraction(options) * hover),
                );
                let opacity = if matches!(self, Self::Tabs) {
                    hover
                } else {
                    1.
                };
                (DIVIDER_WIDTH, neutral.opacity(opacity))
            }
        };
        // Only the paint changes width. The kit owns the full-height 9px hit area.
        let line = div()
            .absolute()
            .left(relative(0.5))
            .ml(width * -0.5)
            .w(width);
        match self {
            Self::Tabs => line
                .id("tabs-divider-line")
                .top_0()
                .bottom_0()
                // Follow the workspace corners without widening the drag target.
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .h_full()
                        .w(radius.max(width) * 2.)
                        .rounded_tl(radius)
                        .rounded_bl(radius)
                        .border_l(width)
                        .border_color(color),
                ),
            Self::Tree => line.id("divider-line").top(inset).bottom(inset).bg(color),
        }
        .test_support()
        .into_any_element()
    }
}

impl Explorer {
    pub(super) fn divider(
        &self,
        divider: Divider,
        left: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = match divider {
            Divider::Tabs => "tabs-divider",
            Divider::Tree => "tree-divider",
        };
        let view = cx.weak_entity();
        let options = self.settings.design();
        let handle = resize_handle(id, Axis::Horizontal).with_appearance(std::rc::Rc::new(
            move |handle, window, cx| Some(divider.line(handle.state(), &options, window, cx)),
        ));
        div()
            .absolute()
            .top_0()
            .left(left)
            .w(px(0.))
            .h_full()
            .child(handle.on_drag(divider, move |which, _, window, cx| {
                cx.stop_propagation();
                let _ = view.update(cx, |this, cx| {
                    this.resize_pane(*which, window.mouse_position().x, window, cx)
                });
                cx.new(|_| *which)
            }))
    }

    pub(super) fn resize_pane(
        &mut self,
        divider: Divider,
        x: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let width = window.viewport_size().width;
        let show_tree = self.tab_has_tree();
        let factor = self.settings.scale();
        let visible = self.panes.scaled(factor).fit(width, show_tree);
        let min_tree = if show_tree { MIN_TREE } else { px(0.) };
        let available = (width - MIN_FILES).max(MIN_TABS + min_tree);
        let mut next = visible;
        match divider {
            Divider::Tabs => next.tabs = x.clamp(MIN_TABS, available - visible.tree),
            Divider::Tree if !show_tree => return,
            Divider::Tree => {
                next.tree = (x - visible.tabs).clamp(MIN_TREE, available - visible.tabs)
            }
        }
        if next != visible {
            next = next.scaled(1. / factor);
            if !show_tree {
                next.tree = self.panes.tree;
            }
            self.panes = next;
            cx.notify();
        }
    }
}
