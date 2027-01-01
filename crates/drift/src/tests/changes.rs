use super::*;
use crate::platform;
use drift_core::v1::{DirectoryChange, DirectoryChangeBatch, directory_change::Change};

fn apply(app: &Fixture, cx: &mut TestAppContext, events: Vec<Change>) {
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.update_directory(
                platform::path_key(LOCAL.as_ref()),
                Some(
                    &events
                        .into_iter()
                        .map(|change| DirectoryChange {
                            change: Some(change),
                        })
                        .collect::<Vec<_>>(),
                ),
                cx,
            );
        })
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn pickup_follows_the_pressed_name_through_reordering_but_never_replacement(
    cx: &mut TestAppContext,
) {
    let name = "b long file name to drag.txt";
    for removed in [false, true] {
        let app = open(cx, &[LOCAL]);
        scan(
            &app,
            vec![
                entry(0, name),
                entry(1, "c.txt"),
                DirectoryEntry {
                    directory: true,
                    ..entry(2, "folder")
                },
            ],
        );
        cx.run_until_parked();
        let at = cx
            .update_window(app.window.into(), |_, w, cx| {
                app.view.update(cx, |v, cx| {
                    v.change_settings(|s| s.drag_extra_width = Some(32), cx)
                });
                w.render_frame(cx);
                let label = w.find(("file-name-text", 0_u64)).bounds();
                let other = w.find(("entry", 1_u64)).bounds();
                let at = gpui_kit::point(label.right() - px(4.), other.center().y);
                w.click(("entry-name", 1_u64), cx);
                w.pointer_down(at, MouseButton::Left, cx);
                at
            })
            .unwrap();
        let mut changes = vec![Change::Inserted(entry(3, "a.txt"))];
        if removed {
            changes.push(Change::Removed(platform::encode(name.as_ref())));
            changes.push(Change::Inserted(entry(4, name)));
        }
        apply(&app, cx, changes);
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let to = w.find(("entry", 2_u64)).bounds().center();
            w.pointer_move(
                at + gpui_kit::point(px(8.), px(0.)),
                Some(MouseButton::Left),
                cx,
            );
            w.render_frame(cx);
            assert_eq!(
                app.view.read(cx).active().selection.single(),
                Some(if removed { 1 } else { 0 })
            );
            if removed {
                assert!(w.try_find("carried-entries").is_none());
            }
            w.pointer_move(to, Some(MouseButton::Left), cx);
            w.pointer_up(to, MouseButton::Left, cx);
            if removed {
                assert!(app.transfers.is_empty());
            } else {
                let drop =
                    super::transfer::complete_drop(&app, drift_core::v1::drop_items::Effect::Move);
                assert_eq!(
                    drop.items[0].path,
                    Some(platform::encode(
                        PathBuf::from(LOCAL).join(name).as_os_str()
                    ))
                );
            }
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn created_folder_stays_editable_when_its_watch_event_arrives_late(cx: &mut TestAppContext) {
    for (replaced, clear_selection) in [(false, false), (true, false), (true, true)] {
        let app = open(cx, &[LOCAL]);
        scan(&app, vec![]);
        cx.run_until_parked();
        keys(&app, cx, &["ctrl-shift-n"]);
        let (Transfer::CreateFolder(request), reply) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        let name = format!("{} (2)", request.name);
        let mut folder = DirectoryEntry {
            directory: true,
            identity: Some(drift_core::v1::EntryIdentity {
                folder_key: vec![1],
                entry_key: vec![2],
            }),
            ..entry(7, &name)
        };
        let mut target = filesystem::item_target(&PathBuf::from(LOCAL).join(&name), true);
        target.expected_identity = folder.identity.clone().map(Box::new);
        reply
            .try_send(drift_core::v1::TransferResult::created(
                target.clone(),
                Some(folder.clone()),
            ))
            .unwrap();
        cx.run_until_parked();
        assert!(app.requests.is_empty(), "no enumeration before editing");
        cx.update_window(app.window.into(), |_, w, cx| {
            assert!(app.view.read(cx).rename.edit().is_some());
            w.render_frame(cx);
            let edit = app.view.read(cx).rename.edit().unwrap();
            assert_eq!(edit.input.read(cx).selected_range(), 0..name.len());
            w.input("보고", cx);
            if clear_selection {
                // The editor still owns the original row when the selection changes
                // before a watcher delivers its replacement.
                app.view
                    .update(cx, |view, _| view.tabs.active_mut().clear_selection());
                assert!(app.view.read(cx).rename.edit().is_some());
            }
        })
        .unwrap();
        folder.ordinal = 0;
        if replaced {
            folder.identity.as_mut().unwrap().entry_key = vec![3];
        }
        apply(&app, cx, vec![Change::Inserted(folder)]);
        if replaced {
            cx.update(|cx| {
                let view = app.view.read(cx);
                assert!(
                    view.rename.edit().is_none() && view.active().selection.ordinals.is_empty()
                );
                assert!(app.transfers.is_empty());
            });
            continue;
        }
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(
                app.view.read(cx).rename.edit().is_some(),
                "late notification dismissed the editor"
            );
            w.input("서", cx);
            w.press("enter", cx);
        })
        .unwrap();
        let (Transfer::Rename(edit), done) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(edit.name, "보고서");
        assert_eq!(edit.item, Some(target));
        done.try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            ..Default::default()
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn f2_rename_keeps_the_extension_and_follows_the_new_row(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "한글.초안.txt"), entry(2, "other.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 1_u64), cx);
        w.press("f2", cx);
        w.render_frame(cx);
        let edit = app.view.read(cx).rename.edit().unwrap();
        assert_eq!(edit.input.read(cx).selected_range(), 0.."한글.초안".len());
        w.input("새이름", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (Transfer::Rename(rename), finish) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(rename.name, "새이름.txt");
    assert_eq!(
        rename.item,
        Some(filesystem::item_target(
            &PathBuf::from(LOCAL).join("한글.초안.txt"),
            false
        ))
    );
    finish
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    apply(
        &app,
        cx,
        vec![
            Change::Removed(platform::encode("한글.초안.txt".as_ref())),
            Change::Inserted(entry(4, "새이름.txt")),
        ],
    );
    cx.update(|cx| {
        let listing = app.view.read(cx).active();
        assert!(
            listing
                .rows
                .iter()
                .any(|r| r.name == "새이름.txt" && listing.selection.single() == Some(r.ordinal))
        );
    });
}

#[gpui_kit::test]
fn rename_ignores_multiple_targets_and_respects_escape_and_extension_cancel(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "a.txt"), entry(2, "b.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-a", cx);
        w.press("f2", cx);
        assert!(app.view.read(cx).rename.edit().is_none());
        w.click(("entry-name", 1_u64), cx);
        w.press("f2", cx);
        w.render_frame(cx);
        w.press("delete", cx);
        w.press("escape", cx);
        assert!(app.view.read(cx).rename.edit().is_none());
        assert!(app.transfers.is_empty());
        w.press("f2", cx);
        w.render_frame(cx);
        w.press("ctrl-a", cx);
        w.input("unsafe/name", cx);
        w.press("enter", cx);
        assert!(app.view.read(cx).rename.edit().is_some());
        w.press("ctrl-a", cx);
        w.input("b.md", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.transfers.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.find("confirm-action");
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("confirm-action").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.transfers.is_empty());
}

#[gpui_kit::test]
fn rename_from_context_menu_and_tree_selects_a_whole_folder_name(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let folder = DirectoryEntry {
        directory: true,
        identity: Some(drift_core::v1::EntryIdentity {
            folder_key: vec![1],
            entry_key: vec![2],
        }),
        ..entry(4, "설계.v1")
    };
    let expected = folder.identity.clone();
    scan(&app, vec![folder]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click_with_options(
            ("entry-name", 4_u64),
            ClickOptions::new().with_button(MouseButton::Right),
            cx,
        );
        w.render_frame(cx);
        let row = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_RENAME))
            .bounds();
        w.click_at(
            "popup-menu",
            row.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
        w.render_frame(cx);
        let edit = app.view.read(cx).rename.edit().unwrap();
        assert_eq!(edit.input.read(cx).selected_range(), 0.."설계.v1".len());
        w.press("escape", cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let child = PathBuf::from(LOCAL).join("설계.v1");
        let id = app
            .view
            .read(cx)
            .tree
            .paths
            .iter()
            .find(|(_, path)| **path == child)
            .unwrap()
            .0
            .clone();
        w.click(gpui_kit::SharedString::from(format!("place-{id}")), cx);
        w.render_frame(cx);
        w.press("f2", cx);
        w.render_frame(cx);
        let edit = app.view.read(cx).rename.edit().unwrap();
        assert_eq!(
            app.view.read(cx).rename.tree_input(&child, &id),
            Some(&edit.input)
        );
        assert_eq!(edit.input.read(cx).selected_range(), 0.."설계.v1".len());
        w.input("설계.v2", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    let (Transfer::Rename(edit), reply) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(edit.name, "설계.v2");
    assert_eq!(
        edit.item.unwrap().expected_identity.as_deref(),
        expected.as_ref()
    );
    reply
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            app.view.read(cx).path(),
            PathBuf::from(LOCAL).join("설계.v2")
        )
    });
}

#[gpui_kit::test]
fn a_new_row_can_move_under_a_held_pointer_without_taking_the_click(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(3, "b.txt"), entry(7, "c.txt")]);
    cx.run_until_parked();
    let at = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click(("entry-name", 7_u64), cx);
            let position = w.find(("entry-name", 3_u64)).bounds().center();
            w.simulate_mouse_move(position, cx);
            w.dispatch_event(
                MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            position
        })
        .unwrap();

    apply(
        &app,
        cx,
        vec![Change::Inserted(entry(3, "[공지] 한글.txt"))],
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find(("entry", 8_u64)).bounds().contains(&at));
        w.dispatch_event(
            MouseUpEvent {
                position: at,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.active().rows[0].label.as_ref(), "[공지] 한글.txt");
        assert_eq!(view.active().selection.single(), Some(7));
        assert_eq!(
            view.tabs
                .active_tab()
                .unwrap()
                .snapshot()
                .unwrap()
                .entry_count,
            3
        );
        assert!(app.requests.is_empty() && app.opened.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn hidden_system_items_leave_the_snapshot_and_cannot_inherit_selection(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let hidden = |id, name: &str, system_managed| DirectoryEntry {
        hidden: true,
        system_managed,
        ..entry(id, name)
    };
    scan(
        &app,
        vec![
            hidden(0, "desktop.ini", false),
            hidden(1, "other.ini", true),
        ],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).active().rows.len(), 1);
        w.click(("entry-name", 0_u64), cx);
        w.press("ctrl-f", cx);
        w.render_frame(cx);
        w.input("ini", cx);
    })
    .unwrap();
    cx.run_until_parked();
    apply(
        &app,
        cx,
        vec![
            Change::Modified(hidden(0, "desktop.ini", true)),
            Change::Inserted(hidden(2, "new.ini", true)),
        ],
    );
    cx.update(|cx| {
        let list = app.view.read(cx).active();
        assert!(list.unfiltered_rows().is_empty() && list.rows.is_empty());
        assert!(list.selection.ordinals.is_empty());
    });
    apply(
        &app,
        cx,
        vec![Change::Modified(hidden(0, "desktop.ini", false))],
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        let list = app.view.read(cx).active();
        assert_eq!(list.rows.len(), 1);
        assert!(list.rows[0].hidden);
        assert_ne!(list.rows[0].ordinal, 0);
        assert!(list.selection.ordinals.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn edits_keep_selection_but_replacements_retire_it_even_after_filter_exit(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![entry(4, "[A].txt"), entry(7, "[B].txt"), entry(8, "extra")],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 4_u64), cx);
        w.press("ctrl-f", cx);
        w.render_frame(cx);
        w.input("[", cx);
    })
    .unwrap();
    cx.run_until_parked();
    apply(
        &app,
        cx,
        vec![Change::Modified(DirectoryEntry {
            size_bytes: Some(9),
            ..entry(0, "[A].txt")
        })],
    );
    cx.update(|cx| {
        let list = app.view.read(cx).active();
        assert_eq!(list.selection.single(), Some(4));
        let locale = app.view.read(cx).locale;
        assert_eq!(
            list.rows[0].display(locale, false).1.as_ref(),
            text::file_size(locale, "b", "9")
        );
    });
    apply(
        &app,
        cx,
        vec![
            Change::Removed(platform::encode("[A].txt".as_ref())),
            Change::Inserted(entry(4, "[A].txt")),
            Change::Modified(entry(4, "[A].txt")),
            Change::Removed(platform::encode("extra".as_ref())),
        ],
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let list = app.view.read(cx).active();
        assert!(list.selection.ordinals.is_empty());
        assert_eq!(list.rows[0].ordinal, 9);
        w.press("escape", cx);
        w.render_frame(cx);
        w.press("ctrl-c", cx);
        let list = app.view.read(cx).active();
        assert!(list.selection.ordinals.is_empty());
        assert_eq!(list.rows.len(), 2);
        assert!(app.commands.is_empty() && app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn changes_during_a_scan_are_reconciled_and_overflow_requests_one_rescan(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    apply(&app, cx, vec![Change::Inserted(entry(0, "[new]"))]);
    scan(&app, vec![entry(0, "old")]);
    cx.run_until_parked();
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert_eq!(view.active().rows.len(), 2);
        assert_eq!(view.active().rows[0].ordinal, 1);
        app.view.update(cx, |view, cx| {
            view.update_directory(
                platform::path_key(LOCAL.as_ref()),
                DirectoryChangeBatch::observed(1, None).changes(),
                cx,
            );
        });
    });
    scan(&app, vec![entry(0, "final")]);
    cx.run_until_parked();
    cx.update(|cx| {
        let list = app.view.read(cx).active();
        assert_eq!(list.rows.len(), 1);
        assert_eq!(list.rows[0].label.as_ref(), "final");
        assert!(app.requests.is_empty());
    });
}

#[gpui_kit::test]
fn a_background_tab_reconciles_once_on_activation(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL, LOCAL]);
    scan(&app, vec![]);
    scan(&app, vec![]);
    cx.run_until_parked();
    for name in ["a", "b"] {
        apply(&app, cx, vec![Change::Inserted(entry(0, name))]);
    }
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).active().rows.len(), 2);
        w.press("ctrl-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    scan(&app, vec![entry(0, "a"), entry(1, "b")]);
    cx.run_until_parked();
    assert!(app.requests.is_empty());
    cx.update(|cx| assert_eq!(app.view.read(cx).active().rows.len(), 2));
}

#[gpui_kit::test]
fn watcher_before_delete_reply_keeps_the_neighbor_but_never_a_replacement(cx: &mut TestAppContext) {
    for replaced in [false, true] {
        let app = open(cx, &[LOCAL]);
        scan(&app, vec![entry(8, "a"), entry(1, "b"), entry(5, "c")]);
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click(("entry-name", 1_u64), cx);
            w.press("delete", cx);
        })
        .unwrap();
        let (Transfer::Delete(_), reply) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        let mut events = vec![Change::Removed(platform::encode("b".as_ref()))];
        if replaced {
            events.push(Change::Removed(platform::encode("c".as_ref())));
            events.push(Change::Inserted(entry(5, "c")));
        }
        apply(&app, cx, events);
        reply
            .try_send(drift_core::v1::TransferResult {
                result: Some(ActionResult::completed()),
                ..Default::default()
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(
                app.view.read(cx).active().selection.single(),
                (!replaced).then_some(5)
            )
        });
    }
}

#[gpui_kit::test]
fn a_drag_keeps_its_original_path_while_rows_move(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "b.txt")]);
    cx.run_until_parked();
    let motion = |position| {
        gpui_kit::MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        }
        .to_platform_input()
    };
    let from = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let position = w.find(("entry-name", 0_u64)).bounds().center();
            w.simulate_mouse_move(position, cx);
            w.dispatch_event(
                MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
            w.dispatch_event(motion(position + gpui_kit::point(px(0.), px(12.))), cx);
            w.render_frame(cx);
            assert!(cx.has_active_drag());
            position
        })
        .unwrap();
    apply(&app, cx, vec![Change::Inserted(entry(0, "a.txt"))]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find(("entry", 1_u64)).bounds().contains(&from));
        w.dispatch_event(motion(gpui_kit::point(px(-4.), from.y)), cx);
        assert_eq!(
            cx.global::<OfferedFiles>().0.entries(),
            &[(PathBuf::from(LOCAL).join("b.txt"), false)]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_branch_only_reloads_when_its_direct_folders_change(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let folder = DirectoryEntry {
        directory: true,
        ..entry(1, "child")
    };
    scan(&app, vec![entry(0, "file"), folder]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.hover("place-1", cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.requests.is_empty(), "reuse the unfiltered tab listing");
    apply(
        &app,
        cx,
        vec![Change::Removed(platform::encode("file".as_ref()))],
    );
    assert!(app.requests.is_empty());
    apply(
        &app,
        cx,
        vec![Change::Removed(platform::encode("child".as_ref()))],
    );
    scan(&app, vec![]);
    cx.run_until_parked();
    assert!(app.requests.is_empty());
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert!(view.active().rows.is_empty());
        assert_eq!(view.tree.paths.len(), 1);
        assert!(!view.tree.state.read(cx).entry(0).unwrap().is_folder());
    });
    apply(
        &app,
        cx,
        vec![Change::Inserted(DirectoryEntry {
            directory: true,
            ..entry(0, "new")
        })],
    );
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert!(view.tree.state.read(cx).entry(0).unwrap().is_folder());
        assert!(app.requests.is_empty());
    });
}
