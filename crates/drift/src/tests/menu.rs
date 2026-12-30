use super::*;

fn menu_bitmap() -> drift_core::v1::menu_item::Icon {
    drift_core::v1::menu_item::Icon::Bitmap(drift_core::v1::MenuBitmap {
        width: 1,
        height: 1,
        rgba: vec![7, 8, 9, 255],
    })
}

fn menu_click(app: &Fixture, cx: &mut TestAppContext, label: &str) {
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let origin = w.find("popup-menu").bounds().origin;
        let at = w.find_by_label(label).bounds().center();
        w.click_at("popup-menu", at - origin, cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn menu_header_uses_the_selected_shortcuts_own_image(cx: &mut TestAppContext) {
    use crate::icons::{Artwork, Probe, Scan, SystemIcons, render_rgba};
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "Editor.lnk"), entry(2, "Other.lnk")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| {
            let scan = Scan::Directory(view.active().displayed.sequence());
            view.host.icons = Some(Rc::new(SystemIcons::with_artwork(
                PathBuf::from(LOCAL).join("Editor.lnk"),
                w.scale_factor() * view.settings.scale(),
                Probe::File(scan),
                Artwork {
                    image: Some(render_rgba(image::RgbaImage::from_pixel(
                        16,
                        16,
                        image::Rgba([7, 90, 175, 255]),
                    ))),
                    ..Default::default()
                },
            )));
        });
        w.render_frame(cx);
        w.within(("entry-name", 1_u64)).find("shell-icon");
        for (ordinal, has_image) in [(1_u64, true), (2, false)] {
            w.right_click(("entry-name", ordinal), cx);
            w.render_frame(cx);
            let header = w.within("menu-target");
            assert_eq!(header.try_find("menu-target-image").is_some(), has_image);
            w.press("escape", cx);
            w.render_frame(cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn location_commands_paint_multiple_colors_in_each_icon(cx: &mut TestAppContext) {
    use gpui_kit::WindowAppearance;
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(r"C:\Plans".as_ref(), 0, cx)
        });
        let locale = app.view.read(cx).locale;
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            crate::theme::apply(appearance, None, cx);
            w.render_frame(cx);
            w.right_click("place-2", cx);
            w.render_frame(cx);
            let colors =
                crate::theme::tokens::menu_icon_colors(appearance == WindowAppearance::Dark);
            for (message, pair) in [
                (text::WRAP_SECTION, [colors.violet, colors.teal]),
                (text::WRAP_GROUP, [colors.blue, colors.amber]),
            ] {
                let bounds = w
                    .find_by_label(locale.text(message))
                    .bounds()
                    .scale(w.scale_factor());
                for tone in pair {
                    assert!(
                        w.painted_quads().iter().any(|q| {
                            bounds.contains(&q.bounds.center())
                                && q.background.as_solid() == Some(tone.into())
                        }),
                        "{}",
                        message.id()
                    );
                }
            }
            let chart = w
                .find_by_label(locale.text(text::MENU_ANALYZE))
                .bounds()
                .scale(w.scale_factor());
            let mut paints = Vec::new();
            for path in &w.painted_scene().paths {
                if chart.contains(&path.painted_bounds().center()) {
                    path.append_to(&mut paints, &mut Vec::new(), &mut Vec::new());
                }
            }
            for tone in [colors.blue, colors.teal, colors.amber] {
                assert!(
                    paints
                        .iter()
                        .any(|p| p.color.as_solid() == Some(tone.into()))
                );
            }
            w.press("escape", cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn hover_pin_moves_only_the_command_and_keeps_the_current_request(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = || crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store()));
    scan(
        &app,
        vec![
            entry(1, "secret.txt"),
            DirectoryEntry {
                directory: true,
                ..entry(2, "sub")
            },
        ],
    );
    cx.run_until_parked();
    let locale = cx.update(|cx| app.view.read(cx).locale);
    let show = |ordinal: u64, cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.right_click(("entry-name", ordinal), cx);
            w.render_frame(cx);
            w.find("menu-primary");
            assert!(w.try_find("menu-extensions").is_none());
        })
        .unwrap();
        let (request, tx) = app.menus.try_recv().unwrap();
        let id = request.request_id;
        let mut commands = page(id, "First", true);
        for (token, label) in [(2, "Editor"), (3, "Last")] {
            commands.items.push(MenuItem {
                choice: Some(MenuChoice {
                    request_id: id,
                    token,
                }),
                label: label.into(),
                enabled: true,
                ..Default::default()
            });
        }
        commands.items[1].icon = Some(menu_bitmap());
        commands.items[1].visibility_key = "classic:edit".into();
        commands.items[1].settings_label = "Editor".into();
        tx.try_send(commands).unwrap();
        cx.run_until_parked();
        id
    };
    let toggle = |pin: bool, cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let label = locale.text(if pin {
                text::MENU_PIN_COMMAND
            } else {
                text::MENU_UNPIN_COMMAND
            });
            w.hover("menu-target", cx);
            w.render_frame(cx);
            assert!(w.find("menu-bitmap").visible());
            assert!(w.try_find_by_label(label).is_none_or(|b| !b.visible()));
            let row = w.find_by_label("Editor").bounds();
            let icon = w.find("menu-bitmap").bounds();
            assert!(row.contains(&icon.center()));
            w.simulate_mouse_move(row.center(), cx);
            w.render_frame(cx);
            assert!(w.try_find("menu-bitmap").is_none_or(|b| !b.visible()));
            let button = w.find_by_label(label);
            assert!(button.visible());
            assert!(
                button.bounds().contains(&icon.center()),
                "{:?} {icon:?}",
                button.bounds()
            );
            assert_eq!(w.find_by_label("Editor").bounds(), row);
            let popup = w.find("popup-menu").bounds();
            w.click_at("popup-menu", icon.center() - popup.origin, cx);
            app.view.update(cx, |view, _| view.settings.flush_config());
            w.render_frame(cx);
            assert!(app.invoked.is_empty());
            let left = w.find("menu-primary").bounds();
            let right = w.find("menu-extensions").bounds();
            assert_eq!(left.right(), right.left());
            assert_eq!(left.top(), right.top());
            let moved = w.find_by_label("Editor").bounds();
            assert_eq!(left.contains(&moved.center()), pin);
            assert_eq!(right.contains(&moved.center()), !pin);
            assert_eq!(w.find_all("menu-bitmap").len(), 1);
            if pin {
                assert_eq!(
                    w.find("menu-bitmap").bounds().left(),
                    w.find("menu-target").bounds().left()
                );
            } else {
                assert!(w.find_by_label("First").bounds().bottom() <= moved.top());
                assert!(moved.bottom() <= w.find_by_label("Last").bounds().top());
            }
        })
        .unwrap();
        cx.run_until_parked();
    };
    show(1, cx);
    for theme in [
        gpui_kit::WindowAppearance::Light,
        gpui_kit::WindowAppearance::Dark,
    ] {
        cx.update(|cx| crate::theme::apply(theme, None, cx));
        toggle(true, cx);
        toggle(false, cx);
    }
    toggle(true, cx);
    keys(&app, cx, &["escape"]);
    let saved = crate::settings::Settings::load(Some(&store()));
    assert_eq!(
        saved.values.pinned_menu_commands,
        ["file:command:classic:edit"]
    );
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.set_menu_visible("classic:edit", false, cx);
            view.settings.flush_config();
        });
    });
    show(1, cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find_by_label("Editor").is_none());
        w.press("escape", cx);
        app.view.update(cx, |view, cx| {
            view.set_menu_visible("classic:edit", true, cx);
            view.settings.flush_config();
        });
    })
    .unwrap();
    show(2, cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("menu-extensions").find_by_label("Editor");
        w.press("escape", cx);
    })
    .unwrap();
    let id = show(1, cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("menu-primary").find_by_label("Editor");
    })
    .unwrap();
    menu_click(&app, cx, "Editor");
    assert_eq!(
        app.invoked.try_recv().unwrap(),
        MenuChoice {
            request_id: id,
            token: 2
        }
    );
    assert!(app.invoked.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/context-menu", cx);
        w.click("reset-context-menu", cx);
        app.view.update(cx, |view, _| view.settings.flush_config());
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        crate::settings::Settings::load(Some(&store()))
            .values
            .pinned_menu_commands
            .is_empty()
    );
}

#[gpui_kit::test]
fn pinned_branch_keeps_its_child_after_late_commands_and_keyboard_navigation(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(1, "sample")
        }],
    );
    let tools = "More tools for working with the selected folder and its contents";
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click(("entry-name", 1_u64), cx);
    })
    .unwrap();
    let (request, tx) = app.menus.try_recv().unwrap();
    let id = request.request_id;
    let mut menu = page(id, tools, true);
    menu.items[0].submenu = true;
    menu.items[0].visibility_key = "tools".into();
    menu.items[0].settings_label = tools.into();
    tx.try_send(MenuPage::progress(id, menu.items.clone()))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.simulate_mouse_move(w.find_by_label(tools).bounds().center(), cx);
        w.render_frame(cx);
        let label = app.view.read(cx).locale.text(text::MENU_PIN_COMMAND);
        let pin = w.find_by_label(label).bounds().center();
        w.click_at(
            "menu-extensions",
            pin - w.find("menu-extensions").bounds().origin,
            cx,
        );
        w.render_frame(cx);
        assert!(w.try_find("menu-extensions").is_none());
        let locale = app.view.read(cx).locale;
        let primary = w.within("menu-primary");
        let info = primary
            .find_by_label(locale.text(text::MENU_ANALYZE))
            .bounds();
        let pinned = primary.find_by_label(tools).bounds();
        let header = primary.find_by_label(locale.text(text::MENU_OPEN)).bounds();
        assert_eq!(info.left(), header.left());
        assert_eq!(info.right(), header.right());
        assert_eq!(pinned.left(), info.left());
        assert_eq!(pinned.right(), info.right());
        assert!(pinned.size.height > info.size.height);
        assert!(pinned.bottom() <= w.find("menu-primary").bounds().bottom());
        w.hover("menu-target", cx);
    })
    .unwrap();
    menu.items.push(MenuItem {
        label: "Late".into(),
        enabled: true,
        choice: Some(MenuChoice {
            request_id: id,
            token: 3,
        }),
        ..Default::default()
    });
    tx.try_send(menu).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.within("menu-primary").find_by_label(tools);
        w.within("menu-extensions").find_by_label("Late");
        w.simulate_mouse_move(gpui_kit::point(px(1.), px(1.)), cx);
    })
    .unwrap();
    keys(&app, cx, &["up", "up", "right"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.find_by_label(CHILD_LABEL);
    })
    .unwrap();
    keys(&app, cx, &["enter"]);
    assert_eq!(
        app.invoked.try_recv().unwrap(),
        MenuChoice {
            request_id: id,
            token: 2
        }
    );
    assert!(app.invoked.is_empty());
}

#[gpui_kit::test]
fn shorter_column_leaves_the_list_clickable_and_small_screens_stack_commands(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "one.txt"), entry(2, "two.txt")]);
    cx.run_until_parked();
    for width in [1200., 430.] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.simulate_popup_room(Some(gpui_kit::Bounds::new(
                Default::default(),
                size(px(width), px(600.)),
            )));
            w.render_frame(cx);
            w.right_click(("entry-name", 1_u64), cx);
        })
        .unwrap();
        let (request, tx) = app.menus.try_recv().unwrap();
        tx.try_send(page(request.request_id, "Tool", true)).unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let primary = w.find("menu-primary").bounds();
            let popup = w.find("popup-menu").bounds();
            let tool = w.find_by_label("Tool").bounds();
            assert!(popup.right() <= px(width), "{width}: {popup:?}");
            if width > 500. {
                let right = w.find("menu-extensions").bounds();
                assert!(right.bottom() < primary.bottom());
                let at = gpui_kit::point(tool.center().x, primary.bottom() - px(10.));
                w.click_at("popup-menu", at - popup.origin, cx);
            } else {
                assert!(w.try_find("menu-extensions").is_none());
                assert!(tool.top() >= w.find("menu-edit").bounds().bottom());
                w.click_at("popup-menu", tool.center() - popup.origin, cx);
                assert_eq!(
                    app.invoked.try_recv().unwrap().request_id,
                    request.request_id
                );
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("popup-menu").is_none(), "{width}");
            if width > 500. {
                assert!(app.view.read(cx).active().selection.ordinals.is_empty());
                assert!(app.invoked.is_empty());
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn settings_discover_hide_and_restore_commands_without_affecting_shortcuts(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = || crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store()));
    scan(&app, vec![entry(1, "example.txt")]);
    cx.run_until_parked();
    let locale = cx.update(|cx| app.view.read(cx).locale);
    let show = |cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.right_click(("entry-name", 1_u64), cx);
        })
        .unwrap();
        let (request, tx) = app.menus.try_recv().unwrap();
        let mut extra = page(request.request_id, "External editor", true);
        extra.items[0].visibility_key = "test:editor".into();
        extra.items[0].settings_label = "External editor".into();
        extra.items[0].icon = Some(drift_core::v1::menu_item::Icon::Deferred(Default::default()));
        tx.try_send(extra).unwrap();
        cx.run_until_parked();
    };
    let settings = |cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click("settings", cx);
            w.render_frame(cx);
            w.click("drift://settings/context-menu", cx);
            w.render_frame(cx);
            assert_eq!(
                w.find("drift://settings/context-menu").selected(),
                Some(true)
            );
        })
        .unwrap();
        cx.run_until_parked();
    };
    settings(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(app.menus.is_empty());
        assert_eq!(w.find("menu-tab-builtins").selected(), Some(true));
        assert_eq!(w.find("menu-tab-extensions").selected(), Some(false));
        assert!(w.try_find_by_label("External editor").is_none());
        assert_eq!(
            w.find_by_label(locale.text(text::MENU_OPEN_WITH)).checked(),
            Some(true)
        );
        w.press("escape", cx);
    })
    .unwrap();
    show(cx);
    keys(&app, cx, &["escape"]);
    settings(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.click("menu-command:file-copy", cx);
        w.render_frame(cx);
        w.click("menu-search", cx);
        w.input("EXTERNALx", cx);
        w.press("backspace", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).page,
            Some(drift_core::InternalPage::ContextMenu)
        );
        assert!(w.try_find("menu-command:file-copy").is_none());
        w.press("escape", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).page,
            Some(drift_core::InternalPage::ContextMenu)
        );
        w.click("menu-tab-extensions", cx);
        w.render_frame(cx);
        assert_eq!(w.find("menu-tab-builtins").selected(), Some(false));
        assert_eq!(w.find("menu-tab-extensions").selected(), Some(true));
        assert!(w.try_find("menu-command:file-copy").is_none());
        let editor = w.find("menu-command:test:editor");
        let bitmap = w.find("menu-bitmap");
        assert!(editor.bounds().contains(&bitmap.bounds().center()));
        w.click("menu-command:test:editor", cx);
        app.view.update(cx, |view, _| view.settings.flush_config());
    })
    .unwrap();
    cx.run_until_parked();
    for theme in [
        gpui_kit::WindowAppearance::Light,
        gpui_kit::WindowAppearance::Dark,
    ] {
        cx.update_window(app.window.into(), |_, w, cx| {
            crate::theme::apply(theme, None, cx);
            w.render_frame(cx);
            assert_eq!(w.find_by_label("External editor").checked(), Some(false));
            for _ in 0..40 {
                if w.find_by_label("External editor").focused() == Some(true) {
                    break;
                }
                w.press("tab", cx);
            }
            w.press("space", cx);
            assert_eq!(w.find_by_label("External editor").checked(), Some(true));
            w.press("space", cx);
            assert_eq!(w.find_by_label("External editor").checked(), Some(false));
            app.view.update(cx, |view, _| view.settings.flush_config());
        })
        .unwrap();
    }
    assert!(app.invoked.is_empty() && app.commands.is_empty());
    let saved = crate::settings::Settings::load(Some(&store()));
    assert_eq!(
        saved.values.hidden_menu_commands,
        ["file-copy", "test:editor"]
    );
    let saved_extensions = saved.context_menu.extensions(locale);
    assert_eq!(
        saved_extensions
            .iter()
            .map(|extension| (extension.key, extension.label.as_str()))
            .collect::<Vec<_>>(),
        [("test:editor", "External editor")]
    );
    assert!(
        saved
            .context_menu
            .extension_icon(&saved_extensions[0])
            .image()
            .is_some()
    );
    keys(&app, cx, &["escape", "ctrl-c"]);
    assert_eq!(
        app.commands.try_recv().unwrap().operation(),
        Operation::Copy
    );
    show(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find_by_label("External editor").is_none());
        assert!(w.try_find_by_label(locale.text(text::FILE_COPY)).is_none());
    })
    .unwrap();
    keys(&app, cx, &["escape"]);
    settings(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(w.find_by_label("External editor").checked(), Some(false));
        w.click("reset-context-menu", cx);
        app.view.update(cx, |view, _| view.settings.flush_config());
        w.render_frame(cx);
        assert_eq!(w.find_by_label("External editor").checked(), Some(true));
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        crate::settings::Settings::load(Some(&store()))
            .values
            .hidden_menu_commands
            .is_empty()
    );
    show(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.find_by_label("External editor");
        w.find_by_label(locale.text(text::FILE_COPY));
        for label in ["더 보기", "메뉴 편집", "Show more", "Edit menu"] {
            assert!(w.try_find_by_label(label).is_none());
        }
    })
    .unwrap();
    assert!(app.invoked.is_empty());
    menu_click(&app, cx, "External editor");
    assert_eq!(app.invoked.len(), 1);
}

#[gpui_kit::test]
fn context_menu_settings_fit_a_narrow_window_at_every_scale(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(560.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        const PAGE: &str = "drift://settings/context-menu";
        w.click(PAGE, cx);
        app.view.update(cx, |view, cx| {
            let long = MenuItem {
                visibility_key: "wide".into(),
                settings_label: "긴 제목의 확장 명령 Long extension command ".repeat(3),
                ..Default::default()
            };
            view.settings
                .context_menu
                .observe("", [&long].into_iter(), None, cx);
        });
        for lang in ["ko-KR", "en-US"] {
            app.view
                .update(cx, |view, cx| view.change_language(lang, w, cx));
            for scale in crate::settings::SCALES {
                app.view.update(cx, |view, cx| {
                    view.settings.values.ui_scale = Some(scale);
                    cx.notify();
                });
                w.render_frame(cx);
                let left = w.find(PAGE).bounds().right();
                let right = w.viewport_size().width;
                let search = w.find("menu-search").bounds();
                let reset = w.find("reset-context-menu").bounds();
                assert!(
                    search.right() <= reset.left() || search.bottom() <= reset.top(),
                    "{lang} {scale}%: {search:?} overlaps {reset:?}"
                );
                let tabs = [
                    w.find("menu-tab-builtins").bounds(),
                    w.find("menu-tab-extensions").bounds(),
                ];
                assert_eq!(w.find("menu-tab-builtins").selected(), Some(true));
                assert_eq!(w.find("menu-tab-extensions").selected(), Some(false));
                assert_eq!(tabs[0].right(), tabs[1].left(), "{lang} {scale}%");
                assert_eq!(tabs[0].top(), tabs[1].top());
                assert_eq!(tabs[0].bottom(), tabs[1].bottom());
                for (id, bounds) in [
                    ("menu-tab-builtins", tabs[0]),
                    ("menu-tab-extensions", tabs[1]),
                ] {
                    let painted = bounds.scale(w.scale_factor());
                    assert!(
                        w.painted_quads().iter().any(|quad| {
                            quad.bounds == painted
                                && quad.border_widths.top.0 > 0.
                                && (quad.border_widths.left.0 > 0.) == (id == "menu-tab-builtins")
                                && quad.border_widths.right.0 > 0.
                                && quad.border_widths.bottom.0 > 0.
                        }),
                        "{lang} {scale}%: {id} has no border"
                    );
                }
                let locale = app.view.read(cx).locale;
                let zoom = scale as f32 / 100.;
                let row_height = crate::theme::tokens::ROW_HEIGHT * zoom;
                let rows: Vec<_> = crate::menu::builtins()
                    .map(|message| {
                        let label = locale.text(message);
                        let checkbox = w.find_by_label(label);
                        assert_eq!(checkbox.checked(), Some(true), "{}", message.id());
                        let icon = w
                            .find(format!("menu-icon:{}:{label}", message.id()))
                            .bounds();
                        assert!(icon.size.width > px(0.) && icon.size.height > px(0.));
                        let bounds = checkbox.bounds();
                        assert!(bounds.contains(&icon.center()));
                        if (bounds.size.height - row_height).abs() <= px(0.5) {
                            assert!(
                                (icon.center().y - bounds.center().y).abs() <= px(1.),
                                "{lang} {scale}% {}: icon {icon:?} is not centered in {bounds:?}",
                                message.id()
                            );
                        }
                        (bounds, icon)
                    })
                    .collect();
                let icon_size = rows[0].1.size;
                assert!(rows.iter().all(|(_, icon)| icon.size == icon_size));
                for bounds in [search, reset, tabs[0], tabs[1]].into_iter().chain(
                    rows.into_iter()
                        .flat_map(|(checkbox, icon)| [checkbox, icon]),
                ) {
                    assert!(
                        bounds.left() >= left
                            && bounds.right() <= right
                            && bounds.size.width > px(0.),
                        "{lang} {scale}%: {bounds:?} outside {left:?}..{right:?}"
                    );
                }
                w.click("menu-tab-extensions", cx);
                w.render_frame(cx);
                let row = w.find("menu-command:wide").bounds();
                w.simulate_mouse_move(row.center(), cx);
                w.render_frame(cx);
                let remove = w.find("menu-forget:wide:").bounds();
                assert!(
                    row.right() <= remove.left() && remove.right() <= right,
                    "{lang} {scale}%: {row:?} {remove:?}"
                );
                assert!(w.find("menu-clear").bounds().right() <= right);
                w.click("menu-tab-builtins", cx);
            }
        }
        assert!(app.menus.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn discovery_keeps_only_confirmed_templates_and_merges_window_updates(cx: &mut TestAppContext) {
    use crate::localization::Locale;
    use drift_core::v1::MenuCatalog;
    use prost::Message;

    let dir = tempfile::tempdir().unwrap();
    let store = || {
        Some(crate::shortcuts::Store::new(
            dir.path().join("shortcuts.pb"),
        ))
    };
    let first = open_with_store(cx, &[LOCAL], store());
    let second = open_with_store(cx, &[LOCAL], store());
    let archive = "classic-command:{filename}.zip 만들기";
    let collect = |app: &Fixture, name: &str, key: &str, label: &str, cx: &mut TestAppContext| {
        scan(app, vec![entry(1, name)]);
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.right_click(("entry-name", 1_u64), cx);
        })
        .unwrap();
        let (query, send) = app.menus.try_recv().unwrap();
        let command = |token, title: &str, key: &str, template: &str, provisional| MenuItem {
            choice: Some(MenuChoice {
                request_id: query.request_id,
                token,
            }),
            label: title.into(),
            settings_label: template.into(),
            visibility_key: key.into(),
            enabled: true,
            provisional,
            ..Default::default()
        };
        let mut first = command(1, &format!("Open {name}"), key, label, false);
        first.icon = Some(menu_bitmap());
        let items = vec![
            first,
            command(2, "Unconfirmed", "test:preview", "Unconfirmed", true),
            command(3, &format!("{LOCAL}\\{name}"), "test:path", "", false),
            command(4, "Indistinguishable", "", "Indistinguishable", false),
            command(5, "Indistinguishable", "", "Indistinguishable", false),
        ];
        send.try_send(MenuPage::progress(query.request_id, items))
            .unwrap();
        cx.run_until_parked();
        // Dismissing before the final reply must not discard real commands.
        keys(app, cx, &["escape"]);
        assert!(send.is_closed());
    };
    collect(
        &first,
        "confidential.txt",
        archive,
        "{filename}.zip 만들기",
        cx,
    );
    collect(
        &second,
        "private.txt",
        "test:extract",
        "Extract the selected contents to a new directory named {folder}",
        cx,
    );
    cx.update_window(first.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-l", cx);
        w.input("drift://settings/context-menu", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(first.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = first.view.read(cx);
        let catalog = &view.settings.context_menu;
        let ko: Vec<_> = catalog
            .extensions(Locale::from_preference("ko"))
            .into_iter()
            .map(|extension| (extension.key, extension.label))
            .collect();
        let en: Vec<_> = catalog
            .extensions(Locale::english())
            .into_iter()
            .map(|extension| (extension.key, extension.label))
            .collect();
        assert_eq!(ko.len(), 3);
        assert!(ko.contains(&(archive, "{파일명}.zip 만들기".into())));
        assert!(ko.contains(&(
            "test:extract",
            "Extract the selected contents to a new directory named {폴더명}".into()
        )));
        assert!(en.contains(&(archive, "{filename}.zip 만들기".into())));
        assert!(en.contains(&(
            "test:extract",
            "Extract the selected contents to a new directory named {folder name}".into()
        )));
        w.click("menu-tab-extensions", cx);
        w.render_frame(cx);
        assert_eq!(w.find_all("menu-bitmap").len(), 2);
        assert_eq!(w.find_by_label("Indistinguishable").disabled(), Some(true));
        assert!(first.menus.is_empty() && second.menus.is_empty());
        assert!(first.invoked.is_empty() && second.invoked.is_empty());
    })
    .unwrap();
    let bytes = std::fs::read(dir.path().join("menu-commands.pb")).unwrap();
    let catalog = MenuCatalog::decode(bytes.as_slice()).unwrap();
    assert_eq!(catalog.entries.len(), 3);
    assert_eq!(
        catalog
            .entries
            .iter()
            .filter(|entry| {
                entry
                    .icon
                    .as_ref()
                    .is_some_and(|icon| icon.valid() && icon.rgba == [7, 8, 9, 255])
            })
            .count(),
        2
    );
    for text in [
        LOCAL,
        "private",
        "confidential",
        "Unconfirmed",
        "test:preview",
        "test:path",
    ] {
        assert!(!String::from_utf8_lossy(&bytes).contains(text));
    }
    let config = std::fs::read_to_string(dir.path().join("config.toml")).unwrap_or_default();
    assert!(!config.contains("context_menu"));
    cx.update_window(first.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("menu-command:test:extract", cx);
        w.render_frame(cx);
        let row = w.find("menu-command:test:extract").bounds();
        w.simulate_mouse_move(row.center(), cx);
        w.render_frame(cx);
        let remove = w.find("menu-forget:test:extract:").bounds();
        assert!(remove.left() >= row.right());
        w.click("menu-search", cx);
        w.input("extract", cx);
        w.render_frame(cx);
        w.simulate_mouse_move(w.find("menu-command:test:extract").bounds().center(), cx);
        w.render_frame(cx);
        assert_eq!(
            remove.left(),
            w.find("menu-forget:test:extract:").bounds().left()
        );
        w.click("menu-forget:test:extract:", cx);
        w.render_frame(cx);
        assert!(w.try_find("menu-command:test:extract").is_none());
        assert_eq!(
            first
                .view
                .read(cx)
                .settings
                .context_menu
                .extensions(Locale::english())
                .len(),
            2
        );
        w.click("menu-search", cx);
        w.press("ctrl-a", cx);
        w.input("Indistinguishable", cx);
        w.render_frame(cx);
        w.simulate_mouse_move(w.find_by_label("Indistinguishable").bounds().center(), cx);
        w.render_frame(cx);
        assert_eq!(
            remove.left(),
            w.find("menu-forget::Indistinguishable").bounds().left()
        );
        w.click("menu-clear", cx);
        w.render_frame(cx);
        assert!(first.view.read(cx).settings.context_menu.is_empty());
        first
            .view
            .update(cx, |view, _| view.settings.flush_config());
    })
    .unwrap();
    cx.run_until_parked();
    let saved = crate::settings::Settings::load(store().as_ref());
    assert!(saved.context_menu.is_empty());
    assert_eq!(saved.values.hidden_menu_commands, ["test:extract"]);
}

#[gpui_kit::test]
fn cached_rows_keep_position_and_choice_across_delayed_replacement(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "sample.txt")]);
    let (send, replies) = async_channel::unbounded();
    let (invoke, invoked) = async_channel::unbounded();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            view.host.menu = Box::new(move |request, _| {
                let id = request.request_id;
                let (tx, additional) = async_channel::bounded(1);
                send.try_send((id, tx)).unwrap();
                let mut rows = page(id, "Cached tools", true).items;
                rows[0].provisional = true;
                rows[0].visibility_key = "test:preview".into();
                rows[0].settings_label = "Cached tools".into();
                Ok(MenuContent {
                    immediate: MenuPage::finished(id, vec![], None),
                    actions: std::sync::Arc::new(TestActions(invoke.clone())),
                    sections: vec![Section {
                        preview: MenuPage::progress(id, rows),
                        additional,
                    }],
                })
            });
        })
    });
    cx.run_until_parked();
    for early in [true, false] {
        let before = cx
            .update_window(app.window.into(), |_, w, cx| {
                w.render_frame(cx);
                w.right_click(("entry-name", 1_u64), cx);
                w.render_frame(cx);
                let session = app.view.read(cx).menu_session.as_ref().unwrap();
                assert!(session.is_loading() && !session.waiting_for_first_command());
                assert!(w.try_find("menu-progress").is_none());
                (
                    w.find("popup-menu").bounds(),
                    w.find_by_label("Cached tools").bounds(),
                )
            })
            .unwrap();
        let (id, tx) = replies.try_recv().unwrap();
        if !early {
            let mut replacement = page(id, "Changed command", true);
            replacement.items[0].choice.as_mut().unwrap().token = 42;
            replacement.items[0].visibility_key = "test:actual".into();
            replacement.items[0].settings_label = "Changed command".into();
            tx.try_send(replacement).unwrap();
            cx.run_until_parked();
            cx.update_window(app.window.into(), |_, w, cx| {
                w.render_frame(cx);
                assert_eq!(w.find("popup-menu").bounds().origin, before.0.origin);
                assert_eq!(w.find_by_label("Cached tools").bounds(), before.1);
                assert!(w.find_by_label("Changed command").bounds().top() >= before.1.bottom());
            })
            .unwrap();
        }
        menu_click(&app, cx, "Cached tools");
        assert_eq!(
            invoked.try_recv().unwrap(),
            MenuChoice {
                request_id: id,
                token: 1
            }
        );
        assert!(invoked.is_empty() && tx.is_closed());
        cx.update(|cx| {
            let view = app.view.read(cx);
            let known: Vec<_> = view
                .settings
                .context_menu
                .extensions(view.locale)
                .into_iter()
                .map(|extension| (extension.key, extension.label))
                .collect();
            if early {
                assert!(known.is_empty());
            } else {
                assert_eq!(known, [("test:actual", "Changed command".to_owned())]);
            }
        });
    }
}

#[gpui_kit::test]
fn a_layout_only_preview_waits_for_a_new_live_button_in_place(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "sample.txt")]);
    let (send, replies) = async_channel::unbounded();
    let (invoke, invoked) = async_channel::unbounded();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            view.host.menu = Box::new(move |request, _| {
                let id = request.request_id;
                let (tx, additional) = async_channel::bounded(1);
                send.try_send((id, tx)).unwrap();
                let mut rows = page(id, "Native command", false).items;
                rows[0].provisional = true;
                rows[0].preview_slot = 1;
                Ok(MenuContent {
                    immediate: MenuPage::finished(id, vec![], None),
                    actions: std::sync::Arc::new(TestActions(invoke.clone())),
                    sections: vec![Section {
                        preview: MenuPage::progress(id, rows),
                        additional,
                    }],
                })
            });
        })
    });
    cx.run_until_parked();
    for keyboard in [false, true] {
        let before = cx
            .update_window(app.window.into(), |_, w, cx| {
                w.render_frame(cx);
                w.right_click(("entry-name", 1_u64), cx);
                w.render_frame(cx);
                let button = w.find_by_label("Native command");
                assert_eq!(button.disabled(), Some(true));
                (w.find("popup-menu").bounds(), button.bounds())
            })
            .unwrap();
        menu_click(&app, cx, "Native command");
        assert!(invoked.is_empty());
        let (id, tx) = replies.try_recv().unwrap();
        let mut result = page(id, "Native command", true);
        result.items[0].choice.as_mut().unwrap().token = 27;
        result.items[0].preview_slot = 1;
        result.items[0].icon = Some(menu_bitmap());
        tx.try_send(result).unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("popup-menu").bounds(), before.0);
            let button = w.find_by_label("Native command");
            assert_eq!(button.bounds(), before.1);
            assert!(
                button
                    .bounds()
                    .contains(&w.find("menu-bitmap").bounds().center())
            );
            assert_ne!(button.disabled(), Some(true));
            if keyboard {
                for _ in 0..10 {
                    if w.find_by_label("Native command").focused() == Some(true) {
                        break;
                    }
                    w.press("tab", cx);
                }
                assert_eq!(w.find_by_label("Native command").focused(), Some(true));
                w.press("enter", cx);
            }
        })
        .unwrap();
        if !keyboard {
            assert!(invoked.is_empty());
            menu_click(&app, cx, "Native command");
        } else {
            cx.run_until_parked();
        }
        assert_eq!(
            invoked.try_recv().unwrap(),
            MenuChoice {
                request_id: id,
                token: 27
            }
        );
        assert!(invoked.is_empty());
    }
}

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
    let (target, pending) = right_click(cx, ("entry-name", 1_u64).into());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("menu-target", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (opened, done) = app.opened.try_recv().unwrap();
    assert_eq!(opened, menu_path(&target));
    assert!(pending.is_closed() && app.invoked.is_empty());
    done.try_send(ActionResult::completed()).unwrap();
    cx.run_until_parked();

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
            text::FILE_COPY,
            text::FILE_CUT,
            text::FILE_COPY_PATH,
            text::FILE_RENAME,
            text::FILE_DELETE,
        ]
        .map(|action| window.find_by_label(locale.text(action)).bounds());
        let clipboard = window.find("menu-toolbar").bounds();
        let edit = window.find("menu-edit").bounds();
        assert!(open.bottom() <= clipboard.top() && clipboard.bottom() <= edit.top());
        for (band, buttons) in [(clipboard, &actions[..3]), (edit, &actions[3..])] {
            assert!(buttons.iter().all(|b| band.contains(&b.center())));
            assert!(
                buttons
                    .windows(2)
                    .all(|pair| pair[0].right() <= pair[1].left())
            );
        }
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
fn submenu_settings_show_only_observed_children_and_keep_parent_context(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = || crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store()));
    scan(&app, vec![entry(1, "sample.txt")]);
    cx.run_until_parked();
    let expand = |cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.right_click(("entry-name", 1_u64), cx);
        })
        .unwrap();
        let (query, tx) = app.menus.try_recv().unwrap();
        let mut menu = page(query.request_id, "Tools", true);
        menu.items[0].submenu = true;
        menu.items[0].settings_label = "Tools".into();
        menu.items[0].visibility_key = "tools".into();
        tx.try_send(menu).unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let parent = w.find_by_label("Tools").bounds();
            assert!(parent.contains(&w.find("menu-submenu-default").bounds().center()));
            let at = parent.center();
            w.simulate_mouse_move(at, cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    expand(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.find_by_label(CHILD_LABEL);
    })
    .unwrap();
    keys(&app, cx, &["escape", "escape"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.click("settings", cx);
        w.render_frame(cx);
        w.click("drift://settings/context-menu", cx);
        w.render_frame(cx);
        w.click("menu-tab-extensions", cx);
        w.render_frame(cx);
        for theme in [
            gpui_kit::WindowAppearance::Light,
            gpui_kit::WindowAppearance::Dark,
        ] {
            crate::theme::apply(theme, None, cx);
            w.render_frame(cx);
            let parent = w.find("menu-command:tools").bounds();
            assert!(parent.contains(&w.find("menu-submenu-default").bounds().center()));
            let child = w.find_by_label(CHILD_LABEL).bounds();
            assert!(child.left() > parent.left() && child.top() >= parent.bottom());
            assert!(parent.contains(&w.find("menu-submenu:tools:Tools").bounds().center()));
        }
        w.click("menu-search", cx);
        w.input("restore", cx);
        w.render_frame(cx);
        w.find("menu-command:tools");
        w.click("menu-command:child:5:toolsrestore", cx);
        w.render_frame(cx);
        assert_eq!(w.find_by_label(CHILD_LABEL).checked(), Some(false));
        assert_eq!(w.find("menu-command:tools").checked(), Some(true));
        app.view.update(cx, |view, _| view.settings.flush_config());
    })
    .unwrap();
    cx.run_until_parked();
    let saved = crate::settings::Settings::load(Some(&store()));
    let rows = saved
        .context_menu
        .extensions(crate::localization::Locale::english());
    assert!(rows[0].submenu && rows[1].depth == 1);
    assert_eq!(saved.values.hidden_menu_commands, ["child:5:toolsrestore"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.simulate_mouse_move(
            w.find("menu-command:child:5:toolsrestore")
                .bounds()
                .center(),
            cx,
        );
        w.render_frame(cx);
        let child_x = w.find("menu-forget:child:5:toolsrestore:").bounds().left();
        w.simulate_mouse_move(w.find("menu-command:tools").bounds().center(), cx);
        w.render_frame(cx);
        assert_eq!(child_x, w.find("menu-forget:tools:").bounds().left());
        w.click("menu-forget:tools:", cx);
        w.render_frame(cx);
        assert!(app.view.read(cx).settings.context_menu.is_empty());
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        crate::settings::Settings::load(Some(&store()))
            .context_menu
            .is_empty()
    );
    cx.update_window(app.window.into(), |_, w, cx| w.click("back-to-files", cx))
        .unwrap();
    cx.run_until_parked();
    expand(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find_by_label(CHILD_LABEL).is_none());
        w.find_by_label(app.view.read(cx).locale.text(text::MENU_UNAVAILABLE));
    })
    .unwrap();
}

#[gpui_kit::test]
fn late_parent_artwork_preserves_an_open_submenu(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "example.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click(("entry-name", 1_u64), cx);
    })
    .unwrap();
    let (query, tx) = app.menus.try_recv().unwrap();
    let mut menu = page(query.request_id, "Tools", true);
    menu.items[0].submenu = true;
    menu.items[0].visibility_key = "tools".into();
    tx.try_send(MenuPage::progress(query.request_id, menu.items.clone()))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.simulate_mouse_move(w.find_by_label("Tools").bounds().center(), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let before = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.find("menu-submenu-default");
            assert_eq!(w.find_all("menu-bitmap").len(), 1);
            w.find_by_label(CHILD_LABEL).bounds()
        })
        .unwrap();
    menu.items[0].icon = Some(drift_core::v1::menu_item::Icon::Deferred(Default::default()));
    tx.try_send(menu).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find_by_label(CHILD_LABEL).bounds(), before);
        assert!(w.try_find("menu-submenu-default").is_none());
        assert_eq!(w.find_all("menu-bitmap").len(), 2);
    })
    .unwrap();
    keys(&app, cx, &["right", "left"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find_by_label(CHILD_LABEL).is_none());
        assert_eq!(w.find_by_label("Tools").selected(), Some(true));
    })
    .unwrap();
    keys(&app, cx, &["right", "enter"]);
    assert_eq!(app.invoked.try_recv().unwrap().token, 2);
    assert!(app.invoked.is_empty());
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
            icon: Some(menu_bitmap()),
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
            let slots = w.find_all("menu-bitmap");
            assert_eq!(slots.len(), 2);
            assert!(w.try_find("menu-submenu-default").is_none());
            let slot = slots
                .iter()
                .map(|s| s.bounds())
                .find(|b| leaf.contains(&b.center()))
                .unwrap();
            let other = slots
                .iter()
                .map(|s| s.bounds())
                .find(|b| branch.contains(&b.center()))
                .unwrap();
            assert_eq!(slot.size, other.size);
            let rem = w.rem_size();
            let pixel = px(1.) / w.scale_factor();
            let toolbar = w.find("menu-toolbar").bounds();
            let edit = w.find("menu-edit").bounds();
            assert_eq!(toolbar.size, before, "{scale}%");
            let within_group = branch.top() - leaf.bottom();
            assert!(toolbar.top() - open.bottom() > within_group, "{scale}%");
            assert!(edit.top() - toolbar.bottom() > within_group, "{scale}%");
            assert!(open.right() <= leaf.left(), "{scale}%");
            assert!(
                (branch.size.height - leaf.size.height).abs() <= pixel,
                "{scale}%"
            );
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
        window.render_frame(cx);
        let session = app.view.read(cx).menu_session.as_ref().unwrap();
        assert!(session.waiting_for_first_command());
        assert!(!app.view.read(cx).feedback.busy());
        assert!(window.try_find("menu-progress").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update(|cx| assert!(app.view.read(cx).feedback.busy()));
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
        assert!(window.try_find("menu-progress").is_none());
        let session = app.view.read(cx).menu_session.as_ref().unwrap();
        assert!(session.is_loading());
        assert!(!session.waiting_for_first_command());
        assert!(!app.view.read(cx).feedback.busy());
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
            assert_eq!(toolbar.left(), window.find("menu-target").bounds().left());
            assert_eq!(inset, menu.right() - toolbar.right());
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
    reply
        .try_send(MenuPage::progress(menu.request_id, extra.items.clone()))
        .unwrap();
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
    let before = cx
        .update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find_by_label(CHILD_LABEL).bounds()
        })
        .unwrap();
    // A late handler earlier in registration order must not move the row
    // under the pointer or tear down the active submenu.
    extra.items.insert(
        0,
        MenuItem {
            label: "Late command".into(),
            choice: Some(MenuChoice {
                request_id: menu.request_id,
                token: 46,
            }),
            enabled: true,
            ..Default::default()
        },
    );
    reply.try_send(extra).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let child = window.find_by_label(CHILD_LABEL).bounds();
        assert_eq!(child, before);
        assert_eq!(
            app.view
                .read(cx)
                .menu_session
                .as_ref()
                .unwrap()
                .measurement()
                .0,
            46
        );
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
