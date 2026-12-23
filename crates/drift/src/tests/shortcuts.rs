use super::*;

#[gpui_kit::test]
fn escape_cancels_the_insertion_line_and_menu_can_pin_without_a_drag(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\출발"]);
    let (request, _pending) = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let from = w.find(("tab", 1_u64)).bounds().center();
        let to = w.find("places").bounds().center();
        w.simulate_mouse_move(from, cx);
        w.dispatch_event(
            MouseDownEvent {
                position: from,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        for position in [from + gpui_kit::point(px(0.), px(10.)), to] {
            w.render_frame(cx);
            w.dispatch_event(
                gpui_kit::MouseMoveEvent {
                    position,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                }
                .to_platform_input(),
                cx,
            );
        }
        w.render_frame(cx);
        assert!(cx.has_active_drag());
        w.find("shortcut-gap");
        w.press("escape", cx);
        assert!(!cx.has_active_drag());
        w.dispatch_event(
            MouseUpEvent {
                position: to,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
        assert!(w.try_find("shortcut-gap").is_none());
        assert!(app.view.read(cx).tree.snapshot().folders.is_empty());
        w.right_click(("contents", request.request_id), cx);
        w.render_frame(cx);
        let popup = w.find("popup-menu").bounds();
        let add = w
            .find_by_label(app.view.read(cx).locale.text(text::MENU_PIN))
            .bounds()
            .center();
        w.click_at("popup-menu", add - popup.origin, cx);
        let tree = &app.view.read(cx).tree;
        assert!(tree.pinned(std::path::Path::new(r"c:\출발\")));
        assert!(!tree.can_pin(std::path::Path::new(LOCAL)));
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn windows_edits_preserve_unavailable_paths_in_the_saved_file(cx: &mut TestAppContext) {
    use crate::{platform, shortcuts::Store};
    use drift_core::v1::{Shortcuts, path_value::Representation};
    use prost::Message;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let foreign = drift_core::v1::PathValue::from(Representation::Octets(vec![b'/', 0xff]));
    let a = platform::encode(r"C:\Alpha".as_ref());
    let b = platform::encode(r"\\server\share".as_ref());
    let saved = Shortcuts {
        folders: vec![a.clone(), foreign.clone(), b.clone()],
    };
    std::fs::write(&file, saved.encode_to_vec()).unwrap();
    let app = open_with_store(cx, &[LOCAL], Some(Store::new(file.clone())));
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            assert_eq!(view.tree.shortcut_count(), 2);
            assert_eq!(view.tree.snapshot(), saved);
            view.put_shortcut(r"c:\ALPHA\".as_ref(), 2, cx);
            assert_eq!(view.tree.shortcut_count(), 2);
            // Closing the writer waits for the final save.
            drop(view.host.shortcuts.take());
        });
    });
    assert_eq!(Store::new(file).load().unwrap().folders, [foreign, b, a]);
}

#[gpui_kit::test]
fn drag_tabs_folders_and_branches_into_one_ordered_list(cx: &mut TestAppContext) {
    let app = open(cx, &[r"\\fileserver\공유", r"C:\other"]);
    let (_remote, _blocked) = app.requests.try_recv().unwrap();
    let (req, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: req.request_id,
            entries: vec![
                entry(8, "문서.txt"),
                DirectoryEntry {
                    directory: true,
                    ..entry(9, "작업")
                },
            ],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let pins = |cx: &gpui_kit::App| {
        app.view
            .read(cx)
            .tree
            .snapshot()
            .folders
            .into_iter()
            .map(|v| PathBuf::from(crate::platform::decode(&v).unwrap()))
            .collect::<Vec<_>>()
    };
    let share = PathBuf::from(r"\\fileserver\공유");
    let work = PathBuf::from(r"C:\other\작업");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let blank = window.find("places").bounds().center();
        window.drag(window.find(("tab", 1_u64)).bounds().center(), blank, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), std::slice::from_ref(&share));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 2);
        window.drag(
            window.find(("entry-name", 9_u64)).bounds().center(),
            blank,
            cx,
        );
        window.render_frame(cx);
        assert_eq!(pins(cx), [share.clone(), work.clone()]);
        window.drag(
            window.find(("entry-name", 8_u64)).bounds().center(),
            blank,
            cx,
        );
        assert_eq!(pins(cx).len(), 2);
        window.drag(window.find("place-2").bounds().center(), blank, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), [work.clone(), share.clone()]);
        window.drag(
            window.find(("entry-name", 9_u64)).bounds().center(),
            blank,
            cx,
        );
        window.render_frame(cx);
        assert_eq!(pins(cx), [share.clone(), work.clone()]);
        window.drag(
            window.find("place-2").bounds().center(),
            window.find(("entry", 8_u64)).bounds().center(),
            cx,
        );
        assert_eq!(pins(cx), [share.clone(), work.clone()]);
        assert!(app.requests.is_empty());
        window.click("toggle-3", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (req, branch) = app.requests.try_recv().unwrap();
    branch
        .try_send(Ok(DirectoryBatch {
            request_id: req.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(0, "세부")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let first = window.find("place-2").bounds();
        let before = gpui_kit::point(first.center().x, first.top() + px(3.));
        window.drag(window.find("place-5").bounds().center(), before, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), [work.join("세부"), share.clone(), work.clone()]);
        assert!(window.try_find("place-5").is_some());
        assert_eq!(window.find("toggle-3").expanded(), Some(true));
        assert_eq!(window.find("toggle-6").expanded(), Some(false));
        window.drag(window.find("place-3").bounds().center(), before, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), [work.clone(), work.join("세부"), share.clone()]);
        assert_eq!(window.find("toggle-3").expanded(), Some(true));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        window.right_click("place-3", cx);
        window.render_frame(cx);
        let menu = window.find("popup-menu").bounds();
        let remove = window
            .find_by_label(app.view.read(cx).locale.text(text::MENU_UNPIN))
            .bounds()
            .center();
        window.click_at("popup-menu", remove - menu.origin, cx);
        assert_eq!(pins(cx), [work.join("세부"), share.clone()]);
        assert!(app.opened.is_empty());
    })
    .unwrap();
}
