//! Drift owns the indicators. GPUI Base owns activation, focus and accessibility.
use crate::theme::{StateLayers, tokens::*};
use gpui_kit::{
    base::{self, CheckboxState},
    component::{ActiveTheme, Icon, IconName},
    prelude::*,
    *,
};

fn focus(style: StyleRefinement, ring: Hsla) -> StyleRefinement {
    style.shadow(vec![
        BoxShadow::new(px(0.), px(0.), ring).spread_radius(px(2.)),
    ])
}

#[derive(gpui_kit::IntoElement)]
pub(crate) struct Checkbox {
    base: base::Checkbox,
    state: CheckboxState,
    disabled: bool,
    children: Vec<AnyElement>,
}

impl Checkbox {
    pub(crate) fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            base: base::Checkbox::new(id)
                .flex()
                .items_center()
                .gap(GROUP_GAP)
                .body_text()
                .rounded(ROW_RADIUS),
            state: if checked {
                CheckboxState::Checked
            } else {
                CheckboxState::Unchecked
            },
            disabled: false,
            children: Vec::new(),
        }
    }

    #[cfg(feature = "onboarding")]
    pub(crate) fn select_all(id: impl Into<ElementId>, selected: usize, total: usize) -> Self {
        let mut row = Self::new(id, selected == total);
        if selected > 0 && selected < total {
            row.state = CheckboxState::Indeterminate;
        }
        row
    }

    pub(crate) fn label(self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.accessibility_label(label.clone()).child(label)
    }

    pub(crate) fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.base = self.base.accessibility_label(label);
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn on_change(
        mut self,
        change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.base = self.base.on_change(move |next, _, window, cx| {
            window.prevent_default();
            change(&(next == CheckboxState::Checked), window, cx);
        });
        self
    }
}

impl Styled for Checkbox {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl ParentElement for Checkbox {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(children);
    }
}

impl InteractiveElement for Checkbox {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}
impl StatefulInteractiveElement for Checkbox {}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = ControlColors::new(theme.is_dark());
        let states = StateLayers::new(theme.is_dark());
        let mark = match self.state {
            CheckboxState::Unchecked => None,
            CheckboxState::Checked => Some(IconName::Check),
            CheckboxState::Indeterminate => Some(IconName::Minus),
        };
        const GROUP: &str = "drift-checkbox";
        let indicator = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(scaled(ICON_SIZE))
            .rounded(scaled(ROW_RADIUS))
            .border_1()
            .border_color(colors.check_border)
            .when(!self.disabled, |el| {
                el.group_hover(GROUP, |s| s.border_color(colors.off))
            })
            .when_some(mark, |el, icon| {
                el.child(Icon::new(icon).size(scaled(px(14.))))
            });
        self.base
            .state(self.state)
            .disabled(self.disabled)
            .text_color(theme.foreground)
            .when(self.disabled, |el| el.opacity(CONTROL_DISABLED_OPACITY))
            .when(!self.disabled, |el| {
                el.group(GROUP)
                    .cursor_pointer()
                    .hover(|s| s.bg(states.hover))
                    .active(|s| s.bg(states.pressed))
                    .focus_visible(|s| focus(s, theme.ring))
            })
            .child(indicator)
            .children(self.children)
    }
}

#[derive(gpui_kit::IntoElement)]
pub(crate) struct Switch {
    id: ElementId,
    base: base::Switch,
    checked: bool,
    disabled: bool,
}

impl Switch {
    pub(crate) fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        let id = id.into();
        Self {
            base: base::Switch::new(id.clone()),
            id,
            checked,
            disabled: false,
        }
    }

    pub(crate) fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.base = self.base.accessibility_label(label);
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn on_change(
        mut self,
        change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.base = self
            .base
            .on_change(move |next, _, window, cx| change(&next, window, cx));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let travel = base::spring(
            (self.id, "thumb"),
            if self.checked {
                SWITCH_WIDTH - SWITCH_HEIGHT
            } else {
                px(0.)
            },
            cx.theme()
                .motion_tokens()
                .spring_move
                .with_travel(!self.disabled),
            window,
            cx,
        );
        let theme = cx.theme();
        let colors = ControlColors::new(theme.is_dark());
        let (track, thumb, diameter) = if self.checked {
            (colors.on, colors.knob, SWITCH_KNOB_ON)
        } else {
            (colors.off, colors.off, SWITCH_KNOB_OFF)
        };
        // Composite separately to keep the thumb opaque over a dimmed track.
        let tone = |color: Hsla| {
            if self.disabled {
                theme
                    .background
                    .blend(color.opacity(CONTROL_DISABLED_OPACITY))
            } else {
                color
            }
        };
        let inset = (SWITCH_HEIGHT - diameter) * 0.5 - DIVIDER_WIDTH;
        self.base
            .checked(self.checked)
            .disabled(self.disabled)
            .flex_none()
            .flex()
            .items_center()
            .rounded_full()
            .w(SWITCH_WIDTH)
            .h(SWITCH_HEIGHT)
            .border_1()
            .border_color(tone(track))
            .when(self.checked, |el| el.bg(tone(track)))
            .when(!self.disabled, |el| {
                el.cursor_pointer()
                    .hover(|s| s.border_color(theme.foreground))
                    .focus_visible(|s| focus(s, theme.ring))
            })
            .child(
                div()
                    .rounded_full()
                    .size(diameter)
                    .ml(inset + travel)
                    .bg(tone(thumb)),
            )
    }
}
