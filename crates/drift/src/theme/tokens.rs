//! Shared dimensions in logical pixels. Row heights include the gap between highlights.
use crate::settings::design;
use drift_core::v1::preferences::Design;
use gpui_kit::{Pixels, Rems, Styled, Window, px, rems};

pub(crate) const FONT_FAMILY: &str = "Segoe UI";
pub(crate) const BODY_SIZE: Pixels = px(13.);
pub(crate) const BODY_LINE: Pixels = px(18.);
pub(crate) const SECONDARY_SIZE: Pixels = px(11.);
pub(crate) const SECONDARY_LINE: Pixels = px(16.);

pub(crate) const FOOTER_BUTTON_HEIGHT: Pixels = px(36.);
pub(crate) const ROW_HEIGHT: Pixels = px(26.);
pub(crate) const TWO_LINE_HEIGHT: Pixels = px(38.);
pub(crate) const ROW_GAP: Pixels = px(1.);
pub(crate) const ROW_RADIUS: Pixels = px(4.);
pub(crate) const ICON_SIZE: Pixels = px(16.);

pub(crate) const TIGHT_GAP: Pixels = px(2.);
pub(crate) const INSET: Pixels = px(4.);
pub(crate) const ICON_GAP: Pixels = px(6.);
pub(crate) const PANE_INSET: Pixels = px(6.);
// The overlay covers the full track even when only its narrower thumb is visible.
pub(crate) const SCROLLBAR_GUTTER: Pixels = gpui_kit::base::Scrollbar::width();
pub(crate) const GROUP_GAP: Pixels = px(8.);
pub(crate) const SECTION_GAP: Pixels = px(12.);

pub(crate) fn tab_footer_height() -> Pixels {
    FOOTER_BUTTON_HEIGHT + PANE_INSET * 2.
}

// Reserve a pixel on each side even at the narrowest gauge setting.
pub(crate) const USAGE_SLASH_BORDER: Pixels = px(1.);
pub(crate) const USAGE_OUTLINE: u32 = 0xb0b0b0;
pub(crate) const USAGE_OUTLINE_DARK: u32 = 0x858585;
pub(crate) const USAGE_FILL: u32 = 0x0070cb;
pub(crate) const USAGE_LOW_SPACE: u32 = 0xff0000;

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

    fn caption_hint(self, options: &Design) -> Self {
        // Overlap the line boxes while keeping the full height for descenders.
        self.text_size(scaled(design::HINT_SIZE.pixels(options)))
            .line_height(scaled(SECONDARY_LINE))
            .mt(scaled(-design::HINT_OVERLAP.pixels(options)))
    }
}

impl<T: Styled> Typography for T {}
