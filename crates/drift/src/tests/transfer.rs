use super::*;
use drift_core::v1::drop_items::Effect;
use gpui_kit::{CursorStyle, Modifiers, MouseMoveEvent, component::ActiveTheme, point};

pub(super) fn complete_drop(app: &Fixture, expected: Effect) -> drift_core::v1::DropItems {
    let (Transfer::InternalDrop(drop), reply) = app.transfers.try_recv().unwrap() else {
        panic!("expected an internal drop")
    };
    assert_eq!(drop.effect(), expected);
    reply
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            source_folders: if expected == Effect::Move {
                vec![crate::platform::encode(LOCAL.as_ref())]
            } else {
                vec![]
            },
            effect: expected.into(),
            ..Default::default()
        })
        .unwrap();
    drop
}

#[gpui_kit::test]
fn custom_drag_area_separates_pickup_from_range_selection_but_keeps_row_clicks(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![
            entry(0, "a.txt"),
            entry(1, "b.txt"),
            DirectoryEntry {
                directory: true,
                ..entry(2, "Folder")
            },
        ],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/files", cx);
        w.render_frame(cx);
        assert_eq!(w.find("drift://settings/files").selected(), Some(true));
        assert!(w.try_find("drag-extra-width").is_none());
        w.click("drag-custom", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.values.drag_extra_width, Some(32));
    })
    .unwrap();
    // Slider changes are committed on release. The last click falls near
    // 37px, between two steps, and should pick the nearer one.
    for (fraction, expected) in [(0.99, 64), (0.01, 0), (0.58, 36)] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let slider = w.find("drag-extra-width").bounds().size;
            w.click_at(
                "drag-extra-width",
                point(slider.width * fraction, slider.height * 0.5),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            app.view
                .read_with(cx, |view, _| view.settings.values.drag_extra_width),
            Some(expected)
        );
    }
    cx.update_window(app.window.into(), |_, w, cx| {
        let width = app.view.read(cx).settings.values.drag_extra_width.unwrap();
        w.press("escape", cx);
        w.render_frame(cx);
        let name = w.find(("file-name-text", 0_u64)).bounds();
        let boundary = name.right() + px(width as f32);
        let outside = point(boundary + px(3.), name.center().y);
        let second = w.find(("entry", 1_u64)).bounds();
        assert!(w.find(("entry", 0_u64)).bounds().contains(&outside));
        w.pointer_down(outside, MouseButton::Left, cx);
        w.pointer_up(outside, MouseButton::Left, cx);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
        w.drag(outside, point(outside.x, second.center().y), cx);
        assert_eq!(app.view.read(cx).active().selection.ordinals, vec![0, 1]);
        assert!(app.transfers.is_empty());
        w.render_frame(cx);
        let folder = w.find(("entry", 2_u64)).bounds();
        let target = point(folder.right() - px(4.), folder.center().y);
        w.drag(point(boundary - px(3.), outside.y), target, cx);
        assert_eq!(complete_drop(&app, Effect::Move).items.len(), 2);
        w.click("settings", cx);
        w.click("drift://settings/files", cx);
        w.click("drag-columns", cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.values.drag_extra_width, None);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn nearby_omissions_expand_together_without_redirecting_drag(cx: &mut TestAppContext) {
    use gpui_kit::WindowAppearance;

    const POINTED: &str = "09_설계통합 기능.md";
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![
            entry(6, &format!("06_{}.md", "관리 시스템 ".repeat(10))),
            entry(7, &format!("07_{}.md", "관리 시스템 ".repeat(10))),
            entry(8, &format!("08_{}.md", "관리 시스템 ".repeat(10))),
            entry(9, POINTED),
            DirectoryEntry {
                directory: true,
                ..entry(10, "Folder")
            },
        ],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        for (extra, mode) in [(0, WindowAppearance::Light), (64, WindowAppearance::Dark)] {
            cx.set_global(crate::theme::SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            app.view.update(cx, |view, cx| {
                view.change_settings(
                    |prefs| {
                        prefs.drag_extra_width = Some(extra);
                        prefs.ui_scale = Some(90);
                        prefs.file_columns.get_or_insert_default().name_width = Some(190);
                    },
                    cx,
                );
                view.apply_appearance(w, cx);
            });
            w.render_frame(cx);
            w.click(("entry-name", 8_u64), cx);
            w.render_frame(cx);
            let marker = w.find(("file-name-omission", 8_u64)).bounds().center();
            let row = w.find(("entry", 9_u64)).bounds();
            let inside = point(marker.x, row.center().y);
            assert!(w.find(("file-name-text", 9_u64)).bounds().contains(&inside));
            assert!(w.try_find(("file-name-omission", 9_u64)).is_none());
            w.pointer_move(point(row.left() + px(5.), inside.y), None, cx);
            w.render_frame(cx);
            assert!(w.try_find(("expanded-file-name", 8_u64)).is_none());
            w.pointer_move(inside, None, cx);
            w.render_frame(cx);
            assert!(w.try_find(("expanded-file-name", 6_u64)).is_none());
            // Both names extend over value cells. Check the overlay itself,
            // not the full-width selection or the background underneath it.
            for (ordinal, fill) in [(7_u64, cx.theme().background), (8, cx.theme().selection)] {
                let expanded = w.find(("expanded-file-name", ordinal));
                assert!(expanded.visible());
                let bounds = expanded.bounds();
                let scale = w.scale_factor();
                assert!(
                    w.painted_quads().iter().any(|q| {
                        q.bounds.left() == bounds.left().scale(scale)
                            && q.bounds.contains(&bounds.center().scale(scale))
                            && q.background.as_solid() == Some(fill)
                    }),
                    "expanded name {ordinal} in {mode:?}"
                );
            }
            assert_eq!(w.find(("entry", 9_u64)).bounds(), row);
            assert_eq!(app.view.read(cx).active().selection.single(), Some(8));
            let target = w.find(("entry", 10_u64)).bounds().center();
            w.pointer_down(inside, MouseButton::Left, cx);
            w.pointer_move(inside + point(px(10.), px(0.)), Some(MouseButton::Left), cx);
            w.render_frame(cx);
            assert_eq!(w.find(("entry", 8_u64)).selected(), Some(false));
            assert_eq!(w.find(("entry", 9_u64)).selected(), Some(true));
            assert_eq!(w.find("carried-entries").label(), Some(POINTED));
            w.pointer_move(target, Some(MouseButton::Left), cx);
            w.pointer_up(target, MouseButton::Left, cx);
            let drop = complete_drop(&app, Effect::Move);
            assert_eq!(drop.items.len(), 1);
            assert_eq!(
                drop.items[0].path,
                Some(crate::platform::encode(
                    PathBuf::from(LOCAL).join(POINTED).as_os_str()
                ))
            );
        }
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn custom_pickup_stops_at_the_visible_name_or_last_column(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![entry(0, "a.txt"), entry(1, &"매우 긴 이름".repeat(32))],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.change_settings(
                |p| {
                    p.drag_extra_width = Some(0);
                    p.ui_scale = Some(125);
                },
                cx,
            );
        });
        w.render_frame(cx);
        for ordinal in [0_u64, 1] {
            let label = w.find(("file-name-text", ordinal)).bounds();
            let at = point(label.right() + px(2.), label.center().y);
            w.pointer_down(at, MouseButton::Left, cx);
            assert!(app.view.read(cx).gesture.selecting());
            w.pointer_up(at, MouseButton::Left, cx);
            w.render_frame(cx);
        }
        w.double_click(("size", 0_u64), cx);
        let (path, done) = app.opened.try_recv().unwrap();
        assert_eq!(path, PathBuf::from(LOCAL).join("a.txt"));
        done.try_send(ActionResult::completed()).unwrap();
        w.right_click(("size", 0_u64), cx);
        assert_eq!(app.menus.try_recv().unwrap().0.kind(), MenuKind::File);
        app.view.update(cx, |view, cx| {
            view.change_settings(
                |p| {
                    p.drag_extra_width = Some(crate::settings::MAX_DRAG_EXTRA_WIDTH);
                    let columns = p.file_columns.get_or_insert_default();
                    columns.name_width = Some(100);
                    columns.hide_size = true;
                    columns.hide_modified = true;
                },
                cx,
            );
        });
        w.render_frame(cx);
        let row = w.find(("entry", 1_u64)).bounds();
        assert_eq!(row.right(), w.find("sort-name").bounds().right());
        let gap = point(row.right() + px(4.), row.center().y);
        assert!(w.find("entry-area").bounds().contains(&gap));
        w.pointer_move(gap, None, cx);
        assert!(
            w.find(("expanded-file-name", 1_u64))
                .bounds()
                .contains(&gap)
        );
        w.pointer_down(gap, MouseButton::Left, cx);
        w.pointer_up(gap, MouseButton::Left, cx);
        assert!(app.view.read(cx).active().selection.ordinals.is_empty());
        w.drag(gap, w.find(("entry", 0_u64)).bounds().center(), cx);
        assert_eq!(app.view.read(cx).active().selection.ordinals, vec![0, 1]);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn dragging_below_the_last_name_uses_the_corner_radius_and_blank_clicks_stay_blank(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[r"C:\other", LOCAL]);
    scan(&app, vec![]);
    scan(&app, vec![entry(0, "sample.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        for (radius, dx, dy, carry) in [
            (32, 19., 25., true),
            (32, 24., 24., false),
            (36, 24., 24., true),
        ] {
            app.view.update(cx, |v, cx| {
                v.change_settings(|s| s.drag_extra_width = Some(radius), cx)
            });
            w.render_frame(cx);
            w.click(("entry-name", 0_u64), cx);
            let name = w.find(("file-name-text", 0_u64)).bounds();
            let at = name.bottom_right() + point(px(dx), px(dy));
            w.pointer_down(at, MouseButton::Left, cx);
            w.pointer_up(at, MouseButton::Left, cx);
            assert!(app.view.read(cx).active().selection.ordinals.is_empty());
            w.render_frame(cx);
            let to = w.find(("tab", 1_u64)).bounds().center();
            w.drag(at, to, cx);
            if carry {
                assert_eq!(complete_drop(&app, Effect::Move).items.len(), 1);
            } else {
                assert!(app.transfers.is_empty());
                assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
            }
        }
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn nearest_name_owns_the_drag_but_not_the_click(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let long = "a rather long name extending well beyond b.txt";
    scan(
        &app,
        vec![
            entry(0, long),
            entry(1, "b.txt"),
            entry(2, "c.txt"),
            DirectoryEntry {
                directory: true,
                ..entry(3, "Folder")
            },
        ],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, cx| {
            v.change_settings(|s| s.drag_extra_width = Some(32), cx)
        });
        w.render_frame(cx);
        let name = w.find(("file-name-text", 0_u64)).bounds();
        let second = w.find(("file-name-text", 1_u64)).bounds();
        let between = point(name.right() - px(6.), second.center().y);
        assert!(between.x > second.right() + px(32.));
        w.pointer_down(between, MouseButton::Left, cx);
        w.pointer_up(between, MouseButton::Left, cx);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(1));
        w.render_frame(cx);
        let folder = w.find(("entry", 3_u64)).bounds().center();
        w.pointer_down(between, MouseButton::Left, cx);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(1));
        w.pointer_move(between + point(px(8.), px(0.)), Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert_eq!(w.find(("entry", 0_u64)).selected(), Some(true));
        assert_eq!(w.find(("entry", 1_u64)).selected(), Some(false));
        assert_eq!(w.find("carried-entries").label(), Some(long));
        w.pointer_move(folder, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert_eq!(w.find("carried-entries").label(), Some(long));
        w.pointer_up(folder, MouseButton::Left, cx);
        let drop = complete_drop(&app, Effect::Move);
        assert_eq!(
            drop.items[0].path,
            Some(crate::platform::encode(
                PathBuf::from(LOCAL).join(long).as_os_str()
            ))
        );
        w.render_frame(cx);
        w.click(("entry-name", 0_u64), cx);
        w.click_with_options(
            ("entry-name", 2_u64),
            ClickOptions::new().with_modifiers(Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.render_frame(cx);
        let group = app.view.read(cx).active().selection.clone();
        w.pointer_down(between, MouseButton::Left, cx);
        w.pointer_move(between + point(px(8.), px(0.)), Some(MouseButton::Left), cx);
        w.render_frame(cx);
        let count = text::item_count(app.view.read(cx).locale, 2_usize);
        assert_eq!(w.find("carried-entries").label(), Some(count.as_str()));
        assert_eq!(app.view.read(cx).active().selection, group);
        w.pointer_move(folder, Some(MouseButton::Left), cx);
        w.pointer_up(folder, MouseButton::Left, cx);
        assert_eq!(complete_drop(&app, Effect::Move).items.len(), 2);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_list_drag_can_move_to_a_folder_or_copy_to_a_tab(cx: &mut TestAppContext) {
    let app = open(cx, &[r"D:\other", LOCAL]);
    scan(&app, vec![]);
    scan(
        &app,
        vec![
            entry(0, "a.txt"),
            entry(1, "b.txt"),
            DirectoryEntry {
                directory: true,
                ..entry(2, "Folder")
            },
        ],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 0_u64), cx);
        w.click_with_options(
            ("entry-name", 1_u64),
            ClickOptions::new().with_modifiers(Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.render_frame(cx);
        // A short name leaves a wide gap before the next column. It still
        // belongs to this file and must carry the whole selection.
        let name = w.find(("file-name-cell", 0_u64)).bounds();
        let from = point(name.right() - px(8.), name.center().y);
        assert!(!w.find(("file-name-text", 0_u64)).bounds().contains(&from));
        let folder = w.find(("entry", 2_u64)).bounds().center();
        let tab = w.find(("tab", 1_u64)).bounds().center();
        let motion = |position| {
            MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }
            .to_platform_input()
        };
        w.pointer_down(from, MouseButton::Left, cx);
        w.dispatch_event(motion(from + point(px(0.), px(12.))), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(folder), cx);
        w.render_frame(cx);
        assert_eq!(cx.active_drag_cursor_style(), Some(CursorStyle::ClosedHand));
        w.pointer_up(folder, MouseButton::Left, cx);
        let drop = complete_drop(&app, Effect::Move);
        assert_eq!(drop.items.len(), 2);
        assert_eq!(
            drop.destination,
            Some(crate::platform::encode(r"C:\work\Folder".as_ref()))
        );
        w.render_frame(cx);
        w.hover(("tab", 1_u64), cx);
        w.render_frame(cx);
        let close = w.find(("close", 1_u64)).bounds().center();
        w.drag(from, close, cx);
        let drop = complete_drop(&app, Effect::Copy);
        assert_eq!(
            drop.destination,
            Some(crate::platform::encode(r"D:\other".as_ref()))
        );
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        // A modifier pressed after pickup applies to the release, not the initial click.
        for (to, keys, expected) in [
            (
                folder,
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                Effect::Copy,
            ),
            (
                tab,
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
                Effect::Move,
            ),
        ] {
            w.render_frame(cx);
            w.pointer_down(from, MouseButton::Left, cx);
            w.dispatch_event(motion(from + point(px(0.), px(12.))), cx);
            w.render_frame(cx);
            w.dispatch_event(
                MouseMoveEvent {
                    position: to,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: keys,
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
            w.dispatch_event(
                MouseUpEvent {
                    position: to,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: keys,
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(complete_drop(&app, expected).items.len(), 2);
        }
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty());
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn folder_drop_ignores_self_current_tab_blank_space_and_escape(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other", LOCAL]);
    scan(&app, vec![]);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(1, "folder")
        }],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let from = w.find(("entry-name", 1_u64)).bounds().center();
        let tab = w.find(("tab", 1_u64)).bounds().center();
        let active = app.view.read(cx).tabs.active_id();
        for to in [
            w.find(("entry", 1_u64)).bounds().center(),
            w.find(("tab", active)).bounds().center(),
            w.find("entry-area").bounds().center(),
        ] {
            w.drag(from, to, cx);
            w.render_frame(cx);
        }
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(tab, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert!(cx.has_active_drag());
        // Link gestures must also cancel a pending switch to an otherwise valid tab.
        w.pointer_move(tab, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert!(app.view.read(cx).drag.hovered_tab().is_some());
        w.dispatch_event(
            MouseMoveEvent {
                position: tab,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers {
                    alt: true,
                    ..Default::default()
                },
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
        assert!(app.view.read(cx).drag.hovered_tab().is_none());
        assert_eq!(
            cx.active_drag_cursor_style(),
            Some(CursorStyle::OperationNotAllowed)
        );
        assert!(!w.painted_quads().iter().any(|q| {
            q.background.as_solid()
                == Some(crate::theme::StateLayers::new(cx.theme().is_dark()).drop_target)
                && q.bounds.contains(&tab.scale(w.scale_factor()))
        }));
        w.press("escape", cx);
        assert!(!cx.has_active_drag());
        w.pointer_up(tab, MouseButton::Left, cx);
        w.dispatch_event(
            MouseMoveEvent {
                position: from,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }
            .to_platform_input(),
            cx,
        );
        assert!(app.transfers.is_empty());
        w.render_frame(cx);
        w.drag(from, tab, cx);
        let drop = complete_drop(&app, Effect::Move);
        assert_eq!(drop.items[0].kind(), ItemKind::Folder);
    })
    .unwrap();
    cx.run_until_parked();
    let mut refreshed = std::iter::from_fn(|| app.requests.try_recv().ok())
        .map(|(request, _)| filesystem::path(request.location.as_ref().unwrap()).unwrap())
        .collect::<Vec<_>>();
    refreshed.sort();
    assert_eq!(
        refreshed,
        [PathBuf::from(r"C:\other"), PathBuf::from(LOCAL)]
    );
}

#[gpui_kit::test]
fn new_folder_edits_the_name_returned_by_the_worker(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "report")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-f", cx);
        w.render_frame(cx);
        w.input("report", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 1_u64), cx);
        w.press("ctrl-shift-n", cx);
    })
    .unwrap();
    let (Transfer::CreateFolder(request), reply) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    let name = format!("{} (2)", request.name);
    let path = PathBuf::from(LOCAL).join(&name);
    reply
        .try_send(drift_core::v1::TransferResult::created(
            filesystem::item_target(&path, true),
            None,
        ))
        .unwrap();
    cx.run_until_parked();
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(7, &name)
        }],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let v = app.view.read(cx);
        assert_eq!(v.active().selection.single(), Some(7));
        assert_eq!(v.rename.edit().unwrap().path, path);
        assert!(v.active().filter().is_none());
        w.render_frame(cx);
        w.press("escape", cx);
        assert!(app.view.read(cx).rename.edit().is_none());
        assert!(app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn holding_a_tab_then_dropping_into_its_child_uses_the_original_file(cx: &mut TestAppContext) {
    use gpui_kit::WindowAppearance;
    for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
        drop_into_child(cx, mode);
    }
}

fn drop_into_child(cx: &mut TestAppContext, mode: gpui_kit::WindowAppearance) {
    let app = open(cx, &[r"C:\other", LOCAL]);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(7, "child")
        }],
    );
    scan(&app, vec![entry(2, "source.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        crate::theme::apply(mode, None, cx);
        w.refresh();
        w.render_frame(cx);
        let from = w.find(("entry-name", 2_u64)).bounds().center();
        w.hover(("tab", 1_u64), cx);
        w.render_frame(cx);
        let tab = w.find(("tab", 1_u64)).bounds();
        let close = w.find(("close", 1_u64)).bounds().center();
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(from + point(px(0.), px(14.)), Some(MouseButton::Left), cx);
        w.render_frame(cx);
        // The close slot and the unpainted gap accept the same drop as the label.
        for at in [tab.center(), close, point(close.x, tab.bottom() - px(0.5))] {
            w.pointer_move(at, Some(MouseButton::Left), cx);
            w.render_frame(cx);
            assert_eq!(cx.active_drag_cursor_style(), Some(CursorStyle::ClosedHand));
            let scale = w.scale_factor();
            assert!(
                w.painted_quads().iter().any(|q| {
                    q.background.as_solid()
                        == Some(crate::theme::StateLayers::new(cx.theme().is_dark()).drop_target)
                        && q.bounds.contains(&tab.center().scale(scale))
                        && q.bounds.contains(&close.scale(scale))
                        && q.bounds.bottom() == (tab.bottom() - px(2.)).scale(scale)
                        && q.corner_radii.top_left == px(6.).scale(scale)
                        && q.corner_radii.top_right == px(6.).scale(scale)
                }),
                "folder tab drop highlight at {at:?}"
            );
        }
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.update(|cx| assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL)));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        let scale = w.scale_factor();
        let tab = w.find(("tab", 1_u64)).bounds().center().scale(scale);
        let drop_fill = Some(crate::theme::StateLayers::new(cx.theme().is_dark()).drop_target);
        assert_ne!(drop_fill, Some(cx.theme().selection));
        assert!(w.painted_quads().iter().any(|q| {
            q.background.as_solid() == drop_fill
                && q.bounds.contains(&tab)
                && q.corner_radii.top_left == px(6.).scale(scale)
                && q.corner_radii.top_right == px(6.).scale(scale)
                && q.corner_radii.bottom_right == px(6.).scale(scale)
                && q.border_widths == Default::default()
                && q.bounds.right() == (w.find("tabs").bounds().right() - px(6.)).scale(scale)
        }));
        let child = w.find(("entry", 7_u64)).bounds();
        w.pointer_move(child.center(), Some(MouseButton::Left), cx);
        w.render_frame(cx);
        let quads = w.painted_quads();
        assert!(
            !quads
                .iter()
                .any(|q| q.background.as_solid() == drop_fill && q.bounds.contains(&tab))
        );
        assert!(quads.iter().any(|q| {
            q.background.as_solid() == drop_fill
                && q.bounds.contains(&child.center().scale(scale))
                && q.bounds.bottom() == (child.bottom() - px(2.)).scale(scale)
                && q.corner_radii.top_right == px(6.).scale(scale)
        }));
        app.view.update(cx, |view, cx| {
            use crate::settings::design::{ROW_GAP, ROW_RADIUS};
            view.set_design(ROW_GAP, 0, cx);
            view.set_design(ROW_RADIUS, 0, cx);
        });
        w.render_frame(cx);
        assert!(w.painted_quads().iter().any(|q| {
            q.background.as_solid() == drop_fill
                && q.bounds == child.scale(scale)
                && q.corner_radii == Default::default()
        }));
        w.pointer_up(child.center(), MouseButton::Left, cx);
        let drop = complete_drop(&app, Effect::Move);
        assert_eq!(
            drop.items[0].path,
            Some(crate::platform::encode(r"C:\work\source.txt".as_ref()))
        );
        assert_eq!(
            drop.destination,
            Some(crate::platform::encode(r"C:\other\child".as_ref()))
        );
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn dragging_at_the_file_list_edge_scrolls_until_cancelled(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        (0..100).map(|i| entry(i, &format!("item{i:03}"))).collect(),
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let start = w.find(("entry-name", 0_u64)).bounds().center();
        let list = app
            .view
            .read(cx)
            .active()
            .scroll
            .0
            .borrow()
            .base_handle
            .bounds();
        let edge = point(list.center().x, list.bottom() - px(3.));
        w.pointer_down(start, MouseButton::Left, cx);
        w.pointer_move(start + point(px(0.), px(15.)), Some(MouseButton::Left), cx);
        w.render_frame(cx);
        w.pointer_move(edge, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert!(cx.has_active_drag());
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(120));
    let stopped = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let y = app
                .view
                .read(cx)
                .active()
                .scroll
                .0
                .borrow()
                .base_handle
                .offset()
                .y;
            assert!(y < px(0.));
            w.press("escape", cx);
            assert!(!cx.has_active_drag());
            y
        })
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.update(|cx| {
        assert_eq!(
            app.view
                .read(cx)
                .active()
                .scroll
                .0
                .borrow()
                .base_handle
                .offset()
                .y,
            stopped
        )
    });
    assert!(app.transfers.is_empty());
}

#[gpui_kit::test]
fn delete_during_paste_keeps_transfer_and_history_separate(cx: &mut TestAppContext) {
    use drift_core::v1::{TransferResult, delete_items::Mode, transfer_result::Receipt};
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "other.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-v", cx);
        w.click(("entry-name", 0_u64), cx);
        w.press("delete", cx);
        w.press("delete", cx);
        w.press("ctrl-z", cx);
    })
    .unwrap();
    let (Transfer::PasteInto(_), paste) = app.transfers.try_recv().unwrap() else {
        panic!("paste")
    };
    let (Transfer::Delete(request), delete) = app.transfers.try_recv().unwrap() else {
        panic!("delete")
    };
    assert_eq!(request.mode(), Mode::ConfirmIfPermanent);
    assert_eq!(request.items.len(), 1);
    assert!(app.transfers.is_empty());
    delete
        .try_send(TransferResult {
            result: Some(ActionResult::completed()),
            receipt: Receipt::recycled(vec![vec![7]]),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.find("transfer-progress");
        w.press("ctrl-z", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    paste
        .try_send(TransferResult {
            result: Some(ActionResult::cancelled()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(!app.view.read(cx).transferring()));
    cx.update_window(app.window.into(), |_, w, cx| w.press("ctrl-z", cx))
        .unwrap();
    let (Transfer::Restore(restore), _) = app.transfers.try_recv().unwrap() else {
        panic!("undo the completed deletion after the copy was cancelled")
    };
    assert_eq!(restore.ids, [vec![7]]);
}

#[gpui_kit::test]
fn file_log_copies_only_diagnostics_for_this_window(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "private-file.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-v", cx);
        w.click(("entry-name", 0_u64), cx);
        w.press("delete", cx);
        w.press("delete", cx);
    })
    .unwrap();
    let (Transfer::PasteInto(_), paste) = app.transfers.try_recv().unwrap() else {
        panic!("paste")
    };
    let (Transfer::Delete(_), delete) = app.transfers.try_recv().unwrap() else {
        panic!("delete")
    };
    delete
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::failed(ActionError::Busy)),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(matches!(
            app.view.read(cx).feedback.notice(),
            Some(crate::feedback::Notice::Message(text::TRANSFER_PATH_BUSY))
        ));
        w.press("ctrl-,", cx);
        w.render_frame(cx);
        w.scroll(
            "categories",
            gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-200.))),
            cx,
        );
        w.render_frame(cx);
        w.click("drift://about", cx);
        w.render_frame(cx);
        assert!(app.text.borrow().is_empty());
        w.click("copy-file-log", cx);
        let log = app.text.borrow();
        assert!(log.contains(env!("CARGO_PKG_VERSION")));
        assert!(log.contains("paste #0 Pending"));
        assert!(log.contains("delete #1 end=") && log.contains("Busy"));
        assert!(log.contains("blocked=AlreadyDeleting"));
        assert!(!log.contains(LOCAL) && !log.contains("private-file.txt"));
        assert!(matches!(
            app.view.read(cx).feedback.notice(),
            Some(crate::feedback::Notice::Message(text::FILE_LOG_COPIED))
        ));
    })
    .unwrap();
    paste
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn transfer_progress_follows_the_operation_across_tabs_and_queued_copies(cx: &mut TestAppContext) {
    use drift_core::v1::{CopyInto, TransferProgress, TransferResult};
    use gpui_kit::WindowAppearance;

    let app = open(cx, &[r"D:\other", LOCAL]);
    scan(&app, vec![entry(0, "large.bin")]);
    scan(&app, vec![entry(0, "other.txt")]);
    cx.run_until_parked();
    cx.simulate_window_resize(app.window.into(), size(px(720.), px(360.)));
    cx.simulate_window_scale_factor_change(app.window.into(), 1.);
    let (send, jobs) = async_channel::unbounded();
    let start =
        |view: &mut Explorer, window: &gpui_kit::Window, cx: &mut gpui_kit::Context<Explorer>| {
            view.transfer(
                Transfer::Drop(CopyInto {
                    sources: vec![crate::platform::encode(r"D:\other\large.bin".as_ref())],
                    destination: Some(crate::platform::encode(LOCAL.as_ref())),
                }),
                window,
                cx,
            );
        };
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.host.transfer = Box::new(move |_| {
                let (finish, result) = async_channel::bounded(1);
                let (updates, progress) = async_channel::bounded(1);
                let cancel = filesystem::TransferControl::default();
                send.try_send((updates, finish, cancel.clone())).unwrap();
                Ok(filesystem::TransferReply {
                    result,
                    progress: Some(progress),
                    control: cancel,
                })
            });
            start(view, w, cx);
        });
    })
    .unwrap();
    let report = |out: &async_channel::Sender<TransferProgress>, completed, total| {
        out.force_send(TransferProgress { completed, total })
            .unwrap();
    };
    let (first, finish, cancel_first) = jobs.try_recv().unwrap();
    report(&first, 0, 0);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.find("transfer-progress");
        assert!(w.try_find("transfer-percent").is_none());
    })
    .unwrap();

    report(&first, 1, 4);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| start(view, w, cx));
        w.press("ctrl-1", cx);
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            crate::theme::apply(mode, None, cx);
            w.refresh();
            w.render_frame(cx);
            assert_eq!(
                w.find("transfer-percent").label(),
                Some(crate::platform::region::percent(25).as_str())
            );
            check_share_bar(w, "transfer-status", 0.25);
        }
    })
    .unwrap();
    let (second, done, cancel_second) = jobs.try_recv().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-a", cx);
        for locale in crate::localization::Locale::all() {
            app.view
                .update(cx, |view, cx| view.change_language(locale.tag(), w, cx));
            for zoom in [100, 125] {
                app.view.update(cx, |view, cx| {
                    view.settings.values.ui_scale = Some(zoom);
                    view.panes.tabs = px(320.);
                    view.notify(
                        crate::feedback::Notice::Message(text::TRANSFER_PATH_BUSY),
                        cx,
                    );
                    cx.notify();
                });
                w.render_frame(cx);
                let cancel = w.find(("cancel-transfer", 0_u64));
                assert_eq!(cancel.label(), Some(locale.text(text::TRANSFER_CANCEL)));
                let button = cancel.bounds();
                let bar = w.find("status-bar").bounds();
                assert!(
                    button.right() <= bar.right(),
                    "{} {zoom}%: {button:?} in {bar:?}",
                    locale.tag()
                );
                assert!(button.right() <= w.find("notice-text").bounds().left());
            }
        }
        w.click(("cancel-transfer", 0_u64), cx);
        assert!(cancel_first.requested());
        assert!(!cancel_second.requested());
    })
    .unwrap();
    report(&second, u32::MAX - 1, u32::MAX);
    cx.run_until_parked();
    cx.update(|cx| {
        let job = app.view.read(cx).transfer_status_data().unwrap();
        assert_eq!(job.id, 0);
        assert_eq!(job.percent, Some(25));
        assert!(job.stopping);
    });
    // An open or late progress sender must not delay a terminal result.
    finish
        .try_send(TransferResult {
            result: Some(ActionResult::completed()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    assert!(first.is_closed());
    // A late click from the previous frame must not affect the next job.
    app.view.update(cx, |view, cx| {
        view.cancel_transfer(0, cx);
        let job = view.transfer_status_data().unwrap();
        assert_eq!(job.id, 1);
        assert!(!job.stopping);
        assert!(!cancel_second.requested());
    });
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("transfer-percent").label(),
            Some(crate::platform::region::percent(99).as_str())
        );
    })
    .unwrap();
    report(&second, 20, 0);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("transfer-percent").is_none());
        w.click(("cancel-transfer", 1_u64), cx);
        w.render_frame(cx);
        assert!(cancel_second.requested());
        assert_eq!(
            w.find("transfer-progress").label(),
            Some(app.view.read(cx).locale.text(text::TRANSFER_CANCELLING))
        );
    })
    .unwrap();
    report(&second, 10, 10);
    cx.run_until_parked();
    cx.update(|cx| assert!(app.view.read(cx).transferring()));
    done.try_send(TransferResult {
        result: Some(ActionResult::failed(ActionError::Partial)),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("transfer-progress").is_none());
        assert!(w.try_find("transfer-percent").is_none());
        assert!(matches!(
            app.view.read(cx).feedback.notice(),
            Some(crate::feedback::Notice::Error(
                text::TRANSFER_PARTIAL_AFTER_CANCEL
            ))
        ));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cancellation_without_source_folders_uses_only_the_request_or_resolved_effect(
    cx: &mut TestAppContext,
) {
    for (requested, resolved, expected) in [
        (
            Some(Effect::Move),
            Effect::Unspecified,
            text::MOVE_CANCELLED,
        ),
        (
            Some(Effect::Copy),
            Effect::Unspecified,
            text::COPY_CANCELLED,
        ),
        (None, Effect::Unspecified, text::TRANSFER_CANCELLED),
        (None, Effect::Move, text::MOVE_CANCELLED),
        (None, Effect::Copy, text::COPY_CANCELLED),
    ] {
        let app = open(cx, &[LOCAL]);
        scan(&app, vec![]);
        cx.run_until_parked();
        let request = match requested {
            Some(effect) => Transfer::InternalDrop(drift_core::v1::DropItems {
                effect: effect.into(),
                ..Default::default()
            }),
            None => Transfer::PasteInto(Default::default()),
        };
        cx.update_window(app.window.into(), |_, w, cx| {
            app.view
                .update(cx, |view, cx| view.transfer(request, w, cx));
        })
        .unwrap();
        let (_, reply) = app.transfers.try_recv().unwrap();
        reply
            .try_send(drift_core::v1::TransferResult {
                result: Some(ActionResult::cancelled()),
                effect: resolved.into(),
                ..Default::default()
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(matches!(
                app.view.read(cx).feedback.notice(),
                Some(crate::feedback::Notice::Message(actual)) if actual == expected
            ))
        });
    }
}

#[gpui_kit::test]
fn interrupted_move_rechecks_captured_folders_without_replaying(cx: &mut TestAppContext) {
    use crate::feedback::Notice;
    let destination = r"D:\other";
    let app = open(cx, &[destination, LOCAL]);
    scan(&app, vec![]);
    scan(&app, vec![entry(1, "memo.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let request = Transfer::InternalDrop(drift_core::v1::DropItems {
            items: vec![filesystem::item_target(
                &PathBuf::from(LOCAL).join("memo.txt"),
                false,
            )],
            destination: Some(crate::platform::encode(destination.as_ref())),
            effect: Effect::Move.into(),
        });
        app.view
            .update(cx, |view, cx| view.transfer(request, w, cx));
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        w.find("transfer-progress");
    })
    .unwrap();
    let (_, reply) = app.transfers.try_recv().unwrap();
    drop(reply);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.path(), PathBuf::from(destination));
        assert!(matches!(
            view.feedback.notice(),
            Some(Notice::Error(text::TRANSFER_INTERRUPTED))
        ));
        assert!(!view.file_work_pending());
        assert!(w.try_find("transfer-progress").is_none());
    })
    .unwrap();
    for path in [destination, LOCAL] {
        let (request, _) = app.requests.try_recv().unwrap();
        assert_eq!(request.location, Some(filesystem::location(path.as_ref())));
    }
    assert!(app.requests.is_empty() && app.transfers.is_empty());
}

#[gpui_kit::test]
fn virtual_drop_saves_indexed_storage_and_stream_in_an_empty_folder(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = open(cx, &[folder.path()]);
    scan(&app, vec![]);
    cx.run_until_parked();
    let (window, position) = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            (w.to_async(cx), w.find("folder-message").bounds().center())
        })
        .unwrap();
    crate::platform::drop_messages(window, &app.view, position, folder.path());
    cx.run_until_parked();
    let (req, _) = app.requests.try_recv().unwrap();
    assert_eq!(req.location, Some(filesystem::location(folder.path())));
    assert!(app.requests.is_empty());
}

#[gpui_kit::test]
fn virtual_drop_uses_the_folder_at_release_and_refreshes_only_that_tab(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, WindowAppearance};
    let target = r"C:\other";
    let app = open(cx, &[target, LOCAL]);
    scan(&app, vec![]);
    scan(&app, vec![]);
    cx.run_until_parked();
    for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
        cx.update_window(app.window.into(), |_, w, cx| {
            crate::theme::apply(mode, None, cx);
            w.refresh();
            w.render_frame(cx);
            let blank = w.find("folder-message").bounds().center();
            let position = w.find(("tab", 1_u64)).bounds().center();
            let enter = || {
                FileDropEvent::Entered {
                    position: blank,
                    paths: ExternalPaths::default(),
                }
                .to_platform_input()
            };
            w.dispatch_event(enter(), cx);
            w.dispatch_event(FileDropEvent::Exited.to_platform_input(), cx);
            assert!(app.transfers.is_empty());

            w.dispatch_event(enter(), cx);
            w.render_frame(cx);
            w.dispatch_event(FileDropEvent::Pending { position }.to_platform_input(), cx);
            w.render_frame(cx);
            let color = crate::theme::StateLayers::new(cx.theme().is_dark()).drop_target;
            assert!(
                w.painted_quads()
                    .iter()
                    .any(|q| q.background.as_solid() == Some(color)
                        && q.bounds.contains(&position.scale(w.scale_factor())))
            );
            assert!(app.transfers.is_empty());
            let result =
                w.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
            assert!(!result.propagate);
        })
        .unwrap();
        let (Transfer::ImportDrop(copy), reply) = app.transfers.try_recv().unwrap() else {
            panic!("expected a live drop")
        };
        assert_eq!(
            copy.destination,
            Some(crate::platform::encode(target.as_ref()))
        );
        assert!(app.transfers.is_empty() && app.copied.borrow().is_empty());
        reply
            .try_send(drift_core::v1::TransferResult {
                result: Some(ActionResult::completed()),
                ..Default::default()
            })
            .unwrap();
        cx.run_until_parked();
        let (req, send) = app.requests.try_recv().unwrap();
        assert_eq!(req.location, Some(filesystem::location(target.as_ref())));
        assert!(app.requests.is_empty());
        send.try_send(Ok(DirectoryBatch {
            request_id: req.request_id,
            complete: true,
            ..Default::default()
        }))
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn external_drop_targets_the_hovered_folder_and_refreshes_only_its_live_tabs(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{ExternalPaths, FileDropEvent};
    let nested = r"C:\work\대상";
    let app = open(cx, &[nested, LOCAL]);
    for entries in [
        vec![],
        vec![DirectoryEntry {
            directory: true,
            ..entry(9, "대상")
        }],
    ] {
        let (req, send) = app.requests.try_recv().unwrap();
        send.try_send(Ok(DirectoryBatch {
            request_id: req.request_id,
            entries,
            complete: true,
        }))
        .unwrap();
    }
    cx.run_until_parked();
    let sources = [
        PathBuf::from(r"D:\a.txt"),
        PathBuf::from(r"\\files\data\사진"),
    ];
    let enter = |position| {
        FileDropEvent::Entered {
            position,
            paths: ExternalPaths(sources.to_vec().into()),
        }
        .to_platform_input()
    };
    let submit = |position| FileDropEvent::Submit { position }.to_platform_input();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let pickup = w.find(("entry-name", 9_u64)).bounds().center();
        w.drag(pickup, gpui_kit::point(px(-6.), pickup.y), cx);
        assert_eq!(
            cx.global::<OfferedFiles>().0.entries(),
            &[(PathBuf::from(nested), true)]
        );
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
        w.render_frame(cx);
        let position = w.find(("entry", 9_u64)).bounds().center();
        w.dispatch_event(enter(position), cx);
        w.render_frame(cx);
        w.dispatch_event(FileDropEvent::Exited.to_platform_input(), cx);
        assert!(app.transfers.is_empty());
        w.dispatch_event(enter(position), cx);
        w.render_frame(cx);
        w.dispatch_event(submit(position), cx);
        assert_eq!(app.transfers.len(), 1);
        w.press("ctrl-l", cx);
        w.input("editing", cx);
    })
    .unwrap();
    let (Transfer::Drop(copy), finish) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        copy.destination,
        Some(crate::platform::encode(nested.as_ref()))
    );
    assert_eq!(
        copy.sources,
        sources
            .each_ref()
            .map(|p| crate::platform::encode(p.as_os_str()))
    );
    assert!(app.requests.is_empty());
    finish
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    let (scan, _reply) = app.requests.try_recv().unwrap();
    assert_eq!(scan.location, Some(filesystem::location(nested.as_ref())));
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.path(), PathBuf::from(LOCAL));
        assert_eq!(view.address.read(cx).value().as_ref(), "editing");
        w.press("escape", cx);
        w.render_frame(cx);
        let blank = w.find("entry-area").bounds().center();
        w.dispatch_event(enter(blank), cx);
        w.render_frame(cx);
        w.dispatch_event(submit(blank), cx);
        let (Transfer::Drop(copy), finish) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            copy.destination,
            Some(crate::platform::encode(LOCAL.as_ref()))
        );
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty());
        finish
            .try_send(drift_core::v1::TransferResult {
                result: Some(ActionResult::cancelled()),
                ..Default::default()
            })
            .unwrap();
    })
    .unwrap();
    cx.run_until_parked();
    let (scan, _reply) = app.requests.try_recv().unwrap();
    assert_eq!(scan.location, Some(filesystem::location(LOCAL.as_ref())));
    assert!(app.requests.is_empty());
}
