//! One surface for two independently measured lists. A canvas paints behind
//! both columns without introducing an input region in the missing corner.
use super::*;
use gpui_kit::{component::ActiveTheme, *};

pub(super) fn backdrop(
    left: Rc<Cell<Bounds<Pixels>>>,
    right: Rc<Cell<Option<Bounds<Pixels>>>>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let Some(right) = right.get() else { return };
            let left = left.get();
            let radius = cx
                .theme()
                .radius
                .min(left.size.height.min(right.size.height) * 0.5);
            let step = radius.min((left.bottom() - right.bottom()).abs() * 0.5);
            let shadow = BoxShadow::new(px(0.), px(3.), black().opacity(0.16)).blur_radius(px(5.));
            for rect in [left, right] {
                window.paint_drop_shadows(
                    rect,
                    Corners::all(radius),
                    std::slice::from_ref(&shadow),
                );
            }
            let (x, y) = (left.left(), left.top());
            let end = right.right();
            let seam = left.right();
            let (a, b) = (left.bottom(), right.bottom());
            let outline = |mut path: PathBuilder| {
                let r = radius;
                let zero = px(0.);
                path.move_to(point(x + r, y));
                path.line_to(point(end - r, y));
                path.arc_to(point(r, r), zero, false, true, point(end, y + r));
                path.line_to(point(end, b - r));
                path.arc_to(point(r, r), zero, false, true, point(end - r, b));
                if step > zero {
                    let up = b > a;
                    let dy = if up { -step } else { step };
                    path.line_to(point(seam + step, b));
                    path.arc_to(point(step, step), zero, false, up, point(seam, b + dy));
                    path.line_to(point(seam, a - dy));
                    path.arc_to(point(step, step), zero, false, !up, point(seam - step, a));
                }
                path.line_to(point(x + r, a));
                path.arc_to(point(r, r), zero, false, true, point(x, a - r));
                path.line_to(point(x, y + r));
                path.arc_to(point(r, r), zero, false, true, point(x + r, y));
                path.close();
                path.build()
            };
            if let Ok(path) = outline(PathBuilder::fill()) {
                window.paint_path(path, cx.theme().popover);
            }
            if let Ok(path) = outline(PathBuilder::stroke(px(1.))) {
                window.paint_path(path, cx.theme().border);
            }
        },
    )
    .absolute()
    .inset_0()
}
