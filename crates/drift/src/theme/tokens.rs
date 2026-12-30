//! Shared dimensions in logical pixels. Row heights include the gap between highlights.
use crate::{
    localization::{Message, text},
    settings::design,
};
use gpui_kit::{Pixels, Rems, Rgba, Styled, Window, px, rems, rgb};

pub(crate) const FONT_FAMILY: &str = "Segoe UI";
pub(crate) const BODY_SIZE: Pixels = px(13.);
pub(crate) const BODY_LINE: Pixels = px(18.);
pub(crate) const SECONDARY_SIZE: Pixels = px(11.);
pub(crate) const SECONDARY_LINE: Pixels = px(16.);

pub(crate) const ROW_HEIGHT: Pixels = px(26.);
pub(crate) const TWO_LINE_HEIGHT: Pixels = px(38.);
pub(crate) const ROW_GAP: Pixels = px(1.);
pub(crate) const ROW_RADIUS: Pixels = px(4.);
pub(crate) const ICON_SIZE: Pixels = px(16.);

pub(crate) const SWITCH_WIDTH: Pixels = px(36.);
pub(crate) const SWITCH_HEIGHT: Pixels = px(20.);
pub(crate) const SWITCH_KNOB_ON: Pixels = px(14.);
pub(crate) const SWITCH_KNOB_OFF: Pixels = px(10.);
pub(crate) const CONTROL_DISABLED_OPACITY: f32 = 0.37;

pub(crate) struct ControlColors {
    pub check_border: gpui_kit::Hsla,
    pub on: gpui_kit::Hsla,
    pub knob: gpui_kit::Hsla,
    pub off: gpui_kit::Hsla,
}

impl ControlColors {
    pub fn new(dark: bool) -> Self {
        let gray = |light, night| rgb(if dark { night } else { light }).into();
        Self {
            check_border: gray(0xe4e4e4, 0x3e3e3e),
            on: gray(0x737373, 0xbcbcbc),
            knob: gray(0xffffff, 0x202020),
            off: gray(0x858585, 0x999999),
        }
    }
}

pub(crate) const TIGHT_GAP: Pixels = px(2.);
pub(crate) const INSET: Pixels = px(4.);
pub(crate) const ICON_GAP: Pixels = px(6.);
pub(crate) const PANE_INSET: Pixels = px(6.);
// The overlay covers the full track even when only its narrower thumb is visible.
pub(crate) const SCROLLBAR_GUTTER: Pixels = gpui_kit::base::Scrollbar::width();
pub(crate) const GROUP_GAP: Pixels = px(8.);
pub(crate) const SECTION_GAP: Pixels = px(12.);

// Total spacing between hit targets, including the normal row gap.
pub(crate) const MENU_ROW_GAP: Pixels = TIGHT_GAP;
pub(crate) const MENU_GROUP_GAP: Pixels = px(16.);
pub(crate) const MENU_INSET: Pixels = SECTION_GAP;
// Usable row width shared by extensions and flyouts, before list padding.
pub(crate) const MENU_COMMAND_MIN_WIDTH: Pixels = px(212.);

pub(crate) struct MenuIconColors {
    pub blue: Rgba,
    pub teal: Rgba,
    pub amber: Rgba,
    pub violet: Rgba,
}

pub(crate) fn menu_icon_colors(dark: bool) -> MenuIconColors {
    let tone = |light, night| rgb(if dark { night } else { light });
    MenuIconColors {
        blue: tone(0x2273d6, 0x62aaff),
        teal: tone(0x079987, 0x45cdb4),
        amber: tone(0xf5a01a, 0xffc359),
        violet: tone(0x7650c4, 0xb197f5),
    }
}

pub(crate) fn tab_footer_height() -> Pixels {
    TWO_LINE_HEIGHT + PANE_INSET * 2.
}

// Reserve a pixel on each side even at the narrowest gauge setting.
pub(crate) const USAGE_SLASH_BORDER: Pixels = px(1.);
pub(crate) const USAGE_OUTLINE: u32 = 0xb0b0b0;
pub(crate) const USAGE_OUTLINE_DARK: u32 = 0x858585;
pub(crate) const USAGE_FILL: u32 = 0x0070cb;
pub(crate) const USAGE_LOW_SPACE: u32 = 0xff0000;

// The index is saved with the section. Light bars carry white numbers,
// dark-mode bars carry black numbers, with at least 4.5:1 contrast.
pub(crate) const SECTION_COLORS: [(Message, u32, u32); 5] = [
    (text::SECTION_VIOLET, 0x6954cd, 0xa99afa),
    (text::SECTION_TEAL, 0x078574, 0x49c9b3),
    (text::SECTION_BLUE, 0x2870c9, 0x6daeff),
    (text::SECTION_ORANGE, 0xb55d0f, 0xf8a956),
    (text::SECTION_ROSE, 0xc4476a, 0xf481a2),
];

pub(crate) fn section_color(index: u32, dark_mode: bool) -> Rgba {
    let (_, light, dark) = SECTION_COLORS[index as usize % SECTION_COLORS.len()];
    rgb(if dark_mode { dark } else { light })
}

pub(crate) const DIVIDER_WIDTH: Pixels = px(1.);

// Kit controls use rems. Keep Drift typography in the same units and
// convert measured text to logical pixels before applying the native DPI.
pub(crate) fn scaled(value: Pixels) -> Rems {
    rems(f32::from(value) / 16.)
}

pub(crate) fn zoom(window: &Window) -> f32 {
    f32::from(window.rem_size()) / 16.
}

// Truncated labels clip on both axes. Keep the line box tall enough for descenders.
pub(crate) trait Typography: Styled {
    fn title_text(self) -> Self {
        self.text_size(scaled(px(21.))).line_height(scaled(px(28.)))
    }

    fn body_text(self) -> Self {
        self.text_size(scaled(BODY_SIZE))
            .line_height(scaled(BODY_LINE))
    }

    fn secondary_text(self) -> Self {
        self.text_size(scaled(SECONDARY_SIZE))
            .line_height(scaled(SECONDARY_LINE))
    }

    fn caption_hint(self, options: &design::Resolved) -> Self {
        // Overlap the line boxes while keeping the full height for descenders.
        self.text_size(scaled(options.hint_size))
            .line_height(scaled(SECONDARY_LINE))
            .mt(scaled(-options.hint_overlap))
    }
}

impl<T: Styled> Typography for T {}
