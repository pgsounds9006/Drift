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
        let tabs = &app.view.read(cx).tabs.ordered();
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
                view.set_design(option, option.values().last().unwrap(), cx);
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

#[gpui_kit::test]
fn drive_policy_hides_duplicate_roots_but_preserves_shortcuts_and_direct_navigation(
    cx: &mut TestAppContext,
) {
    use crate::places::SyncRoot;
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let root = PathBuf::from(r"Q:\");
    let original = cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(&root, 0, cx);
            view.put_shortcut(r"C:\Notes".as_ref(), 1, cx);
            let saved = view.tree.snapshot();
            view.replace_drives(
                Drives {
                    visible: vec![LOCAL.into()],
                    reserved: vec![crate::platform::path_key(&root)],
                },
                cx,
            );
            // A delayed registration can return the same drive in another case.
            view.replace_sync_roots(
                vec![SyncRoot {
                    path: r"q:\".into(),
                    name: "Provider".into(),
                    icon: None,
                }],
                cx,
            );
            assert_eq!(view.host.places.iter().count(), 1);
            assert_eq!(view.tree.shortcut_count(), 1);
            assert!(!view.tree.can_pin(&root));
            assert!(!view.tree.paths.values().any(|path| path == &root));
            assert_eq!(view.tree.snapshot(), saved);
            saved
        })
    });
    // Use the fixture's request channel. No volume is opened by this test.
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-l", cx);
        w.input(r"Q:\", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let (request, _pending) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()),
        Some(root.clone())
    );
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.replace_drives(
                Drives {
                    visible: vec![LOCAL.into()],
                    reserved: vec![],
                },
                cx,
            );
            assert_eq!(view.tree.shortcut_count(), 2);
            assert!(view.tree.pinned(&root));
            assert_eq!(view.tree.snapshot(), original);
        })
    });
}

#[gpui_kit::test]
fn sync_root_round_trip_keeps_the_expanded_duplicate_with_its_group(cx: &mut TestAppContext) {
    use crate::places::SyncRoot;
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let path = PathBuf::from(r"D:\Team");
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(&path, 0, cx);
            view.put_shortcut(&path, 1, cx);
            view.create_group(0, false, vec![2], w, cx);
        });
        w.press("escape", cx);
        w.render_frame(cx);
        w.click("toggle-3", cx);
        let saved = app.view.read(cx).tree.snapshot();
        app.view.update(cx, |view, cx| {
            view.replace_sync_roots(
                vec![SyncRoot {
                    path: path.clone(),
                    name: "Team".into(),
                    icon: None,
                }],
                cx,
            );
        });
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 1);
        assert_eq!(app.view.read(cx).tree.snapshot(), saved);
        assert_eq!(w.find("toggle-3").expanded(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "Part")
        }],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.update_group(3, |g| g.name = "Shared".into(), cx);
            view.replace_sync_roots(vec![], cx);
        });
        w.render_frame(cx);
        let tree = &app.view.read(cx).tree;
        let branches = tree.saved_branches();
        assert_eq!(branches.len(), 1);
        assert_eq!(branches[0].shortcut_id, 2);
        assert_eq!(w.find("toggle-3").expanded(), Some(true));
        assert_eq!(w.find("toggle-2").expanded(), Some(false));
        assert!(tree.paths.values().any(|p| *p == path.join("Part")));
        assert_eq!(tree.state.read(cx).selected_index(), tree.shortcut_row(2));
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn both_open_copies_survive_a_sync_root_arriving_during_their_reads(cx: &mut TestAppContext) {
    use crate::{places::SyncRoot, shortcuts::Store};
    let dir = tempfile::tempdir().unwrap();
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    let app = open_with_store(cx, &[LOCAL], store());
    let _initial = app.requests.try_recv().unwrap();
    let team = r"D:\Team";
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(team.as_ref(), 0, cx);
            view.put_shortcut(team.as_ref(), 1, cx);
            drop(view.host.shortcuts.take());
        });
        w.render_frame(cx);
        w.click("toggle-2", cx);
        w.render_frame(cx);
        w.click("toggle-3", cx);
        app.view.update(cx, |view, cx| {
            view.replace_sync_roots(
                vec![SyncRoot {
                    path: r"d:\TEAM".into(),
                    name: "Provider".into(),
                    icon: None,
                }],
                cx,
            );
        });
        w.render_frame(cx);
        assert!(w.try_find("toggle-2").is_none());
        assert_eq!(w.find("toggle-3").expanded(), Some(true));
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(app.requests.len(), 2);
    for _ in 0..2 {
        scan(
            &app,
            vec![DirectoryEntry {
                directory: true,
                ..entry(0, "Section")
            }],
        );
    }
    cx.run_until_parked();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            let branches = view.tree.saved_branches();
            assert_eq!(branches.len(), 2);
            assert_eq!((branches[0].shortcut_id, branches[1].shortcut_id), (2, 1));
            assert_eq!(
                view.tree
                    .paths
                    .values()
                    .filter(|p| p.ends_with("Section"))
                    .count(),
                2
            );
            view.flush_tabs();
        });
    });

    // The next window restores its branches before sync providers respond.
    let restored = open_with_store(cx, &[] as &[&str], store());
    cx.run_until_parked();
    cx.update_window(restored.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("toggle-2").expanded(), Some(true));
        assert_eq!(w.find("toggle-3").expanded(), Some(true));
        let tree = &restored.view.read(cx).tree;
        assert_eq!(tree.saved_branches().len(), 2);
        assert_eq!(tree.shortcut_count(), 2);
    })
    .unwrap();
}

#[gpui_kit::test]
fn sync_roots_reuse_expanded_shortcuts_without_changing_the_saved_order(cx: &mut TestAppContext) {
    use crate::places::SyncRoot;
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let path = PathBuf::from(r"D:\Cloud");
    let saved = cx
        .update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |view, cx| {
                view.put_shortcut(r"C:\Notes".as_ref(), 0, cx);
                view.put_shortcut(&path, 1, cx);
            });
            w.render_frame(cx);
            w.click("toggle-3", cx);
            app.view.read(cx).tree.snapshot()
        })
        .unwrap();
    let (branch, reply) = app.requests.try_recv().unwrap();
    let root = SyncRoot {
        path: path.clone(),
        name: "Cloud - 개인".into(),
        icon: None,
    };
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.replace_sync_roots(
                vec![
                    root.clone(),
                    SyncRoot {
                        path: r"d:\cloud\".into(),
                        ..root.clone()
                    },
                    SyncRoot {
                        path: LOCAL.into(),
                        ..root.clone()
                    },
                    SyncRoot {
                        path: r"E:\Work".into(),
                        name: "Cloud - 회사".into(),
                        icon: None,
                    },
                ],
                cx,
            );
        });
        w.render_frame(cx);
        let tree = &app.view.read(cx).tree;
        assert_eq!(tree.shortcut_count(), 1);
        assert!(!tree.can_pin(&path));
        assert!(tree.can_pin(&path.join("하위")));
        assert_eq!(tree.snapshot(), saved);
        assert_eq!(tree.state.read(cx).selected_index(), Some(1));
        assert_eq!(
            w.within("place-3").find("place-title").label(),
            Some("Cloud - 개인")
        );
        assert_eq!(w.find("toggle-3").expanded(), Some(true));
        assert!(app.requests.is_empty());
    })
    .unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: branch.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(0, "하위")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view
            .update(cx, |view, cx| view.replace_sync_roots(vec![], cx));
        w.render_frame(cx);
        let tree = &app.view.read(cx).tree;
        assert_eq!(tree.snapshot(), saved);
        assert_eq!(tree.shortcut_count(), 2);
        assert_eq!(
            tree.state.read(cx).selected_index(),
            Some(tree.shortcut_roots.start + 1)
        );
        assert_eq!(
            w.within("place-3").find("place-title").label(),
            Some("Cloud")
        );
        assert!(tree.paths.values().any(|p| *p == path.join("하위")));
        w.click("place-3", cx);
        assert_eq!(app.view.read(cx).path(), path);
    })
    .unwrap();
}
