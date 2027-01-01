use super::*;

#[gpui_kit::test]
fn backspace_edits_text_then_returns_to_previous_location(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("alt-up", cx);
        w.render_frame(cx);
        w.press("ctrl-l", cx);
        w.input("draft", cx);
        w.press("backspace", cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), "draf");
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\"));
        w.press("escape", cx);
        w.press("backspace", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        w.press("alt-right", cx);
        w.press("alt-left", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
}

#[gpui_kit::test]
fn shortcut_editor_validates_captures_and_persists_ordered_aliases(cx: &mut TestAppContext) {
    use drift_core::v1::control_binding::Command;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "# user\n[general]\nfolders_first = true\n[keybindings]\ncopy = ['Ctrl+C'] # keep\n",
    )
    .unwrap();
    let app = open_with_store(
        cx,
        &[LOCAL],
        Some(crate::shortcuts::Store::new(
            dir.path().join("shortcuts.pb"),
        )),
    );
    let run = |cx: &mut TestAppContext, action: fn(&mut gpui_kit::Window, &mut gpui_kit::App)| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            action(w, cx);
            app.view.update(cx, |view, _| view.settings.flush_config());
        })
        .unwrap();
        cx.run_until_parked();
    };
    run(cx, |w, cx| {
        w.press("f1", cx);
        w.render_frame(cx);
        w.click("key-search", cx);
        w.input("ctrl+t", cx);
        w.render_frame(cx);
        assert!(w.try_find("key-search-0").is_none());
        w.click("bind-new_tab", cx);
        w.render_frame(cx);
        w.press("ctrl-t", cx);
        w.render_frame(cx);
        assert!(w.find("key-problem").visible());
        w.press("ctrl-c", cx);
        w.render_frame(cx);
        assert!(w.find("key-problem").visible());
        w.press("a", cx);
        w.render_frame(cx);
        assert!(w.find("key-problem").visible());
        w.press("ctrl-k", cx);
        w.render_frame(cx);
        assert!(w.try_find("key-problem").is_none());
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("save-binding").is_none());
        w.click("bind-new_tab", cx);
        w.press("ctrl-k", cx);
        w.render_frame(cx);
        w.click("save-binding", cx);
    });
    let raw = std::fs::read_to_string(&config).unwrap();
    assert!(raw.contains("new_tab = [\"Ctrl+T\", \"Ctrl+K\"]"), "{raw}");
    assert!(raw.contains("copy = ['Ctrl+C'] # keep"));
    run(cx, |w, cx| {
        w.click("remove-new_tab-0", cx);
    });
    cx.update(|cx| {
        assert_eq!(app.view.read(cx).settings.warning, None);
        assert_eq!(
            app.view.read(cx).settings.keyboard.chord(Command::NewTab),
            "Ctrl+K"
        );
    });
    run(cx, |w, cx| {
        w.click("reload-keybindings", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.press("ctrl-t", cx);
        w.press("ctrl-k", cx);
    });
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert_eq!(view.tabs.ordered().len(), 2);
        assert_eq!(
            view.settings
                .keyboard
                .map
                .badge(Command::NewTab)
                .unwrap()
                .key,
            "K"
        );
    });
    run(cx, |w, cx| {
        w.press("f1", cx);
        w.render_frame(cx);
        w.click("reset-new_tab", cx);
    });
    assert!(
        !std::fs::read_to_string(&config)
            .unwrap()
            .contains("new_tab =")
    );
    run(cx, |w, cx| {
        w.click("reset-keybindings", cx);
        w.render_frame(cx);
        w.click("save-binding", cx);
    });
    let reset = std::fs::read_to_string(&config).unwrap();
    assert!(
        reset.contains("# user")
            && reset.contains("folders_first = true")
            && !reset.contains("copy =")
    );
}

#[gpui_kit::test]
fn launch_binding_is_editable_without_a_tray_and_survives_local_changes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let store = crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store));
    let step = |cx: &mut TestAppContext, action: fn(&mut gpui_kit::Window, &mut gpui_kit::App)| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            action(w, cx);
            app.view.update(cx, |v, _| v.settings.flush_config());
        })
        .unwrap();
        cx.run_until_parked();
    };
    step(cx, |w, cx| {
        w.press("f1", cx);
        w.render_frame(cx);
        assert_eq!(w.find("key-launch-0").label(), Some("Win+Alt+E"));
        assert!(w.try_find("bind-launch").is_none());
        w.click("key-launch-0", cx);
        for invalid in ["win-e", "ctrl-alt-e"] {
            w.press(invalid, cx);
            w.render_frame(cx);
            assert!(w.find("key-problem").visible());
        }
        w.press("win-shift-e", cx);
        w.render_frame(cx);
        assert!(w.try_find("key-problem").is_none());
        w.click("save-binding", cx);
    });
    assert!(
        std::fs::read_to_string(&config)
            .unwrap()
            .contains("Win+Shift+E")
    );
    step(cx, |w, cx| {
        w.click("tabs-alt", cx);
    });
    step(cx, |w, cx| {
        w.click("reload-keybindings", cx);
        w.render_frame(cx);
        assert_eq!(w.find("key-launch-0").label(), Some("Win+Shift+E"));
        w.click("remove-launch-0", cx);
    });
    assert!(
        std::fs::read_to_string(&config)
            .unwrap()
            .contains("launch = []")
    );
    step(cx, |w, cx| {
        w.click("reload-keybindings", cx);
        w.render_frame(cx);
        assert!(w.try_find("key-launch-0").is_none());
        assert!(w.find("bind-launch").visible());
        w.click("reset-launch", cx);
    });
    assert!(
        !std::fs::read_to_string(&config)
            .unwrap()
            .contains("launch =")
    );
    step(cx, |w, _| {
        assert_eq!(w.find("key-launch-0").label(), Some("Win+Alt+E"))
    });
}

#[gpui_kit::test]
fn shortcut_edit_rejects_concurrent_config_change(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let app = open_with_store(
        cx,
        &[LOCAL],
        Some(crate::shortcuts::Store::new(
            dir.path().join("shortcuts.pb"),
        )),
    );
    cx.run_until_parked();
    std::fs::write(&config, "# external").unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("f1", cx);
        w.render_frame(cx);
        w.click("key-new_tab-0", cx);
        w.press("ctrl-j", cx);
        w.press("enter", cx);
        app.view.update(cx, |view, _| view.settings.flush_config());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let settings = &app.view.read(cx).settings;
        assert_eq!(settings.warning, Some(text::SETTINGS_SAVE_CONFLICT));
        assert_eq!(
            settings
                .keyboard
                .chord(drift_core::v1::control_binding::Command::NewTab),
            "Ctrl+T"
        );
    });
    assert_eq!(std::fs::read_to_string(config).unwrap(), "# external");
}

#[gpui_kit::test]
fn edited_keys_replace_dispatch_and_hints_without_reopening_the_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let keys = dir.path().join("keybindings.toml");
    std::fs::write(
        &keys,
        r#"new_tab = ["Ctrl+K", "Delete"]
delete = ["Ctrl+Delete"]
copy = ["Ctrl+Shift+J"]"#,
    )
    .unwrap();
    let store = crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store));
    scan(&app, vec![entry(1, "notes.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 1_u64), cx);
        w.press("ctrl-c", cx);
        assert!(app.commands.is_empty());
        w.press("ctrl-shift-j", cx);
        assert_eq!(
            app.commands.try_recv().unwrap().operation(),
            Operation::Copy
        );
        // Physical editing keys belong to the address even after remapping.
        w.press("ctrl-l", cx);
        w.press("delete", cx);
        assert!(app.view.read(cx).address.read(cx).value().is_empty());
        assert!(app.transfers.is_empty());
        w.press("escape", cx);
        w.press("ctrl-t", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 1);
        w.press("delete", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 2);
        w.press("ctrl-k", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 3);
        w.press("f1", cx);
        w.render_frame(cx);
        let config = dir.path().join("config.toml");
        assert!(
            std::fs::read_to_string(&config)
                .unwrap()
                .contains("Ctrl+Shift+J")
        );
        std::fs::write(
            &config,
            "[keybindings]\nnew_tab = [\"Ctrl+J\"]\naddress = [\"Ctrl+U\"]",
        )
        .unwrap();
        w.click("reload-keybindings", cx);
        w.press("escape", cx);
        w.render_frame(cx);
        w.change_modifiers(
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(w.find("new-key").label(), Some("J"));
        assert_eq!(w.find("address-key").label(), Some("U"));
        w.key_down("k", false, cx);
        w.key_up("k", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 3);
        w.key_down("j", false, cx);
        w.key_up("j", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 4);
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_key_and_click_capture_the_committed_folder_once(cx: &mut TestAppContext) {
    let share = r"\\server\share\[팀] & test";
    let app = open(cx, &[LOCAL, share]);
    cx.update_window(app.window.into(), |_, w, cx| {
        let active = app.view.read(cx).tabs.active_id();
        let control = gpui_kit::Modifiers {
            control: true,
            ..Default::default()
        };
        w.render_frame(cx);
        w.change_modifiers(control, cx);
        let target = w.find(("tab-terminal", active)).bounds().center();
        w.pointer_down(target, MouseButton::Left, cx);
        w.pointer_up(target, MouseButton::Left, cx);
        let expected = drift_core::v1::OpenTerminal {
            folder: Some(crate::platform::encode(share.as_ref())),
        };
        assert_eq!(app.terminals.try_recv().unwrap(), expected);
        w.change_modifiers(Default::default(), cx);
        w.press("ctrl-l", cx);
        w.input("draft", cx);
        w.change_modifiers(control, cx);
        w.key_down("`", false, cx);
        w.key_down("`", true, cx);
        w.key_up("`", cx);
        assert_eq!(app.terminals.try_recv().unwrap(), expected);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), "draft");
        w.change_modifiers(Default::default(), cx);
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.press("ctrl-`", cx);
        assert!(app.view.read(cx).active().search().is_some());
        w.press("ctrl-,", cx);
        w.render_frame(cx);
        w.press("ctrl-`", cx);
        assert!(app.terminals.is_empty() && app.opened.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn enter_follows_focus_between_tree_and_contents(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![
            entry(0, "a.txt"),
            entry(1, "b.txt"),
            DirectoryEntry {
                directory: true,
                ..entry(2, "branch")
            },
        ],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 1_u64), cx);
        w.hover("place-1", cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        app.requests.is_empty(),
        "the listing already supplied the branch"
    );
    keys(&app, cx, &["enter"]);
    assert!(app.opened.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(w.find("toggle-1").expanded(), Some(false));
        w.click(("entry-name", 0_u64), cx);
        w.input("b", cx);
        w.press("enter", cx);
    })
    .unwrap();
    assert_eq!(
        app.opened.try_recv().unwrap().0,
        PathBuf::from(LOCAL).join("b.txt")
    );
    assert!(app.requests.is_empty());
}

#[gpui_kit::test]
fn typing_selects_in_the_clicked_list_without_opening_or_expanding(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (request, reply) = app.requests.try_recv().unwrap();
    let mut folders: Vec<_> = (0..50)
        .map(|i| DirectoryEntry {
            directory: true,
            ..entry(i, &format!("Folder{i:02}"))
        })
        .collect();
    folders.push(DirectoryEntry {
        directory: true,
        ..entry(50, "한글")
    });
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: folders,
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("place-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (request, reply) = app.requests.try_recv().unwrap();
    let mut files: Vec<_> = (0..50).map(|i| entry(i, &format!("a{i:02}"))).collect();
    files.extend([entry(51, "Zulu"), entry(52, "Zed"), entry(53, "한글.txt")]);
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: files,
            complete: false,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let tree = app.view.read(cx).tree.state.clone();
        w.render_frame(cx);
        w.input("한", cx);
        assert_eq!(tree.read(cx).selected_index(), Some(51));
        assert!(!tree.read(cx).selected_item().unwrap().is_expanded());
        let bounds = w.find("place-53").bounds();
        assert!(bounds.bottom() <= w.find("places").bounds().bottom());
        w.input("F", cx);
        assert_eq!(tree.read(cx).selected_index(), Some(1));
        assert!(w.find("place-3").bounds().top() >= w.find("toggle-1").bounds().bottom());
        w.input("older39", cx);
        assert_eq!(tree.read(cx).selected_index(), Some(40));
        assert!(app.view.read(cx).active().selection.ordinals.is_empty());

        w.click(("entry-name", 0_u64), cx);
        w.press("shift-z", cx);
        let selected = |cx: &gpui_kit::App| app.view.read(cx).active().selection.single();
        assert_eq!(selected(cx), Some(52));
        assert!(
            w.find(("entry", 52_u64)).bounds().bottom() <= w.find("entry-area").bounds().bottom()
        );
    })
    .unwrap();

    // A second Z must advance past Zed even when its display index changed.
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![entry(54, "Bravo")],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let tree = app.view.read(cx).tree.state.clone();
        let selected = |cx: &gpui_kit::App| app.view.read(cx).active().selection.single();
        w.render_frame(cx);
        assert_eq!(selected(cx), Some(52));
        w.press("z", cx);
        assert_eq!(selected(cx), Some(51));
        w.press("z", cx);
        assert_eq!(selected(cx), Some(52));
        w.input("u", cx);
        assert_eq!(selected(cx), Some(51));
        w.input("한", cx);
        assert_eq!(selected(cx), Some(53));
        w.press("x", cx);
        assert_eq!(selected(cx), Some(53));
        w.press("ctrl-l", cx);
        w.input("a", cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), "a");
        assert_eq!(selected(cx), Some(53));
        assert_eq!(tree.read(cx).selected_index(), Some(40));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert!(app.requests.is_empty() && app.opened.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn multilingual_navigation_commits_each_composition_once_in_both_panes(cx: &mut TestAppContext) {
    use gpui_kit::{ElementInputHandler, EntityInputHandler, test::TestInput};
    let app = open(cx, &[LOCAL]);
    let names = [
        "A",
        "E\u{301}cole",
        "Журнал",
        "中文",
        "日本語",
        "한글",
        "한복",
        "한국",
    ];
    scan(
        &app,
        names
            .iter()
            .enumerate()
            .map(|(i, name)| DirectoryEntry {
                directory: true,
                ..entry(i as u64, name)
            })
            .collect(),
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        for tree in [true, false] {
            if tree {
                w.click("place-1", cx);
            } else {
                w.click(("entry-name", 0_u64), cx);
            }
            let pending = app.requests.len();
            let selected = |cx: &gpui_kit::App| {
                let view = app.view.read(cx);
                if tree {
                    view.tree
                        .state
                        .read(cx)
                        .selected_item()
                        .unwrap()
                        .label
                        .to_string()
                } else {
                    names[view.active().selection.single().unwrap() as usize].to_owned()
                }
            };
            w.input("é", cx);
            assert_eq!(selected(cx), names[1]);
            w.input("ж", cx);
            assert_eq!(selected(cx), names[2]);
            for (preedit, result) in [("にほん", "日本"), ("zhong", "中"), ("ㅎ", "한")] {
                let handler = ElementInputHandler::new(w.find("places").bounds(), app.view.clone());
                let mut ime = TestInput::new(handler, w);
                ime.compose_text(None, preedit, None, cx);
                ime.compose_text(None, result, None, cx);
                ime.commit_text(result, cx);
                assert!(selected(cx).starts_with(result));
            }
            let first = selected(cx);
            for _ in 0..3 {
                app.view.update(cx, |view, cx| {
                    view.replace_and_mark_text_in_range(None, "하", None, w, cx);
                    view.replace_and_mark_text_in_range(Some(0..1), "한", None, w, cx);
                });
                let preview = selected(cx);
                app.view.update(cx, |view, cx| view.unmark_text(w, cx));
                assert_eq!(selected(cx), preview);
            }
            assert_eq!(selected(cx), first);
            w.input("복", cx);
            assert_eq!(selected(cx), "한복");
            assert_eq!(app.requests.len(), pending);
        }
        assert!(app.opened.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn server_shares_have_short_names_and_typing_stays_at_one_level(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let server = PathBuf::from(r"\\host\");
    let share = server.join("amsys");
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(&server, 0, cx);
            view.put_shortcut(&share, 1, cx);
            view.put_shortcut(r"D:\".as_ref(), 2, cx);
        })
    });
    // The same share appears both in the server and in the top-level shortcuts.
    for (toggle, folders) in [
        ("toggle-2", &["alpha", "amsys", "Data"][..]),
        ("toggle-6", &["AChild", "Deep"][..]),
    ] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click(toggle, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (request, reply) = app.requests.try_recv().unwrap();
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries: folders
                    .iter()
                    .enumerate()
                    .map(|(i, name)| DirectoryEntry {
                        directory: true,
                        ..entry(i as u64, name)
                    })
                    .collect(),
                complete: true,
            }))
            .unwrap();
        cx.run_until_parked();
    }
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let tree = app.view.read(cx).tree.state.clone();
        let chosen = |cx: &gpui_kit::App| tree.read(cx).selected_item().unwrap().label.clone();
        // An open folder searches its own children. A closed child searches
        // its siblings and cannot jump to the drive or to the other share.
        w.press("d", cx);
        assert_eq!(chosen(cx).as_ref(), "Deep");
        w.press("escape", cx);
        w.press("a", cx);
        assert_eq!(chosen(cx).as_ref(), "AChild");
        w.press("up", cx);
        w.press("up", cx);
        assert_eq!(chosen(cx).as_ref(), r"\\host\");
        w.press("a", cx);
        assert_eq!(chosen(cx).as_ref(), "alpha");
        w.press("a", cx);
        assert_eq!(chosen(cx).as_ref(), "amsys");
        assert_eq!(
            tree.read(cx).selected_index(),
            Some(app.view.read(cx).tree.shortcut_roots.start + 4)
        );
        w.press("d", cx);
        assert_eq!(chosen(cx).as_ref(), "Data");
        w.press("w", cx);
        assert_eq!(chosen(cx).as_ref(), "Data");
        w.press("down", cx);
        w.press("d", cx);
        assert_eq!(chosen(cx).as_ref(), r"D:\");
        assert!(app.requests.is_empty());
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));

        let drive = w.within("place-4");
        assert_eq!(drive.find("place-title").label(), Some("D:"));
        assert_eq!(w.find("place-4").bounds().size.height, px(38.));
        // The named server reserves a second line even before lookup completes.
        assert_eq!(w.find("place-2").bounds().size.height, px(38.));
        assert!(w.within("place-7").try_find("place-parent").is_none());
        assert_eq!(w.find("place-7").bounds().size.height, px(26.));
        let title = w.within("place-3").find("place-title");
        let hint = w.within("place-3").find("place-parent");
        assert_eq!(title.label(), Some("amsys"));
        assert_eq!(hint.label(), Some(r"\\host\"));
        assert_eq!(title.bounds().left(), hint.bounds().left());
        assert_eq!(title.bounds().bottom() - hint.bounds().top(), px(2.));
        let row = w.find("place-3").bounds();
        assert!(title.bounds().top() >= row.top() && hint.bounds().bottom() <= row.bottom());
        assert_eq!(row.size.height, px(38.));
        assert_eq!(row.bottom(), w.find("place-4").bounds().top());
        let tab = app.view.read(cx).tabs.active_id();
        let tab_parent = w.find(("tab-parent", tab)).bounds();
        let tab_title = w.find(("tab-title", tab)).bounds();
        assert_eq!(title.bounds().size.height, tab_title.size.height);
        assert_eq!(hint.bounds().size.height, tab_parent.size.height);
        w.click("place-7", cx);
        assert_eq!(app.view.read(cx).path(), share);
    })
    .unwrap();
}

#[gpui_kit::test]
fn number_ranges_swap_together_and_reload_with_matching_hints(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[keybindings]\ntab_1 = ['Ctrl+1', 'F6']\n").unwrap();
    let store = crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL, r"C:\second"], Some(store));
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, cx| {
            // The keymap has its own store. Keep shortcut saves off the
            // deterministic executor while exercising nested shortcuts.
            drop(v.host.shortcuts.take());
            v.put_shortcut(r"C:\pinned".as_ref(), 0, cx);
        });
        w.render_frame(cx);
        w.press("f1", cx);
        w.render_frame(cx);
        assert!(w.try_find("key-tab_1-0").is_none());
        assert!(w.try_find("key-location_1-0").is_none());
        assert!(w.find("locations-ctrl").visible());
        w.click("tabs-alt", cx);
        app.view.update(cx, |v, _| v.settings.flush_config());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(app.view.read(cx).settings.warning, None);
        w.render_frame(cx);
        w.click("reload-keybindings", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        let first = app.view.read(cx).tabs.ordered()[0].id;
        use drift_core::v1::control_binding::Target;
        let map = &app.view.read(cx).settings.keyboard.map;
        for n in 1..=9 {
            assert_eq!(
                map.lookup(&n.to_string(), true, false, false)
                    .unwrap()
                    .target,
                Some(Target::LocationIndex(n - 1))
            );
            assert_eq!(
                map.lookup(&n.to_string(), false, true, false)
                    .unwrap()
                    .target,
                Some(Target::TabIndex(n - 1))
            );
        }
        w.change_modifiers(
            gpui_kit::Modifiers {
                alt: true,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(w.find(("tab-key", first)).label(), Some("1"));
        assert!(w.try_find("location-key").is_none());
        w.change_modifiers(
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(w.find("location-key").label(), Some("1"));
        assert!(w.try_find(("tab-key", first)).is_none());
        w.change_modifiers(Default::default(), cx);
        w.press("alt-1", cx);
        assert_eq!(app.view.read(cx).tabs.active_id(), first);
        w.press("ctrl-1", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\pinned"));
        w.press("alt-2", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\second"));
        w.press("f6", cx);
        assert_eq!(app.view.read(cx).tabs.active_id(), first);
        // The exchanged modifier also owns each nested level and cancellation.
        app.view
            .update(cx, |v, cx| v.create_group(0, true, vec![1], w, cx));
        w.press("escape", cx);
        app.view
            .update(cx, |v, cx| v.create_group(2, false, vec![1], w, cx));
        w.press("escape", cx);
        w.render_frame(cx);
        w.click(("section-bar", 2_u64), cx);
        w.change_modifiers(
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        assert_eq!(
            w.within(("location-group", 3_u64))
                .find("location-key")
                .label(),
            Some("1")
        );
        w.press("ctrl-9", cx);
        assert_eq!(app.view.read(cx).tree.number_parent, 2);
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        assert_eq!(w.within("toggle-2").find("location-key").label(), Some("1"));
        w.change_modifiers(Default::default(), cx);
        assert_eq!(app.view.read(cx).tree.number_parent, 0);
        assert_eq!(app.view.read(cx).tabs.active_id(), first);
        w.press("f1", cx);
        w.render_frame(cx);
        w.click("locations-alt", cx);
        app.view.update(cx, |v, _| v.settings.flush_config());
    })
    .unwrap();
    cx.run_until_parked();
    let restored = std::fs::read_to_string(config).unwrap();
    assert!(
        restored.contains("F6") && !restored.contains("location_") && !restored.contains("tab_2"),
        "{restored}"
    );
}

#[gpui_kit::test]
fn number_ranges_respect_preexisting_alt_assignments(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let legacy = "[keybindings]\nnew_tab = ['Alt+3']\n";
    std::fs::write(&config, legacy).unwrap();
    let store = crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("f1", cx);
        w.render_frame(cx);
        w.click("locations-ctrl", cx);
        w.render_frame(cx);
        assert!(w.find("key-problem").label().unwrap().contains("Alt+3"));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), legacy);
        w.press("escape", cx);
        w.press("alt-3", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 2);
    })
    .unwrap();
}

#[gpui_kit::test]
fn number_hints_override_arrows_and_count_only_custom_locations(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme;
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(1, "child")
        }],
    );
    cx.update(|cx| {
        app.view.update(cx, |v, cx| {
            for n in 1..=10 {
                v.put_shortcut(PathBuf::from(format!(r"C:\folder{n}")).as_path(), n - 1, cx);
            }
        });
    });
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let alt = gpui_kit::Modifiers {
            alt: true,
            ..Default::default()
        };
        w.render_frame(cx);
        for mode in ["mode-dark", "mode-light"] {
            w.click("settings", cx);
            w.click("drift://settings/appearance", cx);
            w.render_frame(cx);
            w.click(mode, cx);
            w.press("escape", cx);
            w.render_frame(cx);
            w.hover("place-2", cx);
            let label = w.find("place-2").bounds();
            let toggle = w.find("toggle-2").bounds();
            assert!(w.within("toggle-2").find("place-arrow").visible());
            w.change_modifiers(alt, cx);
            assert_eq!(w.find("place-2").bounds(), label);
            assert_eq!(w.find("toggle-2").bounds(), toggle);
            assert!(w.within("toggle-1").try_find("location-key").is_none());
            assert!(w.within("toggle-2").try_find("place-arrow").is_none());
            let badge = w.within("toggle-2").find("location-key");
            assert_eq!(badge.label(), Some("1"));
            let point = badge.bounds().center().scale(w.scale_factor());
            assert!(w.painted_quads().iter().any(|q| q.bounds.contains(&point)
                && q.background.as_solid() == Some(cx.theme().selection)));
            assert_eq!(
                w.within("toggle-10").find("location-key").label(),
                Some("9")
            );
            assert!(w.within("toggle-11").try_find("location-key").is_none());
            w.change_modifiers(Default::default(), cx);
            w.click("toggle-2", cx);
            w.change_modifiers(alt, cx);
            assert_eq!(w.find("toggle-2").expanded(), Some(true));
            assert_eq!(w.within("toggle-2").find("location-key").label(), Some("1"));
            assert_eq!(w.within("toggle-3").find("location-key").label(), Some("2"));
            w.change_modifiers(Default::default(), cx);
            assert!(w.within("toggle-2").find("place-arrow").visible());
            w.click("toggle-2", cx);
        }
        w.press("alt-9", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\folder9"));
        app.view
            .update(cx, |v, cx| v.put_shortcut(r"C:\folder10".as_ref(), 0, cx));
        w.press("alt-1", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\folder10"));
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 1);
        w.press("backspace", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\folder9"));
    })
    .unwrap();
}
