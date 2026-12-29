use super::*;

#[gpui_kit::test]
fn contents_sort_files_before_folders_in_both_directions(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    let send = |entries, complete| {
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries,
                complete,
            }))
            .unwrap()
    };
    send(
        vec![
            DirectoryEntry {
                size_bytes: Some(9),
                modified_unix_ms: Some(3),
                ..entry(2, "item2.txt")
            },
            DirectoryEntry {
                directory: true,
                size_bytes: None,
                modified_unix_ms: Some(2),
                ..entry(10, "item10")
            },
        ],
        false,
    );
    cx.run_until_parked();
    let order = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            app.view
                .read(cx)
                .active()
                .rows
                .iter()
                .map(|row| row.ordinal)
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(order(cx), [2, 10]);
    send(
        vec![
            DirectoryEntry {
                size_bytes: Some(3),
                modified_unix_ms: Some(1),
                ..entry(20, "item20.txt")
            },
            DirectoryEntry {
                directory: true,
                size_bytes: None,
                modified_unix_ms: Some(4),
                ..entry(1, "item1")
            },
        ],
        true,
    );
    cx.run_until_parked();
    assert_eq!(order(cx), [2, 20, 1, 10]);
    for (header, expected) in [
        ("sort-name", [20, 2, 10, 1]),
        ("sort-modified", [20, 2, 10, 1]),
        ("sort-modified", [2, 20, 1, 10]),
        ("sort-size", [20, 2, 1, 10]),
        ("sort-size", [2, 20, 10, 1]),
    ] {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(header, cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(order(cx), expected, "{header}");
    }
}

#[gpui_kit::test]
fn virtual_rows_align_with_headers_regardless_of_filename_length(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    let mut entries = vec![entry(0, "a"), entry(1, &"긴 이름".repeat(60))];
    entries.extend((2..1000).map(|i| entry(i, &format!("힣{i}"))));
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries,
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("file-columns").visible());
        assert!(window.try_find("sort-time").is_none());
        assert!(window.try_find("sort-location").is_none());
        for (header, field) in [("sort-modified", "modified"), ("sort-size", "size")] {
            let target = window.find(header).bounds();
            for id in [0_u64, 1] {
                let cell = window.find((field, id)).bounds();
                assert_eq!(cell.left(), target.left(), "{field} column of row {id}");
                assert_eq!(cell.right(), target.right(), "{field} column of row {id}");
            }
        }
        assert!(window.try_find(("entry", 999_u64)).is_none());
        let name = window.find("sort-name").bounds();
        let modified = window.find("sort-modified").bounds();
        let size = window.find("sort-size").bounds();
        assert_eq!(modified.left(), name.right());
        assert_eq!(size.left(), modified.right());

        let area = window.find("entry-area").bounds();
        let header = window.find("sort-size").bounds();
        let track_left = area.right() - gpui_kit::base::Scrollbar::width();
        assert!(
            header.right() <= track_left,
            "{header:?} overlaps track at {track_left:?}"
        );
        assert_eq!(area.right(), window.viewport_size().width);
        let value = window.find(("entry-size", 0_u64)).bounds();
        assert_eq!(value.right(), header.right());

        // The size is clickable. Dragging the thumb must not start a new selection.
        window.click(("entry-size", 0_u64), cx);
        window.scroll(
            "entry-area",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-180.))),
            cx,
        );
        window.render_frame(cx);
        let list = app.view.read(cx).active().scroll.clone();
        let scroll = list.0.borrow().base_handle.clone();
        let before = scroll.offset().y;
        assert!(before < px(0.));
        let thumb = gpui_kit::point((track_left + area.right()) * 0.5, area.top() + px(20.));
        let end = gpui_kit::point(thumb.x, area.center().y);
        window.pointer_move(thumb, None, cx);
        window.pointer_down(thumb, MouseButton::Left, cx);
        window.pointer_move(end, Some(MouseButton::Left), cx);
        window.pointer_up(end, MouseButton::Left, cx);
        window.render_frame(cx);
        assert!(scroll.offset().y < before);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
        assert_eq!(scroll.bounds().right(), track_left);
        assert!(header.right() < scroll.bounds().right());
        assert_eq!(window.find("sort-size").bounds(), header);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ellipsis_position_moves_without_resizing_the_name_cell(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store));
    let name = format!("{}.txt", "도면-report-".repeat(18));
    scan(&app, vec![entry(1, &name)]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let label = ("file-name-text", 1_u64);
        let marker = ("file-name-omission", 1_u64);
        let bounds = w.find(label).bounds();
        let middle = w.find(marker).bounds().center().x;
        for (mode, choice) in [
            ("mode-dark", "ellipsis-end"),
            ("mode-light", "ellipsis-middle"),
        ] {
            w.click("settings", cx);
            w.click("drift://settings/appearance", cx);
            w.render_frame(cx);
            w.click(mode, cx);
            w.render_frame(cx);
            w.click(choice, cx);
            app.view.update(cx, |view, cx| view.reload_config(w, cx));
            w.press("escape", cx);
            w.render_frame(cx);
            assert_eq!(w.find(label).bounds(), bounds);
            assert_eq!(w.find(label).label(), Some(name.as_str()));
            let dot = w.find(marker).bounds().center().x;
            if choice == "ellipsis-end" {
                assert!(dot > middle && dot > bounds.right() - px(32.));
            } else {
                assert_eq!(dot, middle);
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn file_columns_share_settings_and_long_names_expand_without_reflow(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme;

    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![
            entry(1, "a...b.txt"),
            entry(2, "b.txt"),
            entry(3, &format!("{}.txt", "long-name-".repeat(9))),
        ],
    );
    cx.run_until_parked();
    let (default_width, default_label_width) = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let date = w.find("sort-modified").bounds();
            let size = w.find("sort-size").bounds();
            assert!(w.try_find(("file-name-omission", 1_u64)).is_none());
            let marker = w.find(("file-name-omission", 3_u64));
            assert!(marker.visible());
            let marker = marker.bounds();
            let scale = w.scale_factor();
            let paper = cx.theme().background;
            let quads = w.painted_quads();
            for (edge_x, ramp_x) in [
                (marker.left() - px(0.5), marker.left() - px(12.5)),
                (marker.right() + px(0.5), marker.right() + px(12.5)),
            ] {
                let edge = gpui_kit::point(edge_x, marker.center().y).scale(scale);
                assert!(quads.iter().any(|quad| {
                    quad.bounds.size.width == px(1.).scale(scale)
                        && quad.bounds.contains(&edge)
                        && quad.background.as_solid() == Some(paper)
                }));
                let ramp = gpui_kit::point(ramp_x, marker.center().y).scale(scale);
                let ramp_quads = quads
                    .iter()
                    .filter(|quad| {
                        quad.bounds.contains(&ramp) && quad.background.as_solid().is_none()
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    ramp_quads.len(),
                    2,
                    "expected overlapping filename fade ramps at {ramp:?}: {ramp_quads:?}"
                );
                assert!(
                    ramp_quads
                        .iter()
                        .all(|quad| { quad.bounds.size.width <= px(23.).scale(scale) })
                );
            }
            assert!(w.try_find(("expanded-file-name", 3_u64)).is_none());
            w.hover(("file-name-text", 1_u64), cx);
            w.render_frame(cx);
            assert!(w.try_find(("expanded-file-name", 1_u64)).is_none());
            let cell = w.find(("file-name-cell", 3_u64)).bounds();
            let label = w.find(("file-name-text", 3_u64)).bounds();
            let icon = gpui_kit::point(cell.left() + px(14.), cell.center().y);
            let row_gutter = gpui_kit::point(label.center().x, cell.top() + px(1.));
            w.pointer_move(icon, None, cx);
            w.render_frame(cx);
            let expanded = w.find(("expanded-file-name", 3_u64)).bounds();
            assert!(expanded.right() > date.left());
            assert_eq!(expanded.top(), label.top());
            assert_eq!(w.find("sort-size").bounds(), size);
            w.pointer_move(row_gutter, None, cx);
            w.render_frame(cx);
            assert!(w.find(("expanded-file-name", 3_u64)).visible());
            w.pointer_move(gpui_kit::point(date.center().x, cell.center().y), None, cx);
            w.render_frame(cx);
            assert!(w.try_find(("expanded-file-name", 3_u64)).is_none());

            let width = w.find("sort-name").bounds().size.width;
            let label_width = w.find(("file-name-text", 3_u64)).bounds().size.width;
            w.right_click("sort-name", cx);
            (width, label_width)
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("down", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.try_find("sort-modified").is_none());
        assert_eq!(
            w.find("sort-size").bounds().left(),
            w.find("sort-name").bounds().right(),
        );
        assert!(
            app.view
                .read(cx)
                .settings
                .values
                .file_columns
                .unwrap()
                .hide_modified
        );
        assert!(app.menus.is_empty());

        w.click("settings", cx);
        w.render_frame(cx);
        w.click("drift://settings/files", cx);
        w.render_frame(cx);
        w.click("show-file-modified", cx);
        assert!(w.try_find(("file-name-extra-width", 0_u32)).is_none());
        w.click(("file-name-extra-width", 64_u32), cx);
        w.click("back-to-files", cx);
        w.render_frame(cx);
        let date = w.find("sort-modified").bounds();
        let name = w.find("sort-name").bounds();
        let size = w.find("sort-size").bounds();
        assert_eq!(name.size.width - default_width, px(56.));
        assert_eq!(
            w.find(("file-name-text", 3_u64)).bounds().size.width - default_label_width,
            px(56.),
        );
        assert_eq!(date.left(), name.right());
        assert_eq!(size.left(), date.right());
        assert_eq!(w.find(("modified", 1_u64)).bounds().left(), date.left());
        assert_eq!(w.find(("size", 1_u64)).bounds().left(), size.left());
        assert!(
            !app.view
                .read(cx)
                .settings
                .values
                .file_columns
                .unwrap()
                .hide_modified
        );
        assert!(w.try_find(("expanded-file-name", 3_u64)).is_none());

        let handle = w.find("resize-sort-name").bounds().center();
        w.drag(handle, handle + gpui_kit::point(px(40.), px(0.)), cx);
        w.render_frame(cx);
        assert!(w.find("sort-modified").bounds().left() > date.left());
        assert!(
            app.view
                .read(cx)
                .settings
                .columns_for(&app.view.read(cx).active().folder_key)
                .name_width
                .is_some()
        );
        w.double_click("resize-sort-name", cx);
        w.render_frame(cx);
        assert_eq!(w.find("sort-modified").bounds(), date);
    })
    .unwrap();

    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let name = w.find("sort-name").bounds();
        let size = w.find("sort-size").bounds();
        let date = w.find("sort-modified").bounds();
        let right = w.find("entry-area").bounds().right() - gpui_kit::base::Scrollbar::width();
        assert_eq!(name.size.width, default_width + px(56.));
        assert_eq!(date.left(), name.right());
        assert_eq!(size.left(), date.right());
        assert!(size.right() > right);
        w.click(("entry-name", 1_u64), cx);
        w.scroll(
            "entry-area",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(-2000.), px(0.))),
            cx,
        );
        w.render_frame(cx);
        let end = w.find("sort-size").bounds();
        let row = w.find(("entry", 3_u64)).bounds();
        assert_eq!(end.size.width, size.size.width);
        assert_eq!(w.find("sort-modified").bounds().size.width, date.size.width);
        assert_eq!(w.find(("size", 3_u64)).bounds().left(), end.left());
        assert!(end.right() <= right - row.size.height);
        assert_eq!(row.right(), end.right());
        assert_eq!(app.view.read(cx).active().selection.single(), Some(1));
        w.click(("size", 3_u64), cx);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(3));
        w.press("f2", cx);
        w.render_frame(cx);
        assert!(w.find("rename-input").visible());
        assert_eq!(
            w.find("sort-name").bounds().left(),
            w.find("entry-area").bounds().left()
        );
        w.press("escape", cx);
        w.render_frame(cx);
        let area = w.find("entry-area").bounds();
        let y = area.bottom() - gpui_kit::base::Scrollbar::width() * 0.5;
        w.drag(
            gpui_kit::point(area.left() + px(12.), y),
            gpui_kit::point(area.right() - px(2.), y),
            cx,
        );
        w.render_frame(cx);
        assert_eq!(w.find("sort-size").bounds(), end);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(3));
        assert_eq!(
            app.view
                .read(cx)
                .settings
                .values
                .file_columns
                .unwrap()
                .auto_name_extra_width,
            Some(64)
        );
    })
    .unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(1300.), px(640.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("sort-name").bounds().left(),
            w.find("entry-area").bounds().left()
        );
        assert_eq!(
            w.find(("size", 1_u64)).bounds().left(),
            w.find("sort-size").bounds().left()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn auto_fit_from_the_column_menu_only_clears_this_folders_widths(cx: &mut TestAppContext) {
    use drift_core::v1::preferences::FileColumns;
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "notes.txt")]);
    cx.run_until_parked();
    let here = crate::platform::path_key(LOCAL.as_ref());
    let other = crate::platform::path_key(r"C:\Other".as_ref());
    let manual = FileColumns {
        name_width: Some(300),
        modified_width: Some(160),
        size_width: Some(80),
        ..Default::default()
    };
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(800.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            for key in [&here, &other] {
                view.settings.folders.set_widths(key, manual);
            }
            cx.notify();
        });
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/files", cx);
        w.click("show-file-modified", cx);
        w.click("reset-files", cx);
        let settings = &app.view.read(cx).settings;
        assert_eq!(settings.columns_for(&here), manual);
        assert_eq!(settings.columns_for(&other), manual);
        w.press("escape", cx);
        w.render_frame(cx);
        w.right_click("sort-name", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("up", cx);
        w.press("enter", cx);
        let settings = &app.view.read(cx).settings;
        assert_eq!(settings.columns_for(&here), FileColumns::default());
        assert_eq!(settings.columns_for(&other), manual);
    })
    .unwrap();
}

#[gpui_kit::test]
fn cloud_badges_follow_the_scan_and_leave_opening_to_the_user(cx: &mut TestAppContext) {
    use crate::icons::{Availability, Probe, Scan, SystemIcons};
    let app = open(cx, &[LOCAL]);
    let path = PathBuf::from(LOCAL).join("보고서.xlsx");
    let publish = || {
        let (request, reply) = app.requests.try_recv().unwrap();
        let mut file = entry(0, "보고서.xlsx");
        file.may_be_placeholder = true;
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries: vec![file],
                complete: true,
            }))
            .unwrap();
        request.request_id
    };
    let first = publish();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| {
            view.host.icons = Some(Rc::new(SystemIcons::cached(
                path.clone(),
                w.scale_factor(),
                Probe::Placeholder(Scan::Directory(first)),
                Availability::Online,
            )));
        });
        w.render_frame(cx);
        assert_eq!(
            w.find("file-availability").label(),
            Some(app.view.read(cx).locale.text(text::CLOUD_ONLINE))
        );
        assert!(app.opened.is_empty());
        w.press("f5", cx);
    })
    .unwrap();
    let second = publish();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("file-availability").is_none());
        app.view.update(cx, |view, _| {
            view.host.icons = Some(Rc::new(SystemIcons::cached(
                path.clone(),
                w.scale_factor(),
                Probe::Placeholder(Scan::Directory(second)),
                Availability::Local,
            )));
        });
        w.render_frame(cx);
        assert_eq!(
            w.find("file-availability").label(),
            Some(app.view.read(cx).locale.text(text::CLOUD_LOCAL))
        );
        w.double_click(("entry-name", 0_u64), cx);
        assert_eq!(app.opened.try_recv().unwrap().0, path);
    })
    .unwrap();
}

#[gpui_kit::test]
fn watched_scan_delivers_each_child_once_across_batch_boundaries(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    use std::{collections::BTreeSet, fs};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
    let temp = tempfile::tempdir().unwrap();
    let mut expected = BTreeSet::new();
    for i in 0..70 {
        let name = format!("자료 {i}.txt");
        fs::write(temp.path().join(&name), b"abc").unwrap();
        expected.insert((name.into(), false, Some(3)));
    }
    fs::create_dir(temp.path().join("하위 폴더")).unwrap();
    expected.insert(("하위 폴더".into(), true, None));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .attributes(FILE_ATTRIBUTE_HIDDEN)
        .open(temp.path().join("숨김.txt"))
        .unwrap();
    expected.insert(("숨김.txt".into(), false, Some(0)));
    let app = open(cx, &[LOCAL]);
    let (called, seen) = async_channel::bounded(1);
    // Native watch threads must never wake GPUI's deterministic test scheduler.
    let (watches, _changes) = crate::changes::Watches::channel();
    let rx = app.view.update(cx, |view, _| {
        view.host.watches = Some(watches);
        view.host.scan = Rc::new(move |request, ready| {
            called.try_send(ready.is_some()).unwrap();
            filesystem::scan(request, ready)
        });
        view.host
            .list_items(ListDirectory {
                request_id: 17,
                location: Some(filesystem::location(temp.path())),
            })
            .unwrap()
    });
    assert_eq!(seen.try_recv(), Ok(true));
    let mut complete = false;
    let mut ids = BTreeSet::new();
    while let Ok(batch) = rx.recv_blocking() {
        let batch = batch.unwrap();
        assert!(!complete);
        assert_eq!(batch.request_id, 17);
        for item in batch.entries {
            assert!(ids.insert(item.ordinal));
            let name = crate::platform::decode(item.name.as_ref().unwrap()).unwrap();
            assert_eq!(item.hidden, name == "숨김.txt");
            assert!(expected.remove(&(name, item.directory, item.size_bytes)));
        }
        complete = batch.complete;
    }
    assert!(complete && expected.is_empty());
}

#[gpui_kit::test]
fn slow_folder_retries_replace_only_the_pending_read(cx: &mut TestAppContext) {
    use drift_core::v1::DirectoryError;
    let app = open(cx, &[r"\\server\folder"]);
    let (first, blocked) = app.requests.try_recv().unwrap();
    app.busy_after_ms(cx, 2900);
    cx.update_window(app.window.into(), |_, w, _| {
        assert!(w.try_find("retry").is_none())
    })
    .unwrap();
    app.busy_after_ms(cx, 200);
    for (message, error) in [
        (text::FOLDER_WAITING, Some(DirectoryError::TimedOut)),
        (text::FOLDER_TIMEOUT, Some(DirectoryError::Disconnected)),
        (text::FOLDER_NETWORK_UNAVAILABLE, None),
    ] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(
                w.find("folder-message").label(),
                Some(app.view.read(cx).locale.text(message))
            );
            w.click("retry", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(blocked.is_closed());
        let (request, reply) = app.requests.try_recv().unwrap();
        assert_eq!(request.location, first.location);
        assert_ne!(request.request_id, first.request_id);
        if let Some(error) = error {
            reply.try_send(Err(error)).unwrap();
        } else {
            reply
                .try_send(Ok(DirectoryBatch {
                    request_id: request.request_id,
                    entries: vec![entry(1, "OK")],
                    complete: true,
                }))
                .unwrap();
        }
        cx.run_until_parked();
    }
    app.busy_after_ms(cx, 3500);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(w.try_find("retry").is_none());
        assert!(!app.view.read(cx).active().waiting_for_folder);
        w.find(("entry", 1_u64));
    })
    .unwrap();
}
