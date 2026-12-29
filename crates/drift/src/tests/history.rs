use super::*;
use drift_core::v1::{EntryIdentity, event::Action};

fn item(ordinal: u64, key: u8, name: &str) -> DirectoryEntry {
    DirectoryEntry {
        identity: Some(EntryIdentity {
            folder_key: vec![1],
            entry_key: vec![key],
        }),
        ..entry(ordinal, name)
    }
}

#[gpui_kit::test]
fn recent_folders_use_visit_order_and_return_to_the_last_active_matching_tab(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[r"\\host\share\자료", LOCAL, r"C:\WORK", r"D:\failed"]);
    let (first, slow) = app.requests.try_recv().unwrap();
    scan(&app, vec![entry(8, "original")]);
    scan(&app, vec![]);
    app.requests
        .try_recv()
        .unwrap()
        .1
        .try_send(Err(drift_core::v1::DirectoryError::Io))
        .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-2", "down", "ctrl-4", "ctrl-h"]);
    slow.try_send(Ok(DirectoryBatch {
        request_id: first.request_id,
        entries: vec![],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let v = app.view.read(cx);
        assert!(v.is_recent());
        assert!(v.active().search().is_none());
        assert_eq!(v.active().row_order().len(), 2);
        assert_eq!(w.find(("result", 0_usize)).label(), Some(r"C:\WORK"));
        assert_eq!(
            w.find(("result", 1_usize)).label(),
            Some(r"\\host\share\자료")
        );
        w.press("enter", cx);
        assert_eq!(
            app.view.read(cx).tabs.active_id(),
            app.view.read(cx).tabs.ordered()[1].id
        );
        assert_eq!(app.view.read(cx).active().selection.single(), Some(8));
        // A history row looks like a search hit but must reuse the matching tab.
        w.press("ctrl-h", cx);
        w.render_frame(cx);
        assert_eq!(w.find(("result", 0_usize)).label(), Some(r"C:\WORK"));
        w.click_with_options(
            ("result", 0_usize),
            ClickOptions::new().with_button(MouseButton::Middle),
            cx,
        );
        assert_eq!(app.view.read(cx).active().selection.single(), Some(8));
        w.press("ctrl-h", cx);
        w.press("ctrl-h", cx);
        w.press("escape", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 4);
        assert_eq!(
            app.view.read(cx).tabs.active_id(),
            app.view.read(cx).tabs.ordered()[1].id
        );
        // Closing the most recent match must expose the other live tab.
        // No visit or additional directory read is needed.
        let remaining = app.view.read(cx).tabs.ordered()[2].id;
        w.press("ctrl-w", cx);
        w.press("ctrl-h", cx);
        w.press("enter", cx);
        assert_eq!(app.view.read(cx).tabs.active_id(), remaining);
        assert!(app.requests.is_empty() && app.searches.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn recent_filter_and_removal_are_local_even_when_global_search_is_unavailable(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL, r"D:\개발\보고서", r"C:\other"]);
    for _ in 0..3 {
        scan(&app, vec![]);
    }
    cx.run_until_parked();
    cx.update(|cx| app.view.update(cx, |v, _| v.host.search = None));
    keys(&app, cx, &["ctrl-2", "ctrl-w", "ctrl-h"]);
    cx.update_window(app.window.into(), |_, w, cx| w.input("개발", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find(("result", 0_usize)).label(), Some(r"D:\개발\보고서"));
        assert!(w.try_find(("result", 1_usize)).is_none());
        w.double_click(("result", 0_usize), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"D:\개발\보고서"));
        assert_eq!(app.requests.len(), 1);
        w.press("ctrl-h", cx);
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).active().row_order().len(), 3);
        w.click(("result", 1_usize), cx);
        w.press("ctrl-c", cx);
        let copy = app.commands.try_recv().unwrap();
        assert_eq!(copy.operation(), Operation::Copy);
        assert_eq!(
            copy.items,
            [filesystem::item_target(
                PathBuf::from(r"D:\개발\보고서").as_path(),
                true
            )]
        );
        w.press("shift-delete", cx);
        assert_eq!(app.view.read(cx).active().row_order().len(), 3);
        w.press("delete", cx);
        assert_eq!(app.view.read(cx).active().row_order().len(), 2);
        w.click("history-clear", cx);
        w.press("escape", cx);
        assert!(app.view.read(cx).is_recent());
        w.click("history-clear", cx);
        assert_eq!(app.view.read(cx).active().row_order().len(), 2);
        w.click("history-clear", cx);
        assert_eq!(app.view.read(cx).active().row_order().len(), 0);
        assert!(app.transfers.is_empty() && app.searches.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn history_menu_removes_only_selected_visits(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\one", r"D:\two", r"D:\three"]);
    for _ in 0..3 {
        scan(&app, vec![]);
    }
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-h"]);
    let remaining = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let first = app.view.read(cx).active().rows[0].ordinal;
            w.click(("result", first), cx);
            w.press("shift-down", cx);
            let list = app.view.read(cx).active();
            assert_eq!(list.selection.ordinals.len(), 2);
            let remaining = list.rows[2].label.clone();
            w.right_click(("result", first), cx);
            remaining
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let locale = app.view.read(cx).locale;
        assert_eq!(
            w.find("sort-time").label(),
            Some(locale.text(text::COLUMN_VISITED))
        );
        assert!(
            w.try_find_by_label(locale.text(text::FILE_DELETE_PERMANENTLY))
                .is_none()
        );
        let row = w.find_by_label(locale.text(text::HISTORY_REMOVE)).bounds();
        w.click_at(
            "popup-menu",
            row.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let list = app.view.read(cx).active();
        assert_eq!(list.row_order().len(), 1);
        assert_eq!(list.rows[0].label, remaining);
    });
    assert!(app.menus.is_empty() && app.commands.is_empty() && app.transfers.is_empty());
}

#[gpui_kit::test]
fn plus_hover_is_transient_right_click_pins_and_left_click_always_adds(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let hover = |id: &'static str, cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.simulate_mouse_move(w.find(id).bounds().center(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let visible = |ms, cx: &mut TestAppContext| {
        app.busy_after_ms(cx, ms);
        cx.update_window(app.window.into(), |_, w, _| {
            w.try_find("add-menu").is_some()
        })
        .unwrap()
    };
    hover("new", cx);
    assert!(!visible(149, cx));
    assert!(visible(1, cx));
    hover("add-recent", cx);
    assert!(visible(250, cx));
    hover("path", cx);
    assert!(visible(199, cx));
    assert!(!visible(1, cx));
    hover("new", cx);
    assert!(visible(150, cx));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.click_with_options(
            "new",
            ClickOptions::new().with_button(MouseButton::Right),
            cx,
        );
    })
    .unwrap();
    hover("path", cx);
    assert!(visible(300, cx));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.click("add-recent", cx);
        assert!(app.view.read(cx).is_recent());
        w.click_with_options(
            "new",
            ClickOptions::new().with_button(MouseButton::Right),
            cx,
        );
        w.render_frame(cx);
        assert!(w.find("add-new").visible());
        w.press("escape", cx);
        assert!(app.view.read(cx).is_recent());
        assert!(w.try_find("add-menu").is_none());
    })
    .unwrap();
    hover("new", cx);
    assert!(visible(150, cx));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.click("new", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 3);
        assert!(!app.view.read(cx).is_recent());
    })
    .unwrap();
}

#[gpui_kit::test]
fn successful_delete_follows_the_next_identity_but_not_after_a_new_selection(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![item(4, 1, "a"), item(8, 2, "b"), item(3, 3, "c")],
    );
    cx.run_until_parked();
    keys(&app, cx, &["home", "down", "delete"]);
    let finish = |cx: &mut TestAppContext| {
        let (Transfer::Delete(_), reply) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        reply
            .try_send(drift_core::v1::TransferResult {
                result: Some(ActionResult::completed()),
                source_folders: vec![crate::platform::encode(LOCAL.as_ref())],
                ..Default::default()
            })
            .unwrap();
        cx.run_until_parked();
    };
    finish(cx);
    scan(&app, vec![item(8, 1, "a"), item(4, 3, "c")]);
    cx.run_until_parked();
    assert_eq!(selected(&app, cx), [4]);
    keys(&app, cx, &["delete", "escape"]);
    finish(cx);
    scan(&app, vec![item(9, 1, "a")]);
    cx.run_until_parked();
    assert!(selected(&app, cx).is_empty());
}

#[gpui_kit::test]
fn refresh_restores_only_verified_members_and_respects_later_input(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![item(3, 10, "a"), item(1, 20, "b"), entry(2, "unknown")],
    );
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-a", "f5"]);
    scan(
        &app,
        vec![item(1, 10, "a"), item(3, 30, "b"), entry(2, "unknown")],
    );
    cx.run_until_parked();
    assert_eq!(selected(&app, cx), [1]);
    for key in ["end", "escape"] {
        keys(&app, cx, &["home", "f5"]);
        let (request, tx) = app.requests.try_recv().unwrap();
        let send = |entries, complete| {
            tx.try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries,
                complete,
            }))
            .unwrap()
        };
        send(vec![item(21, 10, "a"), item(15, 30, "b")], false);
        cx.run_until_parked();
        keys(&app, cx, &[key]);
        send(vec![item(2, 40, "c")], true);
        cx.run_until_parked();
        if key == "end" {
            assert_eq!(selected(&app, cx), [15]);
        } else {
            assert!(selected(&app, cx).is_empty());
        }
    }
}

#[gpui_kit::test]
fn each_visit_owns_its_scroll_and_selection_and_forward_history_expires(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let rows = || {
        (0..80)
            .map(|i| item(i, i as u8, &format!("a{i:02}")))
            .collect()
    };
    let go = |path: &str, cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |view, cx| {
                view.dispatch(Action::Navigate(filesystem::location(path.as_ref())), w, cx)
            })
        })
        .unwrap();
        scan(&app, rows());
        cx.run_until_parked();
    };
    scan(&app, rows());
    cx.run_until_parked();
    keys(&app, cx, &["end", "shift-up", "shift-up", "shift-down"]);
    assert_eq!(selected(&app, cx), [78, 79]);
    let top = cx.update(|cx| {
        app.view
            .read(cx)
            .active()
            .scroll
            .0
            .borrow()
            .base_handle
            .top_item()
    });
    assert!(top > 0);
    go(r"C:\other", cx);
    keys(&app, cx, &["home"]);
    go(LOCAL, cx);
    keys(&app, cx, &["home", "down"]);
    for (key, expected) in [
        ("alt-left", vec![0]),
        ("alt-left", vec![78, 79]),
        ("alt-right", vec![0]),
        ("alt-right", vec![1]),
    ] {
        keys(&app, cx, &[key]);
        scan(&app, rows());
        cx.run_until_parked();
        keys(&app, cx, &[]);
        assert_eq!(selected(&app, cx), expected);
        if expected.len() == 2 {
            assert_eq!(
                cx.update(|cx| app
                    .view
                    .read(cx)
                    .active()
                    .scroll
                    .0
                    .borrow()
                    .base_handle
                    .top_item()),
                top
            );
        }
    }
    keys(&app, cx, &["alt-left"]);
    scan(&app, rows());
    cx.run_until_parked();
    go(LOCAL, cx);
    assert!(selected(&app, cx).is_empty());
}

#[gpui_kit::test]
fn filter_and_unfiltered_selections_survive_the_same_refresh(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![item(0, 1, "a"), item(1, 2, "[b]")]);
    cx.run_until_parked();
    keys(&app, cx, &["end", "ctrl-f"]);
    cx.update_window(app.window.into(), |_, w, cx| w.input("[", cx))
        .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["f5"]);
    scan(&app, vec![item(4, 2, "[b]"), item(8, 1, "a")]);
    cx.run_until_parked();
    assert_eq!(selected(&app, cx), [4]);
    keys(&app, cx, &["escape"]);
    assert_eq!(selected(&app, cx), [8]);
}

#[gpui_kit::test]
fn restart_keeps_navigation_and_viewport_but_rechecks_entry_identities(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = || {
        Some(crate::shortcuts::Store::new(
            dir.path().join("shortcuts.pb"),
        ))
    };
    let rows = |base: u64| {
        (0..75)
            .map(|i| {
                item(
                    base + i,
                    if base != 0 && i == 74 { 99 } else { i as u8 },
                    &format!("file{i:02}"),
                )
            })
            .collect()
    };
    let app = open_with_store(cx, &[LOCAL], store());
    scan(&app, rows(0));
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("history-back").is_none());
        w.click("settings", cx);
        w.render_frame(cx);
        assert!(w.try_find("navigation-buttons").is_none());
        w.click("drift://settings/navigation", cx);
        w.render_frame(cx);
        w.click("navigation-buttons", cx);
        w.press("escape", cx);
        app.view.update(cx, |v, cx| {
            // Drain the native preference writer before GPUI polls its reply.
            v.settings = Default::default();
            v.settings = crate::settings::Settings::load(store().as_ref());
            v.panes.tabs = px(214.);
            v.panes.tree = px(252.);
            v.dispatch(
                Action::Navigate(filesystem::location(r"C:\two".as_ref())),
                w,
                cx,
            );
        });
    })
    .unwrap();
    scan(&app, rows(0));
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("history-back", cx);
    })
    .unwrap();
    scan(&app, rows(0));
    cx.run_until_parked();
    keys(&app, cx, &["end", "shift-up"]);
    assert_eq!(selected(&app, cx), [73, 74]);
    cx.update(|cx| {
        app.view.update(cx, |v, _| {
            v.flush_tabs();
            v.settings = Default::default();
        })
    });
    let again = open_with_store(cx, &[] as &[&str], store());
    scan(&again, rows(100));
    cx.run_until_parked();
    keys(&again, cx, &[]);
    assert_eq!(selected(&again, cx), [173]);
    cx.update_window(again.window.into(), |_, w, cx| {
        let v = again.view.read(cx);
        assert_eq!(v.path(), PathBuf::from(LOCAL));
        assert!(v.active().scroll.0.borrow().base_handle.top_item() > 0);
        assert_eq!((v.panes.tabs, v.panes.tree), (px(214.), px(252.)));
        w.click("history-forward", cx);
        assert_eq!(again.view.read(cx).path(), PathBuf::from(r"C:\two"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn item_caption_fits_long_paths_and_keeps_root_rows_aligned(cx: &mut TestAppContext) {
    use gpui_kit::WindowAppearance;
    let app = open(
        cx,
        &[
            r"C:\",
            r"\\server\share\long folder path\work documents\올해\pg",
        ],
    );
    scan(&app, vec![]);
    scan(&app, vec![]);
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-h"]);
    cx.simulate_window_resize(app.window.into(), size(px(620.), px(400.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        for (mode, lang, scale) in [
            (WindowAppearance::Light, "ko-KR", 80),
            (WindowAppearance::Dark, "en-US", 125),
        ] {
            cx.set_global(crate::theme::SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            app.view.update(cx, |v, cx| {
                v.change_language(lang, w, cx);
                v.settings.values.ui_scale = Some(scale);
                v.settings.values.hide_tree_paths = true;
                v.apply_appearance(w, cx);
                cx.notify();
            });
            w.render_frame(cx);
            let v = app.view.read(cx);
            let rows = &v.active().rows;
            let caption = rows
                .iter()
                .find(|r| r.label.as_ref() == "pg")
                .unwrap()
                .ordinal;
            let root = rows.iter().find(|r| r.ordinal != caption).unwrap().ordinal;
            assert_eq!(
                w.find("sort-name").label(),
                Some(v.locale.text(text::COLUMN_ITEM))
            );
            let cell = w.find(("file-name-cell", caption)).bounds();
            let first = w.find(("file-name-text", caption)).bounds();
            let path = w.find(("entry-location", caption)).bounds();
            assert!(first.top() >= cell.top() && first.top() < path.top());
            assert!(path.bottom() <= cell.bottom() && path.right() <= cell.right());
            assert!(w.try_find(("entry-location", root)).is_none());
            assert!(
                (cell.size.height - w.find(("result", root)).bounds().size.height).abs() <= px(1.)
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn history_columns_and_range_selection_only_remove_visits(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\one\Beta", r"D:\two\Alpha", r"D:\three\Gamma"]);
    for _ in 0..3 {
        scan(&app, vec![]);
    }
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-h"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("sort-modified").is_none() && w.try_find("sort-size").is_none());
        let locale = app.view.read(cx).locale;
        assert_eq!(
            w.find("sort-location").label(),
            Some(locale.text(text::COLUMN_LOCATION))
        );
        assert_eq!(
            w.find("sort-time").label(),
            Some(locale.text(text::COLUMN_VISITED))
        );
        assert!(w.try_find("file-columns").is_none());
        assert!(w.find("sort-time").visible());
        w.click("sort-name", cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        let rows = &view.active().rows;
        assert_eq!(rows[0].label.as_ref(), "Alpha");
        assert_eq!(
            w.find(("entry-location", rows[0].ordinal)).label(),
            Some(r"D:\two")
        );
        let first = w.find(("result", rows[0].ordinal)).bounds();
        let last = w.find(("result", rows[2].ordinal)).bounds();
        assert!(first.top() < last.top());
        let gap = gpui_kit::point(last.right() + px(3.), last.center().y);
        w.drag(gap, first.center(), cx);
        assert_eq!(app.view.read(cx).active().selection.ordinals.len(), 3);
        w.press("delete", cx);
        assert_eq!(app.view.read(cx).active().row_order().len(), 0);
        assert!(app.commands.is_empty() && app.transfers.is_empty());
    })
    .unwrap();
}
