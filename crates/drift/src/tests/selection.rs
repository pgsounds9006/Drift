use super::*;

#[gpui_kit::test]
fn full_list_whitespace_and_status_space_target_the_current_folder(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        (0..100)
            .map(|id| entry(id, &format!("file{id}.txt")))
            .collect(),
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let row = w.find(("entry", 1_u64)).bounds();
        let end = w.find("sort-size").bounds().right();
        let right = w.find("entry-area").bounds().right() - gpui_kit::base::Scrollbar::width();
        assert_eq!(row.right(), end);
        assert!(right > end);
        let gap = gpui_kit::point((end + right) / 2., row.center().y);
        let selected = |cx: &gpui_kit::App| app.view.read(cx).active().selection.ordinals.clone();
        // Double-clicking after the last column must not open the row.
        w.pointer_move(gap, None, cx);
        for click_count in 1..=2 {
            w.dispatch_event(
                MouseDownEvent {
                    position: gap,
                    button: MouseButton::Left,
                    click_count,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.dispatch_event(
                MouseUpEvent {
                    position: gap,
                    button: MouseButton::Left,
                    click_count,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        }
        assert!(app.opened.is_empty());
        w.render_frame(cx);
        let spaces = [gap, w.find("status-blank").bounds().center()];
        for (id, at) in ["entry-date", "entry-size"].into_iter().zip(spaces) {
            w.click((id, 1_u64), cx);
            assert_eq!(selected(cx), [1], "{id}");
            w.pointer_move(at, None, cx);
            w.pointer_down(at, MouseButton::Left, cx);
            w.pointer_up(at, MouseButton::Left, cx);
            assert!(selected(cx).is_empty(), "{id}");
            w.render_frame(cx);
        }
        w.click(("entry-name", 1_u64), cx);
        assert_eq!(selected(cx), [1]);
        for at in spaces {
            w.pointer_move(at, None, cx);
            w.pointer_down(at, MouseButton::Right, cx);
            w.pointer_up(at, MouseButton::Right, cx);
            let (menu, _reply) = app.menus.try_recv().unwrap();
            assert_eq!(menu.kind(), MenuKind::Background);
            assert_eq!(menu_path(&menu), PathBuf::from(LOCAL));
            assert!(selected(cx).is_empty());
            assert!(app.menus.is_empty());
            w.render_frame(cx);
        }
        w.right_click(("entry-date", 1_u64), cx);
        assert_eq!(app.menus.try_recv().unwrap().0.kind(), MenuKind::File);
        assert_eq!(selected(cx), [1]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn last_visible_column_separates_an_empty_cell_from_the_background(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            size_bytes: None,
            modified_unix_ms: None,
            ..entry(0, "A")
        }],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        for (hide_size, hide_modified, last) in [
            (false, false, "sort-size"),
            (true, false, "sort-modified"),
            (true, true, "sort-name"),
        ] {
            app.view.update(cx, |view, cx| {
                view.change_settings(
                    |prefs| {
                        let columns = prefs.file_columns.get_or_insert_default();
                        columns.hide_size = hide_size;
                        columns.hide_modified = hide_modified;
                    },
                    cx,
                );
            });
            w.render_frame(cx);
            let end = w.find(last).bounds().right();
            let row = w.find(("entry", 0_u64)).bounds();
            let track = w.find("entry-area").bounds().right() - gpui_kit::base::Scrollbar::width();
            assert_eq!(row.right(), end);
            assert!(track - end >= row.size.height);
            for (x, expected) in [(end - px(4.), Some(0)), (end + px(4.), None)] {
                let at = gpui_kit::point(x, row.center().y);
                w.pointer_move(at, None, cx);
                w.pointer_down(at, MouseButton::Left, cx);
                w.pointer_up(at, MouseButton::Left, cx);
                w.render_frame(cx);
                assert_eq!(
                    app.view.read(cx).active().selection.single(),
                    expected,
                    "{last}"
                );
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn page_and_range_keys_use_visible_order_and_stay_out_of_the_address(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        (0..90)
            .map(|i| entry(89 - i, &format!("file{i:02}")))
            .collect(),
    );
    cx.run_until_parked();
    keys(&app, cx, &["home", "shift-pagedown"]);
    let range = selected(&app, cx);
    assert!(range.len() > 2 && range.len() < 50 && range.last() == Some(&89));
    keys(&app, cx, &["shift-pageup"]);
    assert_eq!(selected(&app, cx), [89]);
    keys(&app, cx, &["end", "ctrl-l", "home", "shift-down"]);
    assert_eq!(selected(&app, cx), [0]);
}

#[gpui_kit::test]
fn dragging_whitespace_in_a_full_list_selects_rows_instead_of_carrying_files(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    tx.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        complete: true,
        entries: (0..100)
            .map(|id| entry(id, &format!("file{id}.txt")))
            .collect(),
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let row = w.find(("entry", 1_u64)).bounds();
        let from = gpui_kit::point(
            w.find("sort-size").bounds().right() + px(8.),
            row.center().y,
        );
        let to = w.find(("entry", 5_u64)).bounds().center();
        assert!(w.find("entry-area").bounds().contains(&from) && !row.contains(&from));
        let wheel = |position, rows: f32| {
            gpui_kit::ScrollEvent {
                position,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                    px(0.),
                    row.size.height * rows,
                )),
                ..Default::default()
            }
            .to_platform_input()
        };
        w.pointer_move(from, None, cx);
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(to, Some(MouseButton::Left), cx);
        assert!(!cx.has_active_drag());
        assert_eq!(w.find("selection-area").bounds().top(), from.y);
        // No pointer motion between wheel events. The anchor leaves the
        // viewport, then the range shrinks when the wheel reverses.
        for (rows, top) in [(-32., 32_u64), (12., 20_u64)] {
            w.dispatch_event(wheel(to, rows), cx);
            w.render_frame(cx);
            assert_eq!(w.find(("entry", top)).selected(), Some(true));
            assert_eq!(w.find(("entry", top + 5)).selected(), Some(true));
            assert_eq!(w.find(("entry", top + 6)).selected(), Some(false));
            let rect = w.find("selection-area").bounds();
            assert_eq!(rect.top(), w.find("entry-area").bounds().top());
            assert_eq!(rect.bottom(), to.y);
        }
        w.pointer_up(to, MouseButton::Left, cx);
        let selected = &app.view.read(cx).active().selection;
        assert_eq!(selected.ordinals, (1..=25).collect::<Vec<_>>());
        assert_eq!((selected.anchor, selected.cursor), (Some(1), Some(25)));

        // Begin in a scrolled list and use only the wheel before releasing.
        let at = gpui_kit::point(from.x, to.y);
        w.pointer_move(at, None, cx);
        w.pointer_down(at, MouseButton::Left, cx);
        w.dispatch_event(wheel(at, 20.), cx);
        w.pointer_up(at, MouseButton::Left, cx);
        let selected = &app.view.read(cx).active().selection;
        assert_eq!(selected.ordinals, (5..=25).collect::<Vec<_>>());
        assert_eq!((selected.anchor, selected.cursor), (Some(25), Some(5)));
        assert!(app.opened.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn area_selection_and_carrying_a_group_keep_distinct_targets(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    tx.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![
            DirectoryEntry {
                directory: true,
                ..entry(7, "A")
            },
            entry(0, "B.txt"),
            entry(3, "C.txt"),
        ],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let select = |control, shift| {
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control,
                shift,
                ..Default::default()
            })
        };
        let selected = |cx: &gpui_kit::App| app.view.read(cx).active().selection.ordinals.clone();
        w.click(("entry-name", 7_u64), cx);
        w.click_with_options(("entry-name", 0_u64), select(false, true), cx);
        assert_eq!(selected(cx), [0, 3, 7]);
        let range = &app.view.read(cx).active().selection;
        assert_eq!((range.anchor, range.cursor), (Some(7), Some(0)));
        w.click_with_options(("entry-name", 3_u64), select(true, false), cx);
        assert_eq!(selected(cx), [0, 7]);

        let down = |position| {
            MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input()
        };
        let motion = |position| {
            gpui_kit::MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }
            .to_platform_input()
        };
        let up = |position| {
            MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input()
        };
        // A single-letter name still has room to grab beyond its last glyph.
        let row = w.find(("entry", 7_u64)).bounds();
        let from = gpui_kit::point(row.left() + px(76.), row.center().y);
        let sidebar = w.find("places").bounds().center();
        w.simulate_mouse_move(from, cx);
        w.dispatch_event(down(from), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(from + gpui_kit::point(px(0.), px(12.))), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(sidebar), cx);
        w.render_frame(cx);
        assert!(cx.has_active_drag() && w.try_find("shortcut-gap").is_none());
        w.find("carried-entries");
        assert!(cx.try_global::<OfferedFiles>().is_none());
        w.dispatch_event(motion(gpui_kit::point(px(-4.), from.y)), cx);
        assert_eq!(
            cx.global::<OfferedFiles>().0.entries(),
            &[
                (PathBuf::from(r"C:\work\B.txt"), false),
                (PathBuf::from(r"C:\work\A"), true),
            ]
        );
        w.dispatch_event(up(sidebar), cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
        assert_eq!(selected(cx), [0, 7]);

        let blank = w.find("entry-area").bounds().center();
        let to = w.find(("entry", 3_u64)).bounds().center() - gpui_kit::point(px(70.), px(0.));
        for cancel in [true, false] {
            w.simulate_mouse_move(blank, cx);
            w.dispatch_event(down(blank), cx);
            w.render_frame(cx);
            w.dispatch_event(motion(to), cx);
            w.render_frame(cx);
            assert!(w.find("selection-area").bounds().size.height > px(20.));
            assert_eq!(selected(cx), [0, 7]);
            if cancel {
                w.press("escape", cx);
            }
            w.dispatch_event(up(to), cx);
            w.render_frame(cx);
            assert!(w.try_find("selection-area").is_none());
            assert_eq!(selected(cx), if cancel { [0, 7] } else { [3, 7] });
        }
        let upward = &app.view.read(cx).active().selection;
        assert_eq!((upward.anchor, upward.cursor), (Some(7), Some(3)));
        // Windows keeps sending captured moves beyond the client rectangle.
        // Releasing there (or losing the release) must commit the clamped end.
        let outside = gpui_kit::point(px(-40.), px(-50.));
        for lost_up in [false, true] {
            w.press("escape", cx);
            w.simulate_mouse_move(blank, cx);
            w.dispatch_event(down(blank), cx);
            w.render_frame(cx);
            w.dispatch_event(motion(outside), cx);
            w.render_frame(cx);
            let area = w.find("selection-area").bounds();
            assert_eq!(area.origin, w.find("entry-area").bounds().origin);
            if !lost_up {
                w.dispatch_event(up(outside), cx);
            }
            w.simulate_mouse_move(blank, cx);
            w.render_frame(cx);
            assert!(w.try_find("selection-area").is_none());
            assert_eq!(selected(cx), [0, 3, 7]);
        }
        w.press("escape", cx);
        w.press("ctrl-a", cx);
        assert_eq!(selected(cx), [0, 3, 7]);
        w.press("escape", cx);
        assert!(selected(cx).is_empty());
        assert!(app.opened.is_empty() && app.requests.is_empty());
        // The same directory on its own still takes the bookmark path.
        w.render_frame(cx);
        w.simulate_mouse_move(from, cx);
        w.dispatch_event(down(from), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(from + gpui_kit::point(px(0.), px(12.))), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(sidebar), cx);
        w.render_frame(cx);
        w.find("shortcut-slot");
        w.dispatch_event(up(sidebar), cx);
        w.render_frame(cx);
        assert!(
            app.view
                .read(cx)
                .tree
                .pinned(&PathBuf::from(LOCAL).join("A"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn resort_between_press_and_release_does_not_open_the_replacement_folder(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    let publish = |ordinal, name, complete| {
        let folder = DirectoryEntry {
            directory: true,
            size_bytes: None,
            ..entry(ordinal, name)
        };
        tx.try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![folder],
            complete,
        }))
        .unwrap();
    };
    publish(0, "10월", false);
    cx.run_until_parked();
    let position = cx
        .update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("entry-name", 0_u64), cx);
            assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
            let position = window.find(("entry-name", 0_u64)).bounds().center();
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 2,
                ..Default::default()
            };
            window.dispatch_event(down.to_platform_input(), cx);
            position
        })
        .unwrap();

    publish(1, "2월", true);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .find(("entry-name", 1_u64))
                .bounds()
                .contains(&position)
        );
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 2,
            ..Default::default()
        };
        window.dispatch_event(up.to_platform_input(), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
        window.double_click(("entry-name", 0_u64), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL).join("10월"));
    })
    .unwrap();
}
