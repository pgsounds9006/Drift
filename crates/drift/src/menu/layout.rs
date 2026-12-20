//! Measure both popup levels in logical pixels using the same font as the rows.
use super::*;
use crate::theme::tokens::{SECONDARY_SIZE, zoom};

fn label_width(window: &Window, label: &str, size: Pixels) -> Pixels {
    let mut style = window.text_style();
    style.font_family = FONT_FAMILY.into();
    let text = label.replace(['\r', '\n'], " ");
    let run = style.to_run(text.len());
    window
        .text_system()
        .shape_line(text.into(), size * zoom(window), &[run], None)
        .width
}

pub(super) fn toolbar_width<'a>(window: &Window, labels: impl Iterator<Item = &'a str>) -> Pixels {
    labels
        .map(|label| {
            label_width(window, label, SECONDARY_SIZE).max(ICON_SIZE) + INSET * 2. + TIGHT_GAP * 2.
        })
        .sum()
}

// The kit computes the row's height before the flex label receives its
// final width. Give oversized labels their wrapped height on that first pass.
fn label_height(window: &Window, text: &str, available: Pixels) -> Pixels {
    let mut style = window.text_style();
    style.font_family = FONT_FAMILY.into();
    let run = style.to_run(text.len());
    let lines = window
        .text_system()
        .shape_text(
            text.to_owned().into(),
            BODY_SIZE * zoom(window),
            &[run],
            Some(available),
            None,
        )
        .unwrap_or_default();
    lines
        .iter()
        .map(|line| line.size(BODY_LINE * zoom(window)).height)
        .sum::<Pixels>()
        .max(ROW_HEIGHT * zoom(window))
}

#[derive(Clone, Copy)]
pub(crate) struct Wrap {
    pub(super) limit: Pixels,
    pub(super) height: Pixels,
}

pub(super) struct MenuSize {
    width: Pixels,
    height: Pixels,
    overflow: Option<Pixels>,
}

impl MenuSize {
    pub(super) fn measure<'a>(
        window: &Window,
        cx: &App,
        minimum: Pixels,
        labels: impl Iterator<Item = &'a str>,
    ) -> Self {
        let area = window
            .beyond_window_area()
            .or_else(|| window.display(cx).map(|d| d.visible_bounds()));
        let max = area.map_or(px(720.), |b| (b.size.width - px(32.)).max(px(1.)));
        let available_height = area.map_or(window.viewport_size().height, |b| b.size.height);
        let height = (available_height - px(36.)).max(px(1.));
        // Popup padding, row padding, 16px art, gaps, trailing check or arrow
        // and scrollbar gutter. Reserve both columns even while icons load.
        let chrome = ICON_SIZE + window.rem_size() * 4.;
        let widest = labels
            .map(|label| label_width(window, label, BODY_SIZE))
            .fold(px(0.), Pixels::max);
        Self {
            width: (widest + chrome).ceil().max(minimum).min(max),
            height,
            overflow: (widest + chrome > max).then_some((max - chrome).max(px(1.))),
        }
    }

    pub(super) fn wrap(&self, window: &Window, label: &str) -> Option<Wrap> {
        let limit = self.overflow?;
        (label_width(window, label, BODY_SIZE) > limit).then(|| Wrap {
            limit,
            height: label_height(window, label, limit),
        })
    }

    pub(super) fn apply(&self, menu: PopupMenu) -> PopupMenu {
        menu.min_w(self.width)
            .max_w(self.width)
            .max_h(self.height)
            .check_side(Side::Right)
            .scrollable(true)
    }
}
