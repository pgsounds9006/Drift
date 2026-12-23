use super::*;

#[gpui_kit::test]
fn keyboard_and_context_menu_share_the_selection_in_display_order(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            complete: true,
            entries: vec![
                entry(1, "A.txt"),
                entry(2, "B.txt"),
                DirectoryEntry {
                    directory: true,
                    ..entry(0, "Z")
                },
            ],
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 0_u64), cx);
        w.click_with_options(
            ("entry-name", 1_u64),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.press("ctrl-x", cx);
        let cut = app.commands.try_recv().unwrap();
        assert_eq!(cut.operation(), Operation::Cut);
        w.press("ctrl-c", cx);
        let copy = app.commands.try_recv().unwrap();
        assert_eq!(copy.operation(), Operation::Copy);
        assert_eq!(copy.items, cut.items);
        assert!(app.copied.borrow().is_empty() && app.menus.is_empty());
        w.right_click(("entry-name", 1_u64), cx);
        w.render_frame(cx);
        let (query, _reply) = app.menus.try_recv().unwrap();
        assert_eq!(query.kind(), MenuKind::Selection);
        assert_eq!(query.items, cut.items);
        assert!(query.path.is_none());
        assert_eq!(
            query
                .items
                .iter()
                .map(|item| item.kind())
                .collect::<Vec<_>>(),
            [ItemKind::File, ItemKind::Folder]
        );
        assert_eq!(app.view.read(cx).active().selection.ordinals, [0, 1]);
        let popup = w.find("popup-menu").bounds();
        let rename_button = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_RENAME))
            .bounds();
        w.click_at("popup-menu", rename_button.center() - popup.origin, cx);
        assert!(app.view.read(cx).menu_session.is_some());
        assert!(app.view.read(cx).rename.edit().is_none());
        let cut_row = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_CUT))
            .bounds();
        w.click_at("popup-menu", cut_row.center() - popup.origin, cx);
        assert_eq!(app.commands.try_recv().unwrap(), cut);
        w.render_frame(cx);
        w.press("ctrl-insert", cx);
        assert_eq!(app.commands.try_recv().unwrap(), copy);
        w.press("ctrl-shift-c", cx);
        let keyboard = app.copied.take();
        w.right_click(("entry-name", 1_u64), cx);
        w.render_frame(cx);
        let _ = app.menus.try_recv().unwrap();
        let popup = w.find("popup-menu").bounds();
        let copy = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_COPY_PATH))
            .bounds();
        w.click_at("popup-menu", copy.center() - popup.origin, cx);
        w.render_frame(cx);
        assert_eq!(*app.copied.borrow(), keyboard);
        assert_eq!(
            *app.copied.borrow(),
            [
                PathBuf::from(LOCAL).join("A.txt"),
                PathBuf::from(LOCAL).join("Z")
            ]
        );
        w.right_click(("entry-name", 2_u64), cx);
        assert_eq!(app.view.read(cx).active().selection.ordinals, [2]);
        let (single, _) = app.menus.try_recv().unwrap();
        assert_eq!(single.kind(), MenuKind::File);
        assert!(single.items.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn context_menu_targets_the_clicked_item_and_distinguishes_background(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![
                entry(1, "검토 & 승인.txt"),
                DirectoryEntry {
                    directory: true,
                    ..entry(2, "자료")
                },
            ],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let right_click = |cx: &mut TestAppContext, target: gpui_kit::ElementId| {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click(target, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let call = app.menus.try_recv().unwrap();
        assert!(app.menus.is_empty(), "one popup per click");
        assert!(app.opened.is_empty());
        call
    };
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("entry-name", 2_u64), cx);
    })
    .unwrap();
    let (file, obsolete) = right_click(cx, ("entry-name", 1_u64).into());
    assert_eq!(file.kind(), MenuKind::File);
    assert_eq!(
        menu_path(&file),
        PathBuf::from(LOCAL).join("검토 & 승인.txt")
    );
    cx.update(|cx| assert_eq!(app.view.read(cx).active().selection.single(), Some(1)));
    let locale = cx.update(|cx| app.view.read(cx).locale);
    let copy_label = locale.text(text::FILE_COPY_PATH);
    let open_tab_label = locale.text(text::MENU_OPEN_TAB);
    let choose = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            let menu = window.find("popup-menu").bounds();
            let command = window.find_by_label(label).bounds();
            window.click_at("popup-menu", command.center() - menu.origin, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let open = window.find_by_label(locale.text(text::MENU_OPEN)).bounds();
        let actions = [
            text::FILE_CUT,
            text::FILE_COPY,
            text::FILE_COPY_PATH,
            text::FILE_RENAME,
            text::FILE_DELETE,
        ]
        .map(|action| window.find_by_label(locale.text(action)).bounds());
        assert!(
            actions
                .iter()
                .all(|button| button.bottom() <= open.origin.y)
        );
        assert!(
            actions
                .windows(2)
                .all(|pair| pair[0].right() <= pair[1].origin.x)
        );
    })
    .unwrap();
    let (background, copy) = right_click(cx, ("contents", request.request_id).into());
    assert!(obsolete.is_closed());
    assert!(
        obsolete
            .try_send(page(file.request_id, "오래된 명령", true))
            .is_err()
    );
    assert_eq!(background.kind(), MenuKind::Background);
    assert_eq!(menu_path(&background), PathBuf::from(LOCAL));
    cx.update(|cx| assert!(app.view.read(cx).active().selection.ordinals.is_empty()));
    let mut extension = page(background.request_id, "설치된 확장", true);
    extension.items[0].icon = Some(drift_core::v1::menu_item::Icon::Deferred(Default::default()));
    extension.items[0].checked = true;
    copy.try_send(extension).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let command = window.find_by_label("설치된 확장");
        let bitmap = window.find("menu-bitmap").bounds();
        assert_eq!(bitmap.size, size(px(16.), px(16.)));
        assert!(command.bounds().contains(&bitmap.center()));
        assert_eq!(command.checked(), Some(true));
        let menu = window.find("popup-menu").bounds();
        window.click_at("popup-menu", bitmap.center() - menu.origin, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(app.invoked.len(), 1);
    cx.update(|cx| assert!(app.view.read(cx).feedback.busy()));
    assert_eq!(
        app.invoked.try_recv().unwrap(),
        MenuChoice {
            request_id: background.request_id,
            token: 1
        }
    );
    let (_, delayed) = right_click(cx, ("contents", request.request_id).into());
    choose(cx, copy_label);
    assert!(delayed.is_closed());
    assert_eq!(*app.copied.borrow(), [menu_path(&background)]);

    let (_, loading) = right_click(cx, ("contents", request.request_id).into());
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("tab", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(loading.is_closed());
    let (Transfer::CreateFolder(create), finish) = app.transfers.try_recv().unwrap() else {
        panic!("expected a folder creation request");
    };
    assert_eq!(create.destination, background.path);
    assert_eq!(create.name, locale.text(text::MENU_NEW_FOLDER));
    let created = PathBuf::from(LOCAL).join(&create.name);
    finish
        .try_send(drift_core::v1::TransferResult::created(
            filesystem::item_target(&created, true),
            None,
        ))
        .unwrap();
    cx.run_until_parked();
    let (refresh, batch) = app.requests.try_recv().unwrap();
    assert_eq!(refresh.location, request.location);
    batch
        .try_send(Ok(DirectoryBatch {
            request_id: refresh.request_id,
            entries: vec![
                DirectoryEntry {
                    directory: true,
                    ..entry(2, "자료")
                },
                DirectoryEntry {
                    directory: true,
                    ..entry(3, &create.name)
                },
            ],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).rename.edit().unwrap().path, created);
        w.press("escape", cx);
    })
    .unwrap();
    let (folder, new_tab) = right_click(cx, ("entry-name", 2_u64).into());
    assert_eq!(folder.kind(), MenuKind::Folder);
    assert_eq!(menu_path(&folder), PathBuf::from(LOCAL).join("자료"));
    choose(cx, open_tab_label);
    assert!(new_tab.is_closed());
    cx.update(|cx| {
        assert_eq!(app.view.read(cx).path(), menu_path(&folder));
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 2);
    });
    let (place, delayed) = right_click(cx, "place-1".into());
    assert_eq!(place.kind(), MenuKind::Folder);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("escape", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(delayed.is_closed());
    assert!(app.opened.is_empty());
}

#[gpui_kit::test]
fn menu_commands_and_submenus_share_metrics(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "example.txt")]);
    cx.run_until_parked();
    for scale in crate::settings::SCALES {
        let before = cx
            .update_window(app.window.into(), |_, w, cx| {
                app.view.update(cx, |view, cx| {
                    view.settings.values.ui_scale = Some(scale);
                    cx.notify();
                });
                w.render_frame(cx);
                w.right_click(("entry-name", 1_u64), cx);
                w.render_frame(cx);
                w.find("menu-toolbar").bounds().size
            })
            .unwrap();
        let (query, send) = app.menus.try_recv().unwrap();
        let mut page = page(query.request_id, "Open in editor", true);
        page.items[0].icon = Some(drift_core::v1::menu_item::Icon::Deferred(Default::default()));
        page.items.push(MenuItem {
            label: "More actions".into(),
            submenu: true,
            enabled: true,
            choice: Some(MenuChoice {
                request_id: query.request_id,
                token: 2,
            }),
            ..Default::default()
        });
        send.try_send(page).unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let locale = app.view.read(cx).locale;
            let open = w.find_by_label(locale.text(text::MENU_OPEN)).bounds();
            let leaf = w.find_by_label("Open in editor").bounds();
            let branch = w.find_by_label("More actions").bounds();
            let slot = w.find("menu-bitmap").bounds();
            let rem = w.rem_size();
            let pixel = px(1.) / w.scale_factor();
            assert_eq!(w.find("menu-toolbar").bounds().size, before, "{scale}%");
            for height in [open.size.height, branch.size.height] {
                assert!((height - leaf.size.height).abs() <= pixel, "{scale}%");
            }
            // The row padding is half a rem. A late bitmap must not reserve
            // an extra leading column or shrink relative to the menu font.
            assert!((slot.left() - leaf.left() - rem * 0.5).abs() <= pixel);
            assert!((slot.center().y - leaf.center().y).abs() <= pixel);
            assert!((slot.size.width - rem).abs() <= pixel, "{scale}%: {slot:?}");
            assert!((slot.size.height - rem).abs() <= pixel);
            w.press("escape", cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn popup_keeps_partial_results_and_wraps_text_beyond_the_display(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, scan) = app.requests.try_recv().unwrap();
    scan.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(("contents", request.request_id), cx);
    })
    .unwrap();
    let (query, send) = app.menus.try_recv().unwrap();
    let first = MenuPage::progress(
        query.request_id,
        page(query.request_id, "먼저 준비된 명령", true).items,
    );
    send.try_send(first.clone()).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find_by_label("먼저 준비된 명령");
        assert!(
            app.view
                .read(cx)
                .menu_session
                .as_ref()
                .unwrap()
                .is_loading()
        );
    })
    .unwrap();
    let title = "이름이 아주 긴 선택 항목의 경로를 포함한 확장 명령 ".repeat(20);
    let mut updated = first;
    let mut long = page(query.request_id, &title, true).items.remove(0);
    long.checked = true;
    long.choice.as_mut().unwrap().token = 2;
    updated.items.push(long);
    send.try_send(updated).unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !app.view
                .read(cx)
                .menu_session
                .as_ref()
                .unwrap()
                .is_loading()
        );
        assert!(send.is_closed());
        let short = window.find_by_label("먼저 준비된 명령").bounds();
        let long = window.find_by_label(&title).bounds();
        assert!(
            long.size.height > short.size.height,
            "{long:?} vs {short:?}"
        );
        assert!(long.size.width <= window.display(cx).unwrap().visible_bounds().size.width);
    })
    .unwrap();
}

#[gpui_kit::test]
fn status_stays_at_bottom_and_popup_uses_the_monitor(cx: &mut TestAppContext) {
    let monitor_width = px(1920.);
    let app = open(cx, &[LOCAL]);
    let (request, scan) = app.requests.try_recv().unwrap();
    for h in [355., 705., 387., 611., 320., 571., 415.] {
        cx.simulate_window_resize(app.window.into(), size(px(640.), px(h)));
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            let status = window.find("status-bar").bounds();
            assert_eq!(status.bottom(), window.viewport_size().height);
            assert_eq!(status.size.height, px(31.));
            assert!(
                window
                    .find(("contents", request.request_id))
                    .bounds()
                    .bottom()
                    <= status.top()
            );
        })
        .unwrap();
    }
    let (toolbar_width, toolbar_inset, menu_width) = cx
        .update_window(app.window.into(), |_, window, cx| {
            let work_height = window.display(cx).unwrap().visible_bounds().size.height;
            window.simulate_popup_room(Some(gpui_kit::Bounds::new(
                Default::default(),
                size(monitor_width, work_height),
            )));
            window.render_frame(cx);
            window.right_click(("contents", request.request_id), cx);
            window.render_frame(cx);
            let menu = window.find("popup-menu").bounds();
            assert!(menu.right() > window.viewport_size().width, "{menu:?}");
            assert!(menu.right() <= monitor_width);
            let toolbar = window.find("menu-toolbar").bounds();
            let inset = toolbar.left() - menu.left();
            assert!(
                inset < window.rem_size(),
                "unexpected icon gutter: {inset:?}"
            );
            (toolbar.size.width, inset, menu.size.width)
        })
        .unwrap();
    // A scan completing under the pointer must not dismiss a background menu.
    let (menu, reply) = app.menus.try_recv().unwrap();
    let expandable = "Compress selected files and open the destination folder";
    let mut extra = page(menu.request_id, expandable, true);
    extra.items[0].submenu = true;
    extra.items.extend((2..=45).map(|token| MenuItem {
        label: format!("명령 {token}"),
        choice: Some(MenuChoice {
            request_id: menu.request_id,
            token,
        }),
        enabled: true,
        ..Default::default()
    }));
    reply.try_send(extra).unwrap();
    scan.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![entry(7, "새 항목")],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let popup = window.find("popup-menu").bounds();
        let toolbar = window.find("menu-toolbar").bounds();
        assert!(popup.size.width > menu_width);
        assert_eq!(toolbar.size.width, toolbar_width);
        assert_eq!(toolbar.left() - popup.left(), toolbar_inset);
        assert!(popup.size.height > px(580.));
        let work_height = window.display(cx).unwrap().visible_bounds().size.height;
        assert!(
            popup.bottom() <= work_height,
            "{popup:?} exceeded {work_height:?}"
        );
        let row = window.find_by_label(expandable).bounds();
        assert!(
            row.size.width > px(264.),
            "parent must grow for a late label: {row:?}"
        );
        let beyond = gpui_kit::point(row.right() - px(8.), row.center().y);
        assert!(beyond.x > window.viewport_size().width);
        window.simulate_mouse_move(beyond, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let child = window.find_by_label(CHILD_LABEL).bounds();
        assert!(
            child.size.width > px(240.),
            "submenu must fit its own label: {child:?}"
        );
        assert!(child.contains(&window.find("menu-bitmap").bounds().center()));
        assert!(
            child.left() > window.viewport_size().width && child.right() <= monitor_width,
            "{child:?}"
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
}
