use super::*;
use drift_core::v1::{
    RestoredItems, TransferResult, TrashEntry, TrashSnapshot, delete_items::Mode, restored_items,
    transfer_result::Receipt,
};

fn restored_ids(ids: &[u8]) -> Option<Receipt> {
    Some(Receipt::Restored(RestoredItems {
        items: ids
            .iter()
            .map(|id| restored_items::Item {
                id: vec![*id],
                current: None,
            })
            .collect(),
    }))
}

fn take_restore(app: &Fixture, ids: &[u8]) -> async_channel::Sender<TransferResult> {
    let (Transfer::Restore(request), reply) = app.transfers.try_recv().unwrap() else {
        panic!("expected a restore")
    };
    assert_eq!(
        request.ids,
        ids.iter().map(|&id| vec![id]).collect::<Vec<_>>()
    );
    assert!(app.transfers.is_empty());
    reply
}

#[gpui_kit::test]
fn trash_tab_and_navigation_survive_restart_without_a_filesystem_path(cx: &mut TestAppContext) {
    use crate::{shortcuts::Store, theme::SystemAppearance};
    use gpui_kit::WindowAppearance;
    let dir = tempfile::tempdir().unwrap();
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    let app = open_with_store(cx, &[LOCAL], store());
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click_with_options(
            "place-trash",
            ClickOptions::new().with_button(MouseButton::Middle),
            cx,
        );
        let view = app.view.read(cx);
        assert_eq!(view.tabs.ordered().len(), 2);
        assert!(view.tabs.active_tab().unwrap().is_trash());
        assert!(view.tree.snapshot().folders.is_empty());
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        w.press("ctrl-l", cx);
        w.input("drift://trash", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(app.view.read(cx).tabs.active_tab().unwrap().is_trash());
        app.view.update(cx, |v, _| v.flush_tabs());
    });
    let next = open_with_store(cx, &[] as &[&str], store());
    cx.run_until_parked();
    cx.update_window(next.window.into(), |_, w, cx| {
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.set_global(SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            next.view.update(cx, |v, cx| v.apply_appearance(w, cx));
            w.render_frame(cx);
            let v = next.view.read(cx);
            assert_eq!(v.tabs.ordered().len(), 2);
            assert!(v.tabs.ordered().iter().all(|tab| tab.is_trash()));
            assert!(w.try_find("place-trash").is_some());
            assert!(w.try_find("toggle-trash").is_none());
            assert!(w.try_find("trash-restore").is_some());
            assert_eq!(
                w.find(("tab", v.tabs.active_id())).label(),
                Some(v.locale.text(text::TRASH_TITLE))
            );
        }
        assert!(next.requests.is_empty());
        w.press("ctrl-2", cx);
        w.press("ctrl-h", cx);
        w.render_frame(cx);
        assert!(next.view.read(cx).is_recent());
        let history = next.view.read(cx).active();
        assert!(history.is_history() && history.trash().is_none() && history.search().is_none());
        assert!(!next.view.read(cx).tabs.active_tab().unwrap().is_trash());
        w.press("ctrl-w", cx);
        w.press("ctrl-1", cx);
        w.press("alt-left", cx);
        assert_eq!(next.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_a_selection_to_trash_recycles_one_batch_and_supports_undo(cx: &mut TestAppContext) {
    use crate::theme::{StateLayers, SystemAppearance};
    use gpui_kit::{CursorStyle, WindowAppearance};
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "a.txt"), entry(1, "b.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-a", cx);
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.set_global(SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            app.view.update(cx, |view, cx| view.apply_appearance(w, cx));
            w.render_frame(cx);
            let from = w.find(("entry-name", 0_u64)).bounds().center();
            let bin = w.find("place-trash").bounds().center();
            w.pointer_down(from, MouseButton::Left, cx);
            w.pointer_move(bin, Some(MouseButton::Left), cx);
            w.render_frame(cx);
            w.pointer_move(bin, Some(MouseButton::Left), cx);
            w.render_frame(cx);
            assert_eq!(cx.active_drag_cursor_style(), Some(CursorStyle::ClosedHand));
            assert!(app.transfers.is_empty());
            let color = StateLayers::new(mode == WindowAppearance::Dark).drop_target;
            assert!(w.painted_quads().iter().any(|q| {
                q.background.as_solid() == Some(color)
                    && q.bounds.contains(&bin.scale(w.scale_factor()))
                    && q.corner_radii.top_left > px(0.).scale(w.scale_factor())
                    && q.border_widths == Default::default()
            }));
            if mode == WindowAppearance::Light {
                w.press("escape", cx);
            }
            w.pointer_up(bin, MouseButton::Left, cx);
            assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        }
    })
    .unwrap();
    let (Transfer::Delete(delete), reply) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(delete.mode(), Mode::Recycle);
    assert_eq!(delete.items.len(), 2);
    assert_eq!(
        delete.items[0].path,
        Some(crate::platform::encode(r"C:\work\a.txt".as_ref()))
    );
    assert_eq!(
        delete.items[1].path,
        Some(crate::platform::encode(r"C:\work\b.txt".as_ref()))
    );
    assert!(app.transfers.is_empty());
    reply
        .try_send(TransferResult {
            result: Some(ActionResult::completed()),
            receipt: Receipt::recycled(vec![vec![1], vec![2]]),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| w.press("ctrl-z", cx))
        .unwrap();
    take_restore(&app, &[1, 2])
        .try_send(TransferResult {
            result: Some(ActionResult::completed()),
            receipt: restored_ids(&[1, 2]),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn trash_row_and_shortcut_gap_are_distinct_folder_drop_targets(cx: &mut TestAppContext) {
    use gpui_kit::{CursorStyle, ExternalPaths, FileDropEvent, Modifiers, MouseMoveEvent, point};
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(1, "Folder")
        }],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let from = w.find(("entry-name", 1_u64)).bounds().center();
        let bin = w.find("place-trash").bounds();
        let position = bin.center();
        w.dispatch_event(
            FileDropEvent::Entered {
                position,
                paths: ExternalPaths(vec![PathBuf::from(r"D:\other")].into()),
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
        w.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
        assert!(app.transfers.is_empty());
        for modifiers in [
            Modifiers {
                control: true,
                ..Default::default()
            },
            Modifiers {
                alt: true,
                ..Default::default()
            },
            Modifiers::default(),
        ] {
            w.render_frame(cx);
            w.pointer_down(from, MouseButton::Left, cx);
            w.pointer_move(position, Some(MouseButton::Left), cx);
            w.render_frame(cx);
            w.pointer_move(
                point(position.x, bin.bottom() + px(5.)),
                Some(MouseButton::Left),
                cx,
            );
            w.render_frame(cx);
            assert!(w.try_find("shortcut-gap").is_some());
            assert_eq!(w.find("place-trash").bounds(), bin);
            w.dispatch_event(
                MouseMoveEvent {
                    position,
                    pressed_button: Some(MouseButton::Left),
                    modifiers,
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
            assert!(w.try_find("shortcut-gap").is_none());
            if modifiers.control || modifiers.alt {
                assert_eq!(
                    cx.active_drag_cursor_style(),
                    Some(CursorStyle::OperationNotAllowed)
                );
            }
            w.dispatch_event(
                MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers,
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
            if modifiers.control || modifiers.alt {
                assert!(app.transfers.is_empty());
            }
        }
    })
    .unwrap();
    let (Transfer::Delete(delete), reply) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(delete.mode(), Mode::Recycle);
    assert_eq!(delete.items.len(), 1);
    assert_eq!(delete.items[0].kind(), ItemKind::Folder);
    reply
        .try_send(TransferResult {
            result: Some(ActionResult::failed(ActionError::TrashUnavailable)),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    assert!(app.transfers.is_empty());
    cx.update(|cx| {
        assert!(matches!(
            app.view.read(cx).feedback.notice(),
            Some(crate::feedback::Notice::Error(text::TRASH_REFUSED))
        ))
    });
}

#[gpui_kit::test]
fn dragging_a_file_scrolls_to_trash_and_updates_the_cursor_without_motion(cx: &mut TestAppContext) {
    use gpui_kit::{CursorStyle, point};
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "file.txt")]);
    cx.run_until_parked();
    let edge = cx
        .update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |v, cx| {
                for i in 0..36 {
                    v.put_shortcut(PathBuf::from(format!(r"C:\dir{i}")).as_path(), i, cx);
                }
            });
            w.render_frame(cx);
            let scroll = &app.view.read(cx).tree.layout.scroll;
            let bounds = scroll.bounds();
            let edge = point(bounds.center().x, bounds.bottom() - px(6.));
            scroll.set_offset(point(px(0.), px(36.) - scroll.max_offset().y));
            w.render_frame(cx);
            let from = w.find(("entry-name", 0_u64)).bounds().center();
            w.pointer_down(from, MouseButton::Left, cx);
            w.pointer_move(from + point(px(0.), px(12.)), Some(MouseButton::Left), cx);
            w.render_frame(cx);
            w.pointer_move(edge, Some(MouseButton::Left), cx);
            w.render_frame(cx);
            assert!(!app.view.read(cx).tree.over_trash(edge));
            edge
        })
        .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("place-trash").bounds().contains(&edge));
        assert_eq!(cx.active_drag_cursor_style(), Some(CursorStyle::ClosedHand));
        w.press("escape", cx);
        w.pointer_up(edge, MouseButton::Left, cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dropping_on_a_trash_tab_never_requests_permanent_deletion(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "file.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click_with_options(
            "place-trash",
            ClickOptions::new().with_button(MouseButton::Middle),
            cx,
        );
        let bin = app.view.read(cx).tabs.active_id();
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        let from = w.find(("entry-name", 0_u64)).bounds().center();
        let position = w.find(("tab", bin)).bounds().center();
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(position, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        w.pointer_move(position, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert!(app.view.read(cx).drag.hovered_tab().is_none());
        w.dispatch_event(
            MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: gpui_kit::Modifiers {
                    shift: true,
                    ..Default::default()
                },
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    let (Transfer::Delete(delete), reply) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(delete.mode(), Mode::Recycle);
    reply
        .try_send(TransferResult {
            result: Some(ActionResult::completed()),
            source_folders: vec![crate::platform::encode(LOCAL.as_ref())],
            receipt: Receipt::recycled(vec![vec![3]]),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL)));
    assert!(app.transfers.is_empty());
}

#[gpui_kit::test]
fn ctrl_d_and_delete_request_the_same_confirmation_for_a_shared_selection(cx: &mut TestAppContext) {
    let app = open(cx, &[r"\\server\share\docs"]);
    scan(&app, vec![entry(0, "a.txt"), entry(1, "b.txt")]);
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-a", "ctrl-l", "ctrl-d", "escape"]);
    assert!(app.transfers.is_empty());
    let request = |cx: &mut TestAppContext, key| {
        keys(&app, cx, &[key]);
        let (Transfer::Delete(request), send) = app.transfers.try_recv().unwrap() else {
            panic!("expected delete");
        };
        assert!(app.transfers.is_empty());
        send.try_send(TransferResult {
            result: Some(ActionResult::cancelled()),
            ..Default::default()
        })
        .unwrap();
        cx.run_until_parked();
        request
    };
    let delete = request(cx, "delete");
    assert_eq!(delete.items.len(), 2);
    assert_eq!(delete.mode(), Mode::ConfirmIfPermanent);
    assert_eq!(request(cx, "ctrl-d"), delete);
    assert_eq!(request(cx, "shift-delete").mode(), Mode::Permanent);
}

#[gpui_kit::test]
fn delete_and_menu_recycle_and_undo_only_the_confirmed_batch(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "a.txt"), entry(1, "b.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-a", cx);
        w.right_click(("entry-name", 0_u64), cx);
        w.render_frame(cx);
        let row = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_DELETE))
            .bounds();
        w.click_at(
            "popup-menu",
            row.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
    })
    .unwrap();
    let (Transfer::Delete(menu), send) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(menu.mode(), Mode::ConfirmIfPermanent);
    assert_eq!(menu.items.len(), 2);
    send.try_send(TransferResult {
        result: Some(ActionResult::failed(ActionError::TrashUnavailable)),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(matches!(
            app.view.read(cx).feedback.notice(),
            Some(crate::feedback::Notice::Error(text::TRASH_REFUSED))
        ));
        w.press("ctrl-z", cx);
        assert!(app.transfers.is_empty());
        w.press("delete", cx);
    })
    .unwrap();
    let (Transfer::Delete(delete), send) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(menu, delete);
    assert!(!cx.has_pending_prompt());
    send.try_send(TransferResult {
        result: Some(ActionResult::completed()),
        receipt: Receipt::recycled(vec![vec![8], vec![4]]),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-l", cx);
        w.press("ctrl-z", cx);
        assert!(app.transfers.is_empty());
        w.press("escape", cx);
        w.press("ctrl-z", cx);
        w.press("ctrl-z", cx);
    })
    .unwrap();
    take_restore(&app, &[8, 4])
        .try_send(TransferResult {
            result: Some(ActionResult::failed(ActionError::Partial)),
            receipt: restored_ids(&[4]),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| w.press("ctrl-z", cx))
        .unwrap();
    take_restore(&app, &[8])
        .try_send(TransferResult {
            result: Some(ActionResult::completed()),
            receipt: restored_ids(&[8]),
            source_folders: vec![crate::platform::encode(LOCAL.as_ref())],
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    scan(&app, vec![entry(0, "a.txt"), entry(1, "b.txt")]);
    cx.update_window(app.window.into(), |_, w, cx| w.press("ctrl-z", cx))
        .unwrap();
    assert!(app.transfers.is_empty());
}

#[gpui_kit::test]
fn trash_is_a_location_with_history_and_its_own_selection(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "keep.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| {
            view.host.trash = || {
                Box::pin(async {
                    Ok(TrashSnapshot {
                        entries: [9, 8, 2]
                            .into_iter()
                            .map(|id| TrashEntry {
                                id: vec![id],
                                original_path: Some(crate::platform::encode(
                                    r"C:\work\same.txt".as_ref(),
                                )),
                                kind: ItemKind::File.into(),
                                removed_unix_ms: Some(1_700_000_000_000 + i64::from(id)),
                                ..Default::default()
                            })
                            .collect(),
                        incomplete: false,
                    })
                })
            };
        });
        w.render_frame(cx);
        w.press("ctrl-a", cx);
        w.click_with_options(
            "new",
            ClickOptions::new().with_button(MouseButton::Right),
            cx,
        );
        w.render_frame(cx);
        assert!(w.try_find("add-trash").is_none());
        w.press("escape", cx);
        w.render_frame(cx);
        w.click("place-trash", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert!(view.page.is_none());
        assert_eq!(view.tabs.ordered().len(), 1);
        assert!(view.tabs.active_tab().unwrap().is_trash());
        assert_eq!(view.address.read(cx).value().as_ref(), "drift://trash");
        assert!(view.current_path().is_none() && view.terminal_target().is_none());
        assert!(app.requests.is_empty());
        w.press("ctrl-shift-n", cx);
        w.press("ctrl-v", cx);
        w.press("delete", cx);
        w.press("shift-delete", cx);
        assert!(app.transfers.is_empty());
        w.press("ctrl-a", cx);
        assert_eq!(app.view.read(cx).active().selection.ordinals.len(), 3);
        w.click(("trash-row", 0_usize), cx);
        w.click_with_options(
            ("trash-row", 2_usize),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                shift: true,
                ..Default::default()
            }),
            cx,
        );
        w.click_with_options(
            ("trash-row", 1_usize),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    take_restore(&app, &[9, 2])
        .try_send(TransferResult {
            result: Some(ActionResult::completed()),
            receipt: restored_ids(&[9, 2]),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(app.view.read(cx).active().selection.ordinals.is_empty());
        w.press("alt-left", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert!(app.view.read(cx).active().trash().is_none());
        w.press("alt-right", cx);
        assert!(app.view.read(cx).tabs.active_tab().unwrap().is_trash());
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.requests.try_recv().unwrap().1.is_closed());
    cx.update(|cx| assert_eq!(app.view.read(cx).active().trash().unwrap().ids.len(), 3));
}

#[gpui_kit::test]
fn trash_columns_keep_ids_across_sort_menu_and_purge_confirmation(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.simulate_window_resize(app.window.into(), size(px(1410.), px(480.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, _| {
            v.host.trash = || {
                Box::pin(async {
                    Ok(TrashSnapshot {
                        entries: [10_u8, 30, 20]
                            .into_iter()
                            .map(|n| TrashEntry {
                                id: vec![n],
                                original_path: Some(crate::platform::encode(
                                    r"C:\work\같은 이름.xlsx".as_ref(),
                                )),
                                kind: ItemKind::File.into(),
                                removed_unix_ms: Some(1_700_000_000_000 + i64::from(n) * 60_000),
                                size_bytes: Some(u64::from(n) * 1024),
                                modified_unix_ms: Some(1_690_000_000_000),
                            })
                            .collect(),
                        incomplete: false,
                    })
                })
            }
        });
        w.render_frame(cx);
        w.click("place-trash", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let locale = app.view.read(cx).locale;
        assert_eq!(
            w.find("sort-location").label(),
            Some(locale.text(text::COLUMN_ORIGINAL))
        );
        assert_eq!(
            w.find("sort-time").label(),
            Some(locale.text(text::COLUMN_REMOVED))
        );
        assert!(w.try_find("file-columns").is_none());
        for (header, value) in [
            ("item-heading", "file-name-cell"),
            ("sort-time", "event-time"),
            ("sort-size", "size"),
            ("sort-modified", "modified"),
        ] {
            assert_eq!(
                w.find(header).bounds().left(),
                w.find((value, 1_u64)).bounds().left()
            );
        }
        assert!(
            w.find(("trash-row", 1_usize)).bounds().top()
                < w.find(("trash-row", 0_usize)).bounds().top()
        );
        let handle = w.find("resize-sort-name").bounds().center();
        assert!(w.try_find("resize-sort-location").is_none());
        assert_eq!(w.find(("entry-location", 1_u64)).label(), Some(r"C:\work"));
        let next = handle + gpui_kit::point(px(23.), px(0.));
        w.pointer_down(handle, MouseButton::Left, cx);
        w.pointer_move(next, Some(MouseButton::Left), cx);
        w.pointer_up(next, MouseButton::Left, cx);
        w.render_frame(cx);
        assert_eq!(w.find("resize-sort-name").bounds().center(), next);
        w.double_click("resize-sort-name", cx);
        w.render_frame(cx);
        assert_eq!(w.find("resize-sort-name").bounds().center(), handle);
        w.click(("entry-location", 1_usize), cx);
        w.click("sort-location", cx);
        w.render_frame(cx);
        assert_eq!(w.find(("trash-row", 1_usize)).selected(), Some(true));
        w.click("sort-size", cx);
        w.render_frame(cx);
        assert!(
            w.find(("trash-row", 1_usize)).bounds().top()
                > w.find(("trash-row", 0_usize)).bounds().top()
        );
        assert_eq!(w.find(("trash-row", 1_usize)).selected(), Some(true));
        w.press("shift-up", cx);
        w.right_click(("trash-row", 1_usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).active().selection.ordinals, vec![1, 2]);
        assert!(w.find("popup-menu").visible());
        let locale = app.view.read(cx).locale;
        assert!(
            w.find_by_label(locale.text(text::FILE_DELETE_PERMANENTLY))
                .visible()
        );
        assert!(
            w.try_find_by_label(locale.text(text::HISTORY_REMOVE))
                .is_none()
        );
        assert!(app.menus.is_empty());
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("trash-row", 2_usize), cx);
        w.press("delete", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    let (Transfer::Purge(request), send) = app.transfers.try_recv().unwrap() else {
        panic!("expected captured trash ids")
    };
    assert_eq!(request.ids, vec![vec![20]]);
    send.try_send(TransferResult {
        result: Some(ActionResult::cancelled()),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.transfers.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| w.press("shift-delete", cx))
        .unwrap();
    let (Transfer::Purge(retry), _) = app.transfers.try_recv().unwrap() else {
        panic!("expected purge retry")
    };
    assert_eq!(retry, request);
}

#[gpui_kit::test]
fn redo_recycles_the_restored_identity_across_tabs_and_new_work_clears_redo(
    cx: &mut TestAppContext,
) {
    use drift_core::v1::EntryIdentity;
    let app = open(cx, &[LOCAL, r"D:\other"]);
    scan(&app, vec![entry(0, "same.txt")]);
    scan(&app, vec![entry(0, "same.txt")]);
    cx.run_until_parked();
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press(key, cx)
        })
        .unwrap();
        cx.run_until_parked();
    };
    let result = |id: u8| TransferResult {
        result: Some(ActionResult::completed()),
        receipt: Receipt::recycled(vec![vec![id]]),
        ..Default::default()
    };
    press(cx, "ctrl-1");
    press(cx, "home");
    press(cx, "delete");
    let (Transfer::Delete(batch), send) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    send.try_send(result(4)).unwrap();
    cx.run_until_parked();
    press(cx, "ctrl-2");
    press(cx, "ctrl-z");
    let mut actual = batch.items[0].clone();
    actual.expected_identity = Some(Box::new(EntryIdentity {
        folder_key: vec![1],
        entry_key: vec![2],
    }));
    let restored = |id| TransferResult {
        receipt: Some(Receipt::Restored(RestoredItems {
            items: vec![restored_items::Item {
                id: vec![id],
                current: Some(actual.clone()),
            }],
        })),
        result: Some(ActionResult::completed()),
        ..Default::default()
    };
    take_restore(&app, &[4]).try_send(restored(4)).unwrap();
    cx.run_until_parked();
    press(cx, "ctrl-l");
    press(cx, "ctrl-y");
    assert!(app.transfers.is_empty());
    press(cx, "escape");
    for (id, key) in [(5, "ctrl-y"), (6, "ctrl-shift-z")] {
        press(cx, key);
        let (Transfer::Delete(redo), send) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(redo.mode(), Mode::Recycle);
        assert_eq!(redo.items, [actual.clone()]);
        send.try_send(result(id)).unwrap();
        cx.run_until_parked();
        press(cx, "ctrl-z");
        take_restore(&app, &[id]).try_send(restored(id)).unwrap();
        cx.run_until_parked();
    }
    press(cx, "home");
    press(cx, "delete");
    let (Transfer::Delete(_), send) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    send.try_send(result(9)).unwrap();
    cx.run_until_parked();
    press(cx, "ctrl-y");
    assert!(app.transfers.is_empty());
}

#[gpui_kit::test]
fn deletion_leaves_confirmation_to_the_shell_and_skips_editors_and_roots(cx: &mut TestAppContext) {
    let identity = drift_core::v1::EntryIdentity {
        folder_key: vec![1],
        entry_key: vec![2],
    };
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            complete: true,
            entries: vec![
                DirectoryEntry {
                    identity: Some(identity.clone()),
                    ..entry(1, "a.txt")
                },
                entry(2, "b.txt"),
            ],
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("delete", cx);
        w.press("shift-delete", cx);
        w.click(("entry-name", 1_u64), cx);
        w.press("ctrl-l", cx);
        w.press("delete", cx);
        w.press("shift-delete", cx);
        w.press("escape", cx);
        w.render_frame(cx);
        w.dispatch_event(
            gpui_kit::KeyDownEvent {
                keystroke: gpui_kit::Keystroke::parse("delete").unwrap(),
                is_held: true,
                prefer_character_input: false,
            }
            .to_platform_input(),
            cx,
        );
        assert!(app.transfers.is_empty() && app.copied.borrow().is_empty());
    })
    .unwrap();
    assert!(!cx.has_pending_prompt());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-a", cx);
        w.press("shift-delete", cx);
        w.press("shift-delete", cx);
    })
    .unwrap();
    let take_permanent_delete = |cx: &mut TestAppContext| {
        assert!(!cx.has_pending_prompt());
        let (Transfer::Delete(delete), send) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        assert!(app.transfers.is_empty());
        assert_eq!(delete.mode(), Mode::Permanent);
        let original = PathBuf::from(LOCAL);
        let mut targets =
            ["a.txt", "b.txt"].map(|name| filesystem::item_target(&original.join(name), false));
        targets[0].expected_identity = Some(Box::new(identity.clone()));
        assert_eq!(delete.items, targets);
        send
    };
    take_permanent_delete(cx)
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt() && app.transfers.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click_with_options(
            ("entry-name", 2_u64),
            ClickOptions::new()
                .with_button(MouseButton::Right)
                .with_modifiers(gpui_kit::Modifiers {
                    shift: true,
                    ..Default::default()
                }),
            cx,
        );
        w.render_frame(cx);
        let row = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_DELETE_PERMANENTLY))
            .bounds();
        w.click_at(
            "popup-menu",
            row.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
        // Selection can change while the Shell is confirming the original batch.
        app.view
            .update(cx, |view, _| view.tabs.active_mut().clear_selection());
    })
    .unwrap();
    take_permanent_delete(cx)
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            source_folders: vec![crate::platform::encode(LOCAL.as_ref())],
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    let (refresh, _reply) = app.requests.try_recv().unwrap();
    assert_eq!(refresh.location, request.location);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("place-1", cx);
        w.press("delete", cx);
        w.press("shift-delete", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    assert!(!cx.has_pending_prompt());
}
