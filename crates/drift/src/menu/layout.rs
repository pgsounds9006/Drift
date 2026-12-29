//! Measure both popup levels in logical pixels using the same font as the rows.
use super::*;
use crate::theme::tokens::{BODY_LINE, FONT_FAMILY, ICON_SIZE, MENU_COMMAND_MIN_WIDTH, MENU_INSET};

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

pub(super) fn toolbar_width<'a>(
    window: &Window,
    labels: impl ExactSizeIterator<Item = &'a str>,
) -> Pixels {
    let count = labels.len() as f32;
    let widest = labels
        .map(|label| label_width(window, label))
        .fold(ICON_SIZE * zoom(window), Pixels::max);
    // Equal hit targets must also fit the longest translated caption.
    (widest.ceil() + TIGHT_GAP * (3. * zoom(window))) * count
}

pub(super) fn room(window: &Window, cx: &App) -> gpui_kit::Size<Pixels> {
    let area = window
        .beyond_window_area()
        .or_else(|| window.display(cx).map(|d| d.visible_bounds()));
    gpui_kit::size(
        area.map_or(px(720.), |b| (b.size.width - px(32.)).max(px(1.))),
        (area.map_or(window.viewport_size().height, |b| b.size.height) - px(36.)).max(px(1.)),
    )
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

// List padding, row padding, icon, gaps and room for checks, arrows and scrolling.
fn command_chrome(window: &Window, inset: Pixels) -> Pixels {
    (ICON_SIZE + inset * 2.) * zoom(window) + window.rem_size() * 3.5
}

pub(super) fn command_height(window: &Window, label: &str, width: Pixels) -> Pixels {
    let available = (width - command_chrome(window, MENU_INSET)).max(px(1.));
    if label_width(window, label) > available {
        label_height(window, label, available)
    } else {
        ROW_HEIGHT * zoom(window)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Wrap {
    pub(super) limit: Pixels,
    pub(super) height: Pixels,
}

pub(super) struct MenuSize {
    pub(super) width: Pixels,
    pub(super) height: Pixels,
    overflow: Option<Pixels>,
}

impl MenuSize {
    pub(super) fn primary<'a>(
        window: &Window,
        cx: &App,
        toolbar: Pixels,
        labels: impl Iterator<Item = &'a str>,
    ) -> Self {
        let padding = MENU_INSET * (2. * zoom(window)) + window.rem_size();
        let minimum = (toolbar + padding).max(px(264.) * zoom(window));
        Self::within(
            window,
            cx,
            minimum,
            room(window, cx).width,
            MENU_INSET,
            labels,
        )
    }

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
        Self::measure(
            window,
            cx,
            (MENU_COMMAND_MIN_WIDTH + INSET * 2.) * zoom(window),
            labels,
        )
    }

    pub(super) fn measure<'a>(
        window: &Window,
        cx: &App,
        minimum: Pixels,
        labels: impl Iterator<Item = &'a str>,
    ) -> Self {
        Self::within(window, cx, minimum, room(window, cx).width, INSET, labels)
    }

    pub(super) fn within<'a>(
        window: &Window,
        cx: &App,
        minimum: Pixels,
        max: Pixels,
        inset: Pixels,
        labels: impl Iterator<Item = &'a str>,
    ) -> Self {
        let height = room(window, cx).height;
        let chrome = command_chrome(window, inset);
        let widest = labels
            .map(|label| label_width(window, label))
            .fold(px(0.), Pixels::max);
        Self {
            width: (widest + chrome).ceil().max(minimum).min(max),
            height,
            overflow: (widest + chrome > max).then_some((max - chrome).max(px(1.))),
        }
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
