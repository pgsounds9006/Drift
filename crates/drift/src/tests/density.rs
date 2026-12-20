use super::*;
use gpui_kit::{Hsla, Window, component::ActiveTheme, point};
use std::time::Duration;

#[gpui_kit::test]
fn compact_captions_reserve_both_lines_for_descenders(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\gpy\pg"]);
    for scale in [1., 1.25, 1.5, 2.] {
        cx.simulate_window_scale_factor_change(app.window.into(), scale);
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let view = app.view.read(cx);
            let address = view.address.read(cx);
            let text = address.range_to_bounds(&(0..address.text().len())).unwrap();
            let frame = w.find("path-bar").bounds();
            let bar = w.find("title-bar").bounds();
            let above = frame.top() - bar.top();
            let below = bar.bottom() - frame.bottom();
            // At fractional scales the two margins can differ by one device pixel.
            assert!((above - below).abs() * scale <= px(1.001));
            for gap in [above, below] {
                assert!(
                    (gap - px(8.)).abs() * scale <= px(1.001),
                    "{gap:?} at {scale}x"
                );
            }
            let scaled = frame.scale(scale);
            assert!(
                w.painted_quads().iter().any(|quad| {
                    quad.bounds == scaled
                        && (2. * quad.corner_radii.top_left.0 - scaled.size.height.0).abs() <= 1.
                }),
                "rounded bar at {scale}x"
            );
            assert!(text.top() > frame.top() && text.bottom() < frame.bottom());
            let input = w.find("path").bounds();
            assert!(input.top() >= frame.top() && input.bottom() <= frame.bottom());
            assert!((text.center().y - frame.center().y).abs() * scale <= px(1.));

            let tab = view.session.active_tab_id;
            let row = w.find(("tab", tab)).bounds();
            let title = w.find(("tab-title", tab)).bounds();
            let hint = w.find(("tab-parent", tab)).bounds();
            // At 125%, 38 logical pixels span 47.5 device pixels.
            for (bounds, height) in [(row, 38.), (title, 18.), (hint, 16.)] {
                let error = (bounds.size.height - px(height)).abs() * scale;
                assert!(error <= px(0.501), "{bounds:?} at {scale}x");
            }
            let overlap = title.bottom() - hint.top();
            assert!(
                (overlap - px(2.)).abs() * scale <= px(0.501),
                "{overlap:?} at {scale}x"
            );
            for gap in [title.top() - row.top(), row.bottom() - hint.bottom()] {
                assert!(
                    (gap - px(3.)).abs() * scale <= px(1.001),
                    "{gap:?} at {scale}x"
                );
            }
        })
        .unwrap();
    }
}

pub(super) fn assert_no_hover_fill(
    w: &mut Window,
    cx: &mut gpui_kit::App,
    id: impl Into<gpui_kit::ElementId>,
) {
    let id = id.into();
    let row = w.find(id.clone()).bounds();
    w.hover(id.clone(), cx);
    w.render_frame(cx);
    assert_eq!(w.find(id.clone()).bounds(), row);
    let center = row.center().scale(w.scale_factor());
    assert!(
        !w.painted_quads().iter().any(|q| {
            q.bounds.contains(&center)
                && q.content_mask.bounds.contains(&center)
                && q.background.as_solid() == Some(cx.theme().accent)
        }),
        "{id:?}"
    );
}

#[gpui_kit::test]
fn hovering_navigation_rows_reveals_actions_without_a_gray_fill(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    scan(&app, vec![entry(1, "file.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let first = app.view.read(cx).session.active_tab_id;
        assert_no_hover_fill(w, cx, ("entry", 1_u64));
        assert_eq!(w.find(("entry", 1_u64)).selected(), Some(false));
        assert_no_hover_fill(w, cx, "place-1");
        assert!(w.find("place-arrow").visible());
        w.click("new", cx);
        w.render_frame(cx);
        assert_no_hover_fill(w, cx, ("tab", first));
        assert!(w.find(("close", first)).visible());
        assert_ne!(app.view.read(cx).session.active_tab_id, first);
    })
    .unwrap();
}

#[gpui_kit::test]
fn selection_gap_is_painted_inside_the_hit_target(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "g.bmp"), entry(2, "p.jpg")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let first = w.find(("entry", 1_u64)).bounds();
        let next = w.find(("entry", 2_u64)).bounds();
        assert_eq!(first.size.height, px(26.));
        assert_eq!(first.bottom(), next.top());
        let at = point(
            w.find(("entry-name", 1_u64)).bounds().center().x,
            first.bottom() - px(0.5),
        );
        w.pointer_move(at, None, cx);
        w.pointer_down(at, MouseButton::Left, cx);
        w.pointer_up(at, MouseButton::Left, cx);
        w.render_frame(cx);
        assert_eq!(w.find(("entry", 1_u64)).selected(), Some(true));
        w.press("ctrl-a", cx);
        w.render_frame(cx);
        let tab = app.view.read(cx).session.active_tab_id;
        let quads = w.painted_quads();
        for (row, color) in [
            (first, cx.theme().selection),
            (next, cx.theme().selection),
            (w.find("place-1").bounds(), cx.theme().accent),
            (w.find(("tab", tab)).bounds(), cx.theme().background),
        ] {
            let fill = quads
                .iter()
                .find(|q| {
                    q.background.as_solid() == Some(color)
                        && q.bounds.contains(&row.center().scale(w.scale_factor()))
                        && q.bounds.top() == row.top().scale(w.scale_factor())
                })
                .expect("row background");
            assert_eq!(
                fill.bounds.bottom(),
                (row.bottom() - px(2.)).scale(w.scale_factor())
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn active_tab_joins_the_workspace_above_and_below_the_row(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL; 3]);
    for scale in [1., 1.25, 1.5, 2.] {
        cx.simulate_window_scale_factor_change(app.window.into(), scale);
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            for key in ["ctrl-1", "ctrl-2"] {
                w.press(key, cx);
                w.render_frame(cx);
                let active = app.view.read(cx).session.active_tab_id;
                let tab = w.find(("tab", active)).bounds().scale(scale);
                let tabs = w.find("tabs").bounds().scale(scale);
                let outline = cx.theme().foreground.opacity(0.15);
                let quads = w.painted_quads();
                assert!(quads.iter().any(|q| {
                    q.bounds.contains(&tab.center())
                        && q.border_color == outline
                        && q.border_widths.left.0 > 0.
                        && q.border_widths.right.0 == 0.
                }));
                // No title-bar rule over the tab strip. The upper join of the
                // first tab extends into that space, outside the list viewport.
                assert!(!quads.iter().any(|q| {
                    q.bounds
                        .contains(&point(tabs.center().x, tabs.top() - px(0.5).scale(scale)))
                        && q.bounds.size.height.0 <= 2. * scale
                        && q.background.as_solid() == Some(cx.theme().border)
                }));
                let turns: Vec<_> = w
                    .painted_scene()
                    .paths
                    .iter()
                    .map(|path| path.painted_bounds())
                    .filter(|b| (b.right().0 - tabs.right().0).abs() <= 1.)
                    .collect();
                assert_eq!(turns.len(), 4, "{key} at {scale}x: {turns:?}");
                for y in [tab.top().0 - 4. * scale, tab.bottom().0 + 2. * scale] {
                    assert_eq!(
                        turns
                            .iter()
                            .filter(|b| (b.center().y.0 - y).abs() <= 1.5)
                            .count(),
                        2,
                        "{key} at {scale}x: {turns:?}"
                    );
                }
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn tab_corners_do_not_compound_the_border_color(cx: &mut TestAppContext) {
    use crate::settings::design::{ROW_GAP, TAB_BORDER};
    use gpui_kit::{Scene, WindowAppearance, platform::current_headless_renderer};

    let app = open(cx, &[LOCAL]);
    let mut renderer = current_headless_renderer().unwrap().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    for scale in [1., 1.25, 1.5, 2.] {
        cx.simulate_window_scale_factor_change(app.window.into(), scale);
        cx.update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |view, cx| {
                view.set_design(TAB_BORDER, 18, cx);
                view.set_design(ROW_GAP, 0, cx);
            });
            for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
                crate::theme::apply(mode, None, cx);
                w.refresh();
                w.render_frame(cx);
                let tabs = w.find("tabs").bounds();
                let pixel = |v| w.pixel_snap(v).scale(scale).0.round() as u32;
                let x = pixel(tabs.right());
                let top = pixel(tabs.top());
                let bottom = pixel(tabs.top() + px(38.));
                let reach = pixel(px(10.));
                // Replay just the surfaces and curves without the test font atlas.
                let mut scene = Scene::default();
                for quad in w.painted_quads() {
                    scene.insert_primitive(quad);
                }
                for path in &w.painted_scene().paths {
                    scene.insert_primitive(path.clone());
                }
                scene.finish();
                let image = renderer
                    .render_scene_to_image(&scene, w.viewport_size().to_device_pixels(scale))
                    .unwrap();
                // A neutral theme lets us compare one channel, allowing for rounding.
                let red = |x, y| i16::from(image.get_pixel(x, y)[0]);
                let straight = red(x - 2 * reach, top);
                let paper = red(x + 4, top + 5);
                assert!(straight.abs_diff(paper) > 25);
                for y in (top - reach..top + 2).chain(bottom - 2..bottom + reach) {
                    for col in x - reach..x {
                        let channel = red(col, y);
                        assert!(
                            channel.abs_diff(paper) <= straight.abs_diff(paper) + 1,
                            "{mode:?} {scale}x ({col}, {y}) corner {channel}, straight {straight}"
                        );
                    }
                }
            }
        })
        .unwrap();
    }
}

fn line_color(w: &Window, id: &'static str) -> Option<Hsla> {
    let line = w.find(id).bounds().scale(w.scale_factor());
    w.painted_quads()
        .into_iter()
        .find_map(|q| {
            if q.bounds == line {
                q.background.as_solid()
            } else if q.bounds.origin == line.origin
                && q.bounds.bottom() == line.bottom()
                && q.border_widths.left == line.size.width
            {
                Some(q.border_color)
            } else {
                None
            }
        })
        .filter(|color| color.a > 0.)
}

#[gpui_kit::test]
fn dividers_fade_independently_and_thicken_without_moving_panes(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let clock = cx.executor().clone();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let tree = w.find("places").bounds();
        let band = w.find("tree-divider").bounds();
        let line = w.find("divider-line").bounds();
        assert_eq!(band.size.width, px(9.));
        assert_eq!(line.size.width, px(1.));
        assert_eq!(line.top() - band.top(), px(6.));
        assert_eq!(band.bottom() - line.bottom(), px(6.));
        assert_eq!(line_color(w, "tabs-divider-line"), None);
        let border = cx.theme().border;
        let accent = cx.theme().caret;
        assert_eq!(line_color(w, "divider-line"), Some(border));
        w.hover("tree-divider", cx);
        w.render_frame(cx);
        clock.advance_clock(Duration::from_millis(50));
        w.render_frame(cx);
        let mid = line_color(w, "divider-line").unwrap();
        clock.advance_clock(Duration::from_millis(50));
        w.render_frame(cx);
        let hover = line_color(w, "divider-line").unwrap();
        let contrast = |color: Hsla| (color.l - border.l).abs();
        assert!(contrast(mid) > 0. && contrast(mid) < contrast(hover));
        assert_eq!(w.find("divider-line").bounds(), line);
        assert_eq!(line_color(w, "tabs-divider-line"), None);
        w.pointer_down(band.center(), MouseButton::Left, cx);
        w.render_frame(cx);
        let pressed = w.find("divider-line").bounds();
        assert_eq!(pressed.size.width, px(2.));
        assert_eq!(pressed.center(), line.center());
        assert_eq!(w.find("places").bounds(), tree);
        assert_eq!(line_color(w, "divider-line"), Some(accent.opacity(0.6)));
        let end = band.center() + point(px(16.), px(0.));
        w.pointer_move(end, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert_eq!(w.find("divider-line").bounds().size.width, px(2.));
        assert_eq!(line_color(w, "divider-line"), Some(accent.opacity(0.9)));
        w.pointer_up(end, MouseButton::Left, cx);
        w.hover("tabs-divider", cx);
        w.render_frame(cx);
        clock.advance_clock(Duration::from_millis(100));
        w.render_frame(cx);
        assert_eq!(line_color(w, "tabs-divider-line"), Some(hover));
        assert_eq!(line_color(w, "divider-line"), Some(border));
    })
    .unwrap();
}
