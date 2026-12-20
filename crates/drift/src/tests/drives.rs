use super::*;
use crate::{
    localization::Locale,
    places::{DriveInfo, DriveSpace, Drives},
};
use gpui_kit::{WindowAppearance, rgb};

fn slash_colors(w: &mut gpui_kit::Window, id: &'static str) -> Vec<gpui_kit::Hsla> {
    let area = w
        .within(id)
        .find("drive-space")
        .bounds()
        .scale(w.scale_factor());
    let mut paints = Vec::new();
    for path in &w.painted_scene().paths {
        if area.contains(&path.painted_bounds().center()) {
            path.append_to(&mut paints, &mut Vec::new(), &mut Vec::new());
        }
    }
    paints
        .into_iter()
        .filter_map(|paint| paint.color.as_solid())
        .collect()
}

#[gpui_kit::test]
fn drive_root_accepts_paste_and_path_copy_but_not_cut(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let root = PathBuf::from(r"C:\");
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.replace_drives(
                Drives {
                    visible: vec![root.clone()],
                    ..Default::default()
                },
                cx,
            );
        });
        w.render_frame(cx);
        w.click("place-2", cx);
        w.press("ctrl-x", cx);
        assert!(app.commands.is_empty());
        w.press("ctrl-shift-c", cx);
        assert_eq!(app.copied.borrow().as_slice(), std::slice::from_ref(&root));
        w.press("ctrl-c", cx);
        let copy = app.commands.try_recv().unwrap();
        assert_eq!(copy.operation(), Operation::Copy);
        assert_eq!(copy.items, [filesystem::item_target(&root, true)]);
        w.right_click("place-2", cx);
        w.render_frame(cx);
        let locale = app.view.read(cx).locale;
        assert_eq!(
            w.find_by_label(locale.text(text::FILE_CUT)).disabled(),
            Some(true)
        );
        assert_ne!(
            w.find_by_label(locale.text(text::FILE_COPY_PATH))
                .disabled(),
            Some(true)
        );
        let paste = w.find_by_label(locale.text(text::FILE_PASTE)).bounds();
        w.click_at(
            "popup-menu",
            paste.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    let (request, reply) = app.transfers.try_recv().unwrap();
    assert_eq!(request, paste_request(&root, Some(1)));
    reply
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn volume_details_update_both_captions_but_only_the_tree_shows_usage(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\", r"D:\"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.locale = Locale::from_preference("ko");
            view.replace_drives(
                Drives {
                    visible: vec![r"C:\".into(), r"D:\".into()],
                    ..Default::default()
                },
                cx,
            );
        });
        w.render_frame(cx);
        let tabs = &app.view.read(cx).session.tabs;
        let (c, d) = (tabs[0].id, tabs[1].id);
        let row = w.find("place-2").bounds();
        let hint = w.within("place-2").find("place-parent").bounds();
        assert!(w.within("place-2").try_find("drive-space").is_none());
        assert_eq!(row.size.height, px(38.));
        let system = DriveInfo {
            label: None,
            kind: text::DRIVE_LOCAL,
            space: Some(DriveSpace {
                used: 286 << 30,
                total: 476 << 30,
            }),
        };
        let data = DriveInfo {
            label: Some("Data".into()),
            kind: text::DRIVE_LOCAL,
            space: Some(DriveSpace {
                used: 1229 << 30,
                total: 2 << 40,
            }),
        };
        app.view.update(cx, |view, cx| {
            view.host.places.update_volume(b'C', system, cx);
            view.host.places.update_volume(b'D', data.clone(), cx);
        });
        w.render_frame(cx);
        let used = crate::platform::region::number("1.2", false);
        let data_space = format!("{used} / 2 TB");
        let normal = gpui_kit::Hsla::from(rgb(0x0070cb)).opacity(0.65);
        let warning = gpui_kit::Hsla::from(rgb(0xff0000));
        for (id, tab, name, usage) in [
            ("place-2", c, "로컬 디스크", "286 / 476 GB"),
            ("place-3", d, "Data", data_space.as_str()),
        ] {
            let place = w.within(id);
            let title = place.find("place-title").bounds();
            let space = place.find("drive-space");
            assert_eq!(place.find("place-parent").label(), Some(name));
            assert_eq!(w.find(("tab-parent", tab)).label(), Some(name));
            assert!(w.within(("tab", tab)).try_find("drive-space").is_none());
            // Fluent isolates interpolated values for bidirectional text.
            assert_eq!(
                space.label().unwrap().replace(['\u{2068}', '\u{2069}'], ""),
                usage
            );
            assert!(title.right() < space.bounds().left());
            assert_eq!(space.bounds().center().y, title.center().y);
            assert!(space.bounds().right() <= w.find(id).bounds().right());
            let area = space.bounds().scale(w.scale_factor());
            let mut lines: Vec<_> = w
                .painted_scene()
                .paths
                .iter()
                .map(|path| path.painted_bounds())
                .filter(|b| area.contains(&b.center()))
                .collect();
            lines.sort_by_key(|b| b.size.height.0 as i32);
            assert_eq!(lines.len(), 2, "{lines:?}");
            let (fill, track) = (lines[0], lines[1]);
            assert!(fill.top() > track.top() && fill.right() < track.right());
            assert_eq!(space.bounds().size.height, px(18.));
            assert!((track.center().y.0 - area.center().y.0).abs() < 0.5);
            assert!((track.bottom().0 - fill.bottom().0 - w.scale_factor()).abs() < 0.5);
            assert_eq!(slash_colors(w, id), [rgb(0xb0b0b0).into(), normal]);
        }
        assert_eq!(w.find("place-2").bounds(), row);
        assert_eq!(w.within("place-2").find("place-parent").bounds(), hint);

        // The narrowest tree still leaves space for the drive letter.
        let start = w.find("tree-divider").bounds().center();
        let end = gpui_kit::point(start.x - px(100.), start.y);
        w.pointer_move(start, None, cx);
        w.pointer_down(start, MouseButton::Left, cx);
        w.pointer_move(end, Some(MouseButton::Left), cx);
        w.pointer_up(end, MouseButton::Left, cx);
        w.render_frame(cx);
        assert_eq!(w.find("places").bounds().size.width, px(144.));
        let narrow = w.find("place-2").bounds();
        let letter = w.within("place-2").find("place-title").bounds();
        let size = w.within("place-2").find("drive-space").bounds();
        assert!(
            letter.size.width >= px(18.) && size.right() <= narrow.right(),
            "{letter:?} {size:?} in {narrow:?}"
        );

        // An empty disk has only an outline. Exactly 10% free is the warning boundary.
        for (used, fill) in [(0, None), (89, Some(normal)), (90, Some(warning))] {
            app.view.update(cx, |view, cx| {
                view.host.places.update_volume(
                    b'D',
                    DriveInfo {
                        space: Some(DriveSpace { used, total: 100 }),
                        ..data.clone()
                    },
                    cx,
                );
            });
            w.render_frame(cx);
            let mut colors = vec![gpui_kit::Hsla::from(rgb(0xb0b0b0))];
            if let Some(color) = fill {
                colors.push(color);
            }
            assert_eq!(slash_colors(w, "place-3"), colors);
        }

        crate::theme::apply(WindowAppearance::Dark, Some(rgb(0x00ff00).into()), cx);
        w.refresh();
        w.render_frame(cx);
        assert_eq!(slash_colors(w, "place-2"), [rgb(0x858585).into(), normal]);
        assert_eq!(slash_colors(w, "place-3"), [rgb(0x858585).into(), warning]);

        // Even the largest gauge must leave the drive letter readable at minimum width.
        use crate::settings::design::*;
        app.view.update(cx, |view, cx| {
            for option in [GAUGE_HEIGHT, GAUGE_WIDTH, GAUGE_ANGLE] {
                view.set_design(option, option.max, cx);
            }
            view.set_design(LOW_SPACE, 5, cx);
            view.set_design(GAUGE_OPACITY, 35, cx);
        });
        w.render_frame(cx);
        let drive = w.within("place-2");
        let title = drive.find("place-title").bounds();
        let gauge = drive.find("drive-space").bounds();
        assert_eq!(gauge.size.height, px(22.));
        assert!(
            title.size.width >= px(18.) && gauge.right() <= narrow.right(),
            "{title:?} {gauge:?}"
        );
        assert_eq!(
            slash_colors(w, "place-3")[1],
            gpui_kit::Hsla::from(rgb(0x0070cb)).opacity(0.35)
        );
        app.view.update(cx, |view, cx| {
            view.set_design(VOLUME_LABEL, 0, cx);
            view.set_design(DRIVE_SPACE, 0, cx);
        });
        w.render_frame(cx);
        assert!(w.try_find(("tab-parent", c)).is_none());
        assert!(w.within("place-2").try_find("place-parent").is_none());
        assert!(w.within("place-2").try_find("drive-space").is_none());
        assert_eq!(w.find("place-2").bounds(), narrow);

        app.view.update(cx, |view, cx| {
            view.change_settings(|pref| pref.design = None, cx);
            view.locale = Locale::english();
            view.host.places.update_volume(
                b'D',
                DriveInfo {
                    space: None,
                    ..data
                },
                cx,
            );
        });
        w.render_frame(cx);
        assert_eq!(w.find(("tab-parent", c)).label(), Some("Local Disk"));
        assert_eq!(
            w.within("place-2").find("place-parent").label(),
            Some("Local Disk")
        );
        assert_eq!(
            w.within("place-3").find("place-parent").label(),
            Some("Data")
        );
        assert!(w.within("place-3").try_find("drive-space").is_none());
        assert_eq!(w.find("place-2").bounds(), narrow);
    })
    .unwrap();
}
