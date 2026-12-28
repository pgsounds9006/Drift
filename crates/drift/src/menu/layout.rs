//! Measure both popup levels in logical pixels using the same font as the rows.
use super::*;
use crate::theme::tokens::{BODY_LINE, FONT_FAMILY, ICON_SIZE};

// PopupMenu renders submenu triggers and stock items at text_sm (0.875rem).
// Custom rows, toolbar buttons and text measurement share that same scale.
const LABEL_SIZE: Pixels = px(14.);

pub(super) fn label() -> gpui_kit::Div {
    div()
        .font_family(FONT_FAMILY)
        .text_size(scaled(LABEL_SIZE))
        .line_height(scaled(BODY_LINE))
        .whitespace_normal()
}

fn label_width(window: &Window, label: &str) -> Pixels {
    let mut style = window.text_style();
    style.font_family = FONT_FAMILY.into();
    let text = label.replace(['\r', '\n'], " ");
    let run = style.to_run(text.len());
    window
        .text_system()
        .shape_line(text.into(), LABEL_SIZE * zoom(window), &[run], None)
        .width
}

pub(super) fn toolbar_width<'a>(window: &Window, labels: impl Iterator<Item = &'a str>) -> Pixels {
    let scale = zoom(window);
    let padding = (INSET + TIGHT_GAP) * (2. * scale);
    labels
        .map(|label| label_width(window, label).max(ICON_SIZE * scale) + padding)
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
            LABEL_SIZE * zoom(window),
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
    pub(super) width: Pixels,
    height: Pixels,
    overflow: Option<Pixels>,
}

impl MenuSize {
    pub(super) fn root<'a>(
        window: &Window,
        cx: &App,
        toolbar: Pixels,
        labels: impl Iterator<Item = &'a str>,
    ) -> Self {
        // The kit adds 0.25rem of list padding and 0.5rem of row padding per side.
        let minimum = (toolbar + window.rem_size() * 1.5).max(px(264.) * zoom(window));
        Self::measure(window, cx, minimum, labels)
    }

    pub(super) fn child<'a>(
        window: &Window,
        cx: &App,
        labels: impl Iterator<Item = &'a str>,
    ) -> Self {
        Self::measure(window, cx, px(220.) * zoom(window), labels)
    }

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
        let chrome = ICON_SIZE * zoom(window) + window.rem_size() * 4.;
        let widest = labels
            .map(|label| label_width(window, label))
            .fold(px(0.), Pixels::max);
        Self {
            width: (widest + chrome).ceil().max(minimum).min(max),
            height,
            overflow: (widest + chrome > max).then_some((max - chrome).max(px(1.))),
        }
    }

    pub(super) fn with_footer(mut self, window: &Window) -> Self {
        self.height = (self.height - ROW_HEIGHT * zoom(window)).max(px(1.));
        self
    }

    pub(super) fn wrap(&self, window: &Window, label: &str) -> Option<Wrap> {
        let limit = self.overflow?;
        (label_width(window, label) > limit).then(|| Wrap {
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
