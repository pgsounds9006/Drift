//! Drive capacity occupies the trailing end of the first tree caption line.
use super::*;
use crate::{places::DriveSpace, platform::region};

// Both values share the total's unit. Keep one fractional digit for small values.
fn quantity(value: f64) -> String {
    let number = if value < 10. {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    region::number(number.strip_suffix(".0").unwrap_or(&number), false)
}

pub(super) fn render(space: DriveSpace, locale: Locale, p: Palette) -> AnyElement {
    let mut unit = "b";
    let mut divisor = 1.;
    for next in ["kb", "mb", "gb", "tb", "pb", "eb"] {
        if (space.total as f64) < divisor * 1024. {
            break;
        }
        divisor *= 1024.;
        unit = next;
    }
    let used = quantity(space.used as f64 / divisor);
    let total = text::file_size(locale, unit, quantity(space.total as f64 / divisor));
    horizontal()
        .id("drive-space")
        .aria_label(format!("{used} / {total}"))
        .secondary_text()
        .text_color(p.dim)
        .whitespace_nowrap()
        .flex_shrink_0()
        .child(used)
        .child(slash(space, &p.design))
        // This is a standalone text run. Measuring Fluent's isolate controls as
        // additional glyphs can squeeze out the drive letter in a narrow tree.
        .child(total.replace(['\u{2068}', '\u{2069}'], ""))
        .test_support()
        .into_any_element()
}

#[derive(Clone, Copy)]
struct Gauge {
    width: Pixels,
    height: Pixels,
    slope: f32,
}

impl Gauge {
    fn new(options: &Design) -> Self {
        Self {
            width: design::GAUGE_WIDTH.pixels(options),
            height: design::GAUGE_HEIGHT.pixels(options),
            slope: (design::GAUGE_ANGLE.value(options) as f32)
                .to_radians()
                .tan(),
        }
    }

    // Shear a rectangle horizontally, keeping the gauge and its fill level
    // flat at both ends. Insets are measured horizontally along each scanline.
    fn contour(self, origin: Point<Pixels>, inset: Pixels, fraction: f32) -> [Point<Pixels>; 4] {
        let Self {
            width,
            height,
            slope,
        } = self;
        let span = point(width - inset * 2., px(0.));
        let bottom = origin + point(inset + inset * slope, height - inset);
        let rise = (height - inset * 2.) * fraction;
        let top = bottom + point(rise * slope, -rise);
        [bottom, bottom + span, top + span, top]
    }
}

fn slash(space: DriveSpace, options: &Design) -> impl IntoElement + use<> {
    let gauge = Gauge::new(options);
    let width = gauge.width + gauge.height * gauge.slope;
    let free = space.total - space.used;
    let threshold = design::LOW_SPACE.value(options);
    let color = if u128::from(free) * 100 <= u128::from(space.total) * u128::from(threshold) {
        rgb(USAGE_LOW_SPACE)
    } else {
        rgb(USAGE_FILL).opacity(design::GAUGE_OPACITY.fraction(options))
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let origin = bounds.center() - point(width, gauge.height) * 0.5;
            let outline = if cx.theme().is_dark() {
                USAGE_OUTLINE_DARK
            } else {
                USAGE_OUTLINE
            };
            // An even-odd fill leaves the center transparent over hover and selection.
            let mut frame = PathBuilder::fill();
            frame.add_polygon(&gauge.contour(origin, px(0.), 1.), true);
            frame.add_polygon(&gauge.contour(origin, USAGE_SLASH_BORDER, 1.), true);
            if let Ok(path) = frame.build() {
                window.paint_path(path, rgb(outline));
            }
            if space.used > 0 {
                let fraction = space.used as f32 / space.total as f32;
                let mut fill = PathBuilder::fill();
                fill.add_polygon(&gauge.contour(origin, USAGE_SLASH_BORDER, fraction), true);
                if let Ok(path) = fill.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .w(width.ceil())
    .h(gauge.height)
    .flex_shrink_0()
}

#[cfg(test)]
mod tests {
    use super::{Design, Gauge, USAGE_SLASH_BORDER};
    use gpui_kit::{point, px};

    #[test]
    fn gauge_has_horizontal_ends_and_a_constant_fill_width_at_every_level() {
        let gauge = Gauge::new(&Design::default());
        let origin = point(px(0.), px(0.));
        let [left, right, top_right, top_left] = gauge.contour(origin, px(0.), 1.);
        assert_eq!(right - left, point(px(7.), px(0.)));
        assert_eq!(left.y - top_left.y, px(18.));
        assert_eq!(top_right.y, top_left.y);
        assert!((top_left.x - px(8.39)).abs() < px(0.01));
        for fraction in [0., 0.25, 0.5, 0.9, 1.] {
            let [base, _, end, level] = gauge.contour(origin, USAGE_SLASH_BORDER, fraction);
            assert_eq!(base.y, px(17.));
            assert_eq!(level.y, px(17.) - px(16.) * fraction);
            assert_eq!(level.y, end.y);
            let edge = top_left.x * ((left.y - level.y) / left.y);
            assert!((level.x - edge - px(1.)).abs() < px(0.001));
            assert!((end.x - level.x - px(5.)).abs() < px(0.001));
        }
    }
}
