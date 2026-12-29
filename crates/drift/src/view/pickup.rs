//! A click belongs to the row. Only the drag may start at a nearby name.
use gpui_kit::{Bounds, Pixels, Point, px};

// Only locations laid out for this frame participate in hit testing.
pub(super) type VisibleNames = std::rc::Rc<std::cell::RefCell<Vec<FileBounds>>>;

#[derive(Clone, Copy)]
pub(super) struct FileBounds {
    pub ordinal: u64,
    pub name: Bounds<Pixels>,
    pub icon: Bounds<Pixels>,
}

fn distance_squared(at: Point<Pixels>, rect: Bounds<Pixels>) -> f32 {
    let dx = f32::from((rect.left() - at.x).max(at.x - rect.right()).max(px(0.)));
    let dy = f32::from((rect.top() - at.y).max(at.y - rect.bottom()).max(px(0.)));
    dx * dx + dy * dy
}

/// Both the list and the settings sample use window coordinates. The caller
/// supplies the ordinary click target, independent of the pickup radius.
pub(super) fn target(
    at: Point<Pixels>,
    columns: Bounds<Pixels>,
    row: Option<u64>,
    radius: Option<Pixels>,
    files: &[FileBounds],
) -> Option<u64> {
    if !columns.contains(&at) || at.x >= columns.right() {
        return None;
    }
    let Some(radius) = radius else { return row };
    let limit = f32::from(radius).powi(2);
    let mut closest = None;
    for file in files {
        if file.icon.contains(&at) {
            return Some(file.ordinal);
        }
        let name = file.name.intersect(&columns);
        if name.size.width <= px(0.) || name.size.height <= px(0.) {
            continue;
        }
        let distance = distance_squared(at, name);
        // At equal distance prefer the clicked row, then the upper name.
        let rank = (
            distance,
            Some(file.ordinal) != row,
            name.top(),
            file.ordinal,
        );
        if distance <= limit && closest.is_none_or(|best| rank < best) {
            closest = Some(rank);
        }
    }
    closest.map(|(_, _, _, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn radius_is_euclidean_and_clipped_to_the_viewport() {
        let file = FileBounds {
            ordinal: 7,
            name: rect(60., 50., 40., 18.),
            icon: rect(38., 51., 16., 16.),
        };
        let hit = |x, y, radius| {
            target(
                point(px(x), px(y)),
                rect(10., 10., 140., 120.),
                None,
                Some(px(radius)),
                &[file],
            )
        };
        assert_eq!(hit(132., 68., 32.), Some(7));
        assert_eq!(hit(119., 93., 32.), Some(7));
        assert_eq!(hit(124., 92., 32.), None);
        assert_eq!(hit(124., 92., 36.), Some(7));
        assert_eq!(hit(41., 25., 32.), Some(7));
        assert_eq!(hit(28., 56., 32.), Some(7));
        assert_eq!(hit(151., 56., 64.), None);
        assert_eq!(hit(80., 9., 64.), None);
        assert_eq!(hit(46., 58., 0.), Some(7));
        assert_eq!(hit(55., 58., 0.), None);
        assert_eq!(hit(65., 58., 0.), Some(7));
    }

    #[test]
    fn ties_are_independent_of_paint_order() {
        let upper = FileBounds {
            ordinal: 9,
            name: rect(30., 10., 110., 16.),
            icon: rect(8., 10., 16., 16.),
        };
        let lower = FileBounds {
            ordinal: 1,
            name: rect(30., 36., 30., 16.),
            icon: rect(8., 36., 16., 16.),
        };
        for files in [[upper, lower], [lower, upper]] {
            let hit = |x, row, radius| {
                target(
                    point(px(x), px(31.)),
                    rect(0., 0., 180., 90.),
                    row,
                    radius,
                    &files,
                )
            };
            assert_eq!(hit(45., Some(1), Some(px(32.))), Some(1));
            assert_eq!(hit(45., None, Some(px(32.))), Some(9));
            assert_eq!(hit(90., Some(1), Some(px(32.))), Some(9));
            assert_eq!(hit(90., Some(1), None), Some(1));
        }
    }
}
