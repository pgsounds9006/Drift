//! Small, theme-aware drawings in a 16-unit square. The slot follows UI zoom.
use crate::theme::tokens::menu_icon_colors;
use gpui_kit::{component::ActiveTheme, prelude::*, *};

#[derive(Clone, Copy)]
pub(crate) enum ColorIcon {
    Usage,
    Section,
    Group,
}

impl ColorIcon {
    pub(super) fn render(self) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let colors = menu_icon_colors(cx.theme().is_dark());
                let unit = bounds.size.width / 16.;
                let at = |x, y| bounds.origin + point(unit * x, unit * y);
                let rect = |x, y, w, h, radius, color: Rgba| {
                    fill(Bounds::new(at(x, y), size(unit * w, unit * h)), color)
                        .corner_radii(unit * radius)
                };
                match self {
                    Self::Usage => {
                        // Leave a transparent seam between slices on any row background.
                        let radius = point(unit * 6.5, unit * 6.5);
                        for (center, start, end, color) in [
                            (at(7.5, 8.5), at(7.5, 15.), at(7.5, 2.), colors.blue),
                            (at(8.5, 7.5), at(8.5, 1.), at(15., 7.5), colors.teal),
                            (at(8.5, 8.5), at(15., 8.5), at(8.5, 15.), colors.amber),
                        ] {
                            let mut wedge = PathBuilder::fill();
                            wedge.move_to(center);
                            wedge.line_to(start);
                            wedge.arc_to(radius, px(0.), false, true, end);
                            wedge.close();
                            if let Ok(path) = wedge.build() {
                                window.paint_path(path, color);
                            }
                        }
                    }
                    Self::Section => {
                        // Section heading with two indented entries.
                        window.paint_quad(rect(1., 2., 14., 4., 1.25, colors.violet));
                        window.paint_quad(rect(2., 7.5, 2., 6.5, 1., colors.violet));
                        window.paint_quad(rect(5.5, 7.5, 9., 2.5, 1., colors.blue));
                        window.paint_quad(rect(5.5, 11.5, 7., 2.5, 1., colors.teal));
                    }
                    Self::Group => {
                        // Offset folder tabs stay legible at the smallest scale.
                        window.paint_quad(rect(4., 1.5, 5., 3., 1., colors.blue));
                        window.paint_quad(rect(4., 3., 11., 8., 1.5, colors.blue));
                        window.paint_quad(rect(1., 5., 5.5, 3., 1., colors.amber));
                        window.paint_quad(rect(1., 6.5, 11.5, 8., 1.5, colors.amber));
                    }
                }
            },
        )
        .size_full()
    }
}
