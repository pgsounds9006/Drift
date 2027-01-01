use super::*;

#[gpui_kit::test]
fn cut_feedback_follows_paths_and_does_not_stack_with_hidden(cx: &mut TestAppContext) {
    use drift_core::v1::CutItems;
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    let mut hidden = entry(1, "B.txt");
    hidden.hidden = true;
    tx.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![entry(0, "A.txt"), hidden, entry(2, "C.txt")],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("entry-name", 0_u64), cx);
        let before = window.find(("entry-name", 0_u64)).bounds();
        let opacity = |cx: &gpui_kit::App| {
            let view = app.view.read(cx);
            view.active()
                .rows
                .iter()
                .map(|row| view.icon_opacity(&view.path().join(&row.name), row.hidden))
                .collect::<Vec<_>>()
        };
        assert_eq!(opacity(cx), [1., 0.5, 1.]);
        window.press("ctrl-x", cx);
        let request = app.commands.try_recv().unwrap();
        assert_eq!(request.operation(), Operation::Cut);
        assert_eq!(request.items.len(), 1);
        assert_eq!(
            request.items[0].path,
            Some(crate::platform::encode(
                PathBuf::from(LOCAL).join("A.txt").as_os_str()
            ))
        );
        assert_eq!(opacity(cx), [1., 0.5, 1.]);
        let keys = [r"c:\work\A.txt", r"C:\work\B.txt", r"C:\other\C.txt"]
            .map(|path| crate::platform::path_key(path.as_ref()))
            .into();
        app.view
            .update(cx, |view, cx| view.replace_cut_items(CutItems { keys }, cx));
        window.render_frame(cx);
        assert_eq!(opacity(cx), [0.5, 0.5, 1.]);
        assert_eq!(window.find(("entry-name", 0_u64)).bounds(), before);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
        app.view.update(cx, |view, cx| {
            view.replace_cut_items(CutItems::default(), cx)
        });
        assert_eq!(opacity(cx), [1., 0.5, 1.]);
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn clipboard_keys_follow_focus_and_empty_cut_preserves_the_clipboard(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-x", cx);
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty());
        w.press("ctrl-c", cx);
        assert_eq!(*app.copied.borrow(), [PathBuf::from(LOCAL)]);
        app.copied.borrow_mut().clear();

        w.click("place-1", cx);
        w.press("ctrl-c", cx);
        let folder = app.commands.try_recv().unwrap();
        assert_eq!(folder.operation(), Operation::Copy);
        assert_eq!(folder.items[0].kind(), ItemKind::Folder);
        assert_eq!(
            folder.items[0].path,
            Some(crate::platform::encode(LOCAL.as_ref()))
        );

        w.press("ctrl-l", cx);
        w.input("편집 중", cx);
        w.press("ctrl-a", cx);
        w.press("ctrl-c", cx);
        w.press("ctrl-x", cx);
        assert!(app.view.read(cx).address.read(cx).value().is_empty());
        w.press("ctrl-v", cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            "편집 중"
        );
        assert!(
            app.commands.is_empty() && app.copied.borrow().is_empty() && app.transfers.is_empty()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn review_settings_preserve_the_tree_paste_destination(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let listing = vec![
        entry(0, "item.txt"),
        DirectoryEntry {
            directory: true,
            ..entry(1, "child")
        },
    ];
    scan(&app, listing.clone());
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("place-1", cx);
        w.render_frame(cx);
        w.press("right", cx);
    })
    .unwrap();
    scan(&app, listing.clone());
    scan(&app, listing);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("down", cx);
        w.render_frame(cx);
        w.press("ctrl-v", cx);
        let (before, _reply) = app.transfers.try_recv().unwrap();
        assert_eq!(
            before,
            paste_request(PathBuf::from(LOCAL).join("child"), None)
        );
        w.press("ctrl-,", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        w.press("ctrl-v", cx);
        let (after, _reply2) = app.transfers.try_recv().unwrap();
        assert_eq!(after, before);
    })
    .unwrap();
}

#[gpui_kit::test]
fn queued_paste_requires_a_revision_from_this_publication(cx: &mut TestAppContext) {
    use drift_core::v1::{ClipboardWrite, clipboard_write::Outcome};
    use prost::Message;
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "item.txt")]);
    cx.run_until_parked();
    keys(&app, cx, &["home"]);
    for write in [
        ClipboardWrite::published(None),
        ClipboardWrite::cancelled(),
        ClipboardWrite::failed(ActionError::Io),
        ClipboardWrite::default(),
        ClipboardWrite {
            outcome: Some(Outcome::Published(0)),
        },
    ] {
        let (tx, rx) = async_channel::bounded(1);
        cx.update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |view, _| {
                view.host.item_command = Box::new(move |_| Ok(rx.clone()));
            });
            w.render_frame(cx);
            w.press("ctrl-c", cx);
            w.press("ctrl-v", cx);
            assert!(app.transfers.is_empty());
        })
        .unwrap();
        tx.try_send(ClipboardWrite::decode(write.encode_to_vec().as_slice()).unwrap())
            .unwrap();
        cx.run_until_parked();
        assert!(tx.is_empty());
        assert!(app.transfers.is_empty());
    }

    // A newer publication must never inherit the destination of an older one.
    let (old, first) = async_channel::bounded(1);
    let (new, second) = async_channel::bounded(1);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| {
            view.host.item_command = Box::new(move |_| Ok(first.clone()));
        });
        w.press("ctrl-x", cx);
        w.press("ctrl-v", cx);
        app.view.update(cx, |view, _| {
            view.host.item_command = Box::new(move |_| Ok(second.clone()));
        });
        w.press("ctrl-c", cx);
    })
    .unwrap();
    let _ = old.try_send(ClipboardWrite::published(Some(41)));
    new.try_send(ClipboardWrite::published(Some(42))).unwrap();
    cx.run_until_parked();
    assert!(new.is_empty());
    assert!(app.transfers.is_empty());
}

#[gpui_kit::test]
fn paste_waits_for_cut_and_refreshes_both_folders_without_following_focus(cx: &mut TestAppContext) {
    let source = r"C:\source";
    let unrelated = r"D:\other";
    let app = open(cx, &[source, unrelated, LOCAL]);
    for _ in 0..3 {
        let (request, send) = app.requests.try_recv().unwrap();
        send.try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(5, "sub")
            }],
            complete: true,
        }))
        .unwrap();
    }
    cx.run_until_parked();
    let (tx, rx) = async_channel::bounded(1);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| {
            view.host.item_command = Box::new(move |command| {
                assert_eq!(
                    command.items,
                    [filesystem::item_target(
                        &PathBuf::from(source).join("sub"),
                        true
                    )]
                );
                Ok(rx.clone())
            })
        });
        w.render_frame(cx);
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        w.click(("entry-name", 5_u64), cx);
        w.press("ctrl-x", cx);
        w.press("ctrl-3", cx);
        w.render_frame(cx);
        w.click(("entry-name", 5_u64), cx);
        w.press("ctrl-v", cx);
        w.press("ctrl-2", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    tx.try_send(drift_core::v1::ClipboardWrite::published(Some(42)))
        .unwrap();
    cx.run_until_parked();
    let (request, send) = app.transfers.try_recv().unwrap();
    assert_eq!(request, paste_request(LOCAL, Some(42)));
    send.try_send(drift_core::v1::TransferResult {
        result: Some(ActionResult::cancelled()),
        source_folders: vec![crate::platform::encode(source.as_ref())],
        effect: drift_core::v1::drop_items::Effect::Move.into(),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    for expected in [source, LOCAL] {
        let (request, _reply) = app.requests.try_recv().unwrap();
        assert_eq!(
            request.location,
            Some(filesystem::location(expected.as_ref()))
        );
    }
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(unrelated));
        w.right_click(("entry-name", 5_u64), cx);
        w.render_frame(cx);
        let paste = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_PASTE))
            .bounds();
        w.click_at(
            "popup-menu",
            paste.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
        let (request, _) = app.transfers.try_recv().unwrap();
        assert_eq!(
            request,
            paste_request(PathBuf::from(unrelated).join("sub"), None)
        );
        w.render_frame(cx);
        w.click("place-1", cx);
        w.press("shift-insert", cx);
        let (request, _) = app.transfers.try_recv().unwrap();
        assert_eq!(request, paste_request(LOCAL, None));
        app.view
            .update(cx, |view, _| view.host.can_paste = || false);
        w.press("ctrl-v", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    cx.run_until_parked();
}
