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

fn keys(app: &Fixture, cx: &mut TestAppContext, keys: &[&str]) {
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        for key in keys {
            w.press(key, cx);
            w.render_frame(cx);
        }
    })
    .unwrap();
    cx.run_until_parked();
}

fn selected(app: &Fixture, cx: &mut TestAppContext) -> Vec<u64> {
    cx.update(|cx| app.view.read(cx).active().selection.ordinals.clone())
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
        assert_eq!(v.active().search.as_ref().unwrap().total, Some(2));
        assert_eq!(w.find(("result", 0_usize)).label(), Some(r"C:\WORK"));
        assert_eq!(
            w.find(("result", 1_usize)).label(),
            Some(r"\\host\share\자료")
        );
        w.press("enter", cx);
        assert_eq!(
            app.view.read(cx).session.active_tab_id,
            app.view.read(cx).session.tabs[1].id
        );
        assert_eq!(app.view.read(cx).active().selection.single(), Some(8));
        w.press("ctrl-h", cx);
        w.press("ctrl-h", cx);
        w.press("escape", cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 4);
        assert_eq!(
            app.view.read(cx).session.active_tab_id,
            app.view.read(cx).session.tabs[1].id
        );
        assert!(app.requests.is_empty() && app.searches.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn recent_filter_and_removal_are_local_even_when_everything_is_unavailable(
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
        assert_eq!(
            app.view.read(cx).active().search.as_ref().unwrap().total,
            Some(3)
        );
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
        w.press("delete", cx);
        assert_eq!(
            app.view.read(cx).active().search.as_ref().unwrap().total,
            Some(2)
        );
        w.click("history-clear", cx);
        w.click("history-clear", cx);
        assert_eq!(
            app.view.read(cx).active().search.as_ref().unwrap().total,
            Some(0)
        );
        assert!(app.transfers.is_empty() && app.searches.is_empty());
    })
    .unwrap();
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
        assert_eq!(app.view.read(cx).session.tabs.len(), 3);
        assert!(!app.view.read(cx).is_recent());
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
        w.click(("entry", 1_u64), cx);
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
        w.click(("entry", 0_u64), cx);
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
