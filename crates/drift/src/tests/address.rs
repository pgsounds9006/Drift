use super::*;

#[gpui_kit::test]
fn tab_links_activate_only_the_named_live_tab_in_its_window(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL, LOCAL]);
    let ids = cx.update(|cx| {
        app.view
            .read(cx)
            .tabs
            .ordered()
            .iter()
            .map(|tab| tab.id)
            .collect::<Vec<_>>()
    });
    let enter = |text: &str, cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press("ctrl-l", cx);
            w.input(text, cx);
            w.press("enter", cx);
            w.render_frame(cx);
        })
        .unwrap();
    };
    enter("DRIFT://tabs/", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            "drift://tabs"
        );
        assert!(w.find(("open-tab", ids[1])).visible());
        w.click(("copy-tab", ids[0]), cx);
    })
    .unwrap();
    let uri = app.text.borrow().clone();
    let target = drift_core::v1::TabRef::from_uri(&uri).unwrap();
    assert_eq!(target.tab_id, ids[0]);
    assert!(app.copied.borrow().is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.click(("open-tab", ids[1]), cx);
        app.view.update(cx, |view, cx| {
            view.dispatch(
                drift_core::v1::event::Action::MoveTab(drift_core::v1::MoveTab {
                    tab_id: ids[0],
                    gap: 2,
                }),
                w,
                cx,
            );
        });
        assert_eq!(app.view.read(cx).tabs.ordered()[1].id, ids[0]);
    })
    .unwrap();
    enter(&uri.to_uppercase(), cx);
    cx.update(|cx| {
        let v = app.view.read(cx);
        assert_eq!(target.window_id, v.window_id);
        assert_eq!(v.tabs.active_id(), ids[0]);
        assert_eq!(v.tabs.ordered().len(), 2);
        assert!(v.page.is_none());
        assert_eq!(v.address.read(cx).value().as_ref(), LOCAL);
    });
    keys(&app, cx, &["ctrl-w"]);
    let remaining = cx.update(|cx| app.view.read(cx).tabs.state().clone());
    for link in [
        uri,
        format!("drift://tabs/{:032x}-{}", 0, ids[1]),
        "drift://tabs/1".into(),
    ] {
        enter(&link, cx);
        cx.update(|cx| {
            let v = app.view.read(cx);
            assert_eq!(v.tabs.state(), &remaining);
            assert!(matches!(
                v.feedback.notice(),
                Some(crate::feedback::Notice::Error(_))
            ));
        });
        keys(&app, cx, &["escape"]);
    }
}

#[gpui_kit::test]
fn file_address_opens_without_navigating_and_edited_drafts_cancel_pending_launch(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    let (tx, rx) = async_channel::unbounded();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            view.host.address_file = std::rc::Rc::new(move |path| {
                let (answer, probe) = async_channel::bounded(1);
                tx.try_send((path, answer)).unwrap();
                probe
            });
        })
    });
    let file = r"\\host\share\folder name\no-extension";
    for cancel in [true, false] {
        keys(&app, cx, &["ctrl-l"]);
        cx.update_window(app.window.into(), |_, w, cx| {
            w.input(&format!("\"{file}\""), cx)
        })
        .unwrap();
        keys(&app, cx, &["enter"]);
        let (target, answer) = rx.try_recv().unwrap();
        assert_eq!(target, PathBuf::from(file));
        if cancel {
            cx.update_window(app.window.into(), |_, w, cx| w.input("x", cx))
                .unwrap();
            cx.run_until_parked();
            assert!(answer.is_closed());
        } else {
            answer.try_send(true).unwrap();
            cx.run_until_parked();
            let (opened, done) = app.opened.try_recv().unwrap();
            assert_eq!(opened, target);
            done.try_send(ActionResult::completed()).unwrap();
        }
        assert!(app.opened.is_empty() && app.requests.is_empty());
        cx.update(|cx| assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL)));
    }
}

#[gpui_kit::test]
fn profile_variable_completes_and_navigates_to_the_expanded_folder(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    keys(&app, cx, &["ctrl-l"]);
    cx.update_window(app.window.into(), |_, w, cx| w.input("%userprofile%", cx))
        .unwrap();
    keys(&app, cx, &["ctrl-space"]);
    let (request, reply) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()),
        Some(home.clone())
    );
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(1, "Downloads")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["tab", "escape", "enter"]);
    cx.update(|cx| assert_eq!(app.view.read(cx).path(), home.join("Downloads")));
}

#[test]
fn address_probe_uses_actual_file_type() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("folder.json");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("README");
    std::fs::write(&file, b"test").unwrap();
    assert!(filesystem::address_file(file).recv_blocking().unwrap());
    assert!(!filesystem::address_file(dir).recv_blocking().unwrap());
}

#[gpui_kit::test]
fn path_completion_chains_without_navigating_until_enter(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let folder = |id, name: &str| DirectoryEntry {
        directory: true,
        ..entry(id, name)
    };
    scan(
        &app,
        vec![entry(1, "00.txt"), folder(2, "Alpha"), folder(3, "문서")],
    );
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-l", "ctrl-space", "down", "tab"]);
    let draft = |cx: &mut TestAppContext| {
        cx.update(|cx| app.view.read(cx).address.read(cx).value().to_string())
    };
    assert_eq!(draft(cx), r"C:\work\문서\");
    assert_eq!(app.requests.len(), 1);
    scan(&app, vec![folder(0, "보고서"), folder(1, "사진")]);
    cx.run_until_parked();
    keys(&app, cx, &["tab"]);
    assert_eq!(draft(cx), r"C:\work\문서\보고서\");
    scan(
        &app,
        (0..12)
            .map(|i| folder(i, &(2015 + i).to_string()))
            .collect(),
    );
    cx.run_until_parked();
    keys(&app, cx, &["up"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        use gpui_kit::{WindowAppearance, component::ActiveTheme};
        let last = ("folder-option", 11_usize);
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            crate::theme::apply(mode, None, cx);
            w.render_frame(cx);
            let at = w.find(last).bounds().center().scale(w.scale_factor());
            assert!(w.painted_quads().iter().any(|quad| {
                quad.bounds.contains(&at)
                    && quad.content_mask.bounds.contains(&at)
                    && quad.background.as_solid() == Some(cx.theme().selection)
            }));
        }
        w.click(last, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(draft(cx), r"C:\work\문서\보고서\2026\");
    scan(&app, vec![folder(0, "deeper")]);
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL)));
    keys(&app, cx, &["enter"]);
    let (request, _) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()).unwrap(),
        PathBuf::from(r"C:\work\문서\보고서\2026")
    );
}

#[gpui_kit::test]
fn address_candidates_belong_to_the_draft_and_escape_only_dismisses_them(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-l"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.input(r"C:\작업", cx);
        w.press("ctrl-a", cx);
    })
    .unwrap();
    keys(&app, cx, &["ctrl-space"]);
    let (request, late) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()).unwrap(),
        PathBuf::from(r"C:\작업")
    );
    keys(&app, cx, &["escape"]);
    assert!(late.is_closed());
    cx.update_window(app.window.into(), |_, w, cx| w.input(r"\", cx))
        .unwrap();
    keys(&app, cx, &["ctrl-space"]);
    scan(
        &app,
        vec![
            DirectoryEntry {
                directory: true,
                ..entry(1, "design")
            },
            DirectoryEntry {
                directory: true,
                ..entry(2, "docs")
            },
        ],
    );
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| w.input("Do", cx))
        .unwrap();
    keys(&app, cx, &["tab", "escape"]);
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert_eq!(view.address.read(cx).value().as_ref(), r"C:\작업\docs\");
        assert!(view.address.completion().is_none());
    });
}

#[gpui_kit::test]
fn bare_drive_completes_from_its_root_and_inserts_the_separator(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-l"]);
    cx.update_window(app.window.into(), |_, w, cx| w.input("D:", cx))
        .unwrap();
    keys(&app, cx, &["ctrl-space"]);
    let (request, reply) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()).unwrap(),
        PathBuf::from(r"D:\")
    );
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(1, "자료")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["tab", "escape"]);
    cx.update(|cx| {
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            r"D:\자료\"
        )
    });
    let (_, cancelled) = app.requests.try_recv().unwrap();
    assert!(cancelled.is_closed());
    keys(&app, cx, &["ctrl-a"]);
    cx.update_window(app.window.into(), |_, w, cx| w.input("c:", cx))
        .unwrap();
    keys(&app, cx, &["enter"]);
    cx.update(|cx| assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\")));
}

#[gpui_kit::test]
fn completing_a_selected_folder_replaces_the_path_from_there(cx: &mut TestAppContext) {
    let original = r"C:\작업\설계\도면";
    let app = open(cx, &[original]);
    scan(&app, vec![]);
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-l"]);
    let address = cx.update(|cx| app.view.read(cx).address.input().clone());
    address.update(cx, |input, cx| {
        input.set_selected_range(r"C:\작업\".len()..r"C:\작업\설계".len(), cx);
    });
    keys(&app, cx, &["ctrl-space", "escape"]);
    cx.update(|cx| assert_eq!(address.read(cx).value().as_ref(), original));
    assert!(app.requests.try_recv().unwrap().1.is_closed());
    keys(&app, cx, &["ctrl-space"]);
    let (request, reply) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()).unwrap(),
        PathBuf::from(r"C:\작업")
    );
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(1, "시공 자료")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["tab"]);
    let (next, pending) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(next.location.as_ref().unwrap()).unwrap(),
        PathBuf::from(r"C:\작업\시공 자료")
    );
    keys(&app, cx, &["escape"]);
    assert!(pending.is_closed());
    cx.update(|cx| {
        let input = address.read(cx);
        assert_eq!(input.value().as_ref(), r"C:\작업\시공 자료\");
        assert_eq!(
            input.selected_range(),
            input.value().len()..input.value().len()
        );
        assert_eq!(app.view.read(cx).path(), PathBuf::from(original));
    });
}

#[gpui_kit::test]
fn file_launch_uses_native_name_and_does_not_steal_address_enter(cx: &mut TestAppContext) {
    use std::os::windows::ffi::OsStringExt;
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    let name = std::ffi::OsString::from_wide(&[0xac00, 0x20, 0xd800, 0x2e, 0x61]);
    let original = PathBuf::from(LOCAL).join(&name);
    let mut file = entry(10, "placeholder");
    file.name = Some(crate::platform::encode(&name));
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![file],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("entry-name", 10_u64), cx);
        assert!(app.opened.is_empty());
        assert!(!app.view.read(cx).feedback.busy());
        window.double_click(("entry-name", 10_u64), cx);
        let (path, done) = app.opened.try_recv().unwrap();
        assert_eq!(path, original);
        assert!(app.view.read(cx).feedback.busy());
        done.try_send(ActionResult::completed()).unwrap();
    })
    .unwrap();
    assert!(
        app.busy_after_ms(cx, 100),
        "a fast handoff must still be visible"
    );
    assert!(!app.busy_after_ms(cx, 500));

    cx.update_window(app.window.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    let (path, delayed) = app.opened.try_recv().unwrap();
    assert_eq!(path, original);
    assert!(app.busy_after_ms(cx, 0));
    assert!(app.busy_after_ms(cx, 1000), "the shell is still responding");
    delayed.try_send(ActionResult::completed()).unwrap();
    assert!(
        !app.busy_after_ms(cx, 0),
        "no extra delay after a slow handoff"
    );
    cx.update_window(app.window.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    let (_, failed) = app.opened.try_recv().unwrap();
    failed
        .try_send(ActionResult::failed(ActionError::NotFound))
        .unwrap();
    assert!(
        !app.busy_after_ms(cx, 0),
        "do not hide a failure behind the launch timer"
    );
    cx.update(|cx| {
        assert!(matches!(
            app.view.read(cx).feedback.notice(),
            Some(crate::feedback::Notice::Error(_))
        ))
    });
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("ctrl-l", cx);
        window.press("enter", cx);
        assert!(app.opened.is_empty());
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
    assert!(app.requests.try_recv().is_ok());
}

#[gpui_kit::test]
fn title_bar_allows_path_selection_without_navigation(cx: &mut TestAppContext) {
    let folder = r"C:\업무\설계\도면";
    let app = open(cx, &[folder]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let input = app.view.read(cx).address.input().clone();
        let range = r"C:\".len()..r"C:\업무\설계".len();
        let bounds = input.read(cx).range_to_bounds(&range).unwrap();
        let from = gpui_kit::point(bounds.left() + px(1.), bounds.center().y);
        let to = gpui_kit::point(bounds.right() - px(1.), bounds.center().y);
        w.pointer_move(from, None, cx);
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(bounds.center(), Some(MouseButton::Left), cx);
        w.pointer_move(to, Some(MouseButton::Left), cx);
        w.pointer_up(to, MouseButton::Left, cx);
        assert_eq!(&folder[input.read(cx).selected_range()], r"업무\설계");
        assert_eq!(app.view.read(cx).path(), PathBuf::from(folder));
    })
    .unwrap();
}

#[gpui_kit::test]
fn address_bar_distinguishes_server_from_share(cx: &mut TestAppContext) {
    let original = r"\\host\공유 자료\3274";
    let app = open(cx, &[original]);
    cx.update_window(app.window.into(), |_, w, cx| {
        for (component, expected) in [("공유 자료", r"\\host\공유 자료"), (r"\\host", r"\\host\")]
        {
            w.render_frame(cx);
            let start = original.find(component).unwrap();
            let range = start..start + component.len();
            let input = app.view.read(cx).address.read(cx);
            let center = input.range_to_bounds(&range).unwrap().center();
            let offset = center - w.find("path").bounds().origin;
            w.simulate_mouse_move(center, cx);
            assert_eq!(app.view.read(cx).address.hover().as_ref(), Some(&range));
            w.click_at("path", offset, cx);
            assert_eq!(app.view.read(cx).path(), PathBuf::from(expected));
        }
        w.press("alt-left", cx);
        w.press("alt-left", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(original));
    })
    .unwrap();
}

#[gpui_kit::test]
fn path_links_and_mouse_history_distinguish_parent_from_previous(cx: &mut TestAppContext) {
    let original = r"C:\업무\설계\도면";
    let app = open(cx, &[original]);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let range = original.find("업무").unwrap()..r"C:\업무".len();
        let input = app.view.read(cx).address.read(cx);
        let part = input.range_to_bounds(&range).unwrap().center();
        let offset = part - window.find("path").bounds().origin;
        window.simulate_mouse_move(part, cx);
        assert_eq!(app.view.read(cx).address.hover().as_ref(), Some(&range));
        window.click_at("path", offset, cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무"));
        let side = |dir| ClickOptions::new().with_button(MouseButton::Navigate(dir));
        window.click_with_options("path", side(NavigationDirection::Back), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(original));
        window.click_with_options("path", side(NavigationDirection::Forward), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무"));
        window.press("alt-left", cx);
        window.press("alt-up", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무\설계"));
        window.press("alt-left", cx);
        window.press("alt-right", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무\설계"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn copy_uses_committed_location_and_tabs_stay_interactive_during_a_scan(cx: &mut TestAppContext) {
    let shared = r"\\fileserver\공유자료\승인 도면";
    let app = open(cx, &[LOCAL, shared]);
    let (local, tx) = app.requests.try_recv().unwrap();
    let (_remote, _blocked) = app.requests.try_recv().unwrap();
    tx.try_send(Ok(DirectoryBatch {
        request_id: local.request_id,
        entries: vec![entry(0, "notes")],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    assert!(!app.busy_after_ms(cx, 0));
    assert!(app.busy_after_ms(cx, 250));
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let text = |cx: &gpui_kit::App| {
            app.view
                .read(cx)
                .address
                .read(cx)
                .range_to_bounds(&(0..shared.len()))
                .unwrap()
        };
        let before = text(cx);
        assert!(!window.find("copy").visible());
        // Enter from the empty end of the bar without crossing the path.
        let bar = window.find("path-bar").bounds();
        let title = window.find("title-bar").bounds();
        assert_eq!(title.size.height, px(48.));
        assert_eq!(bar.size.height, px(32.));
        assert_eq!(bar.left() - window.find("tabs").bounds().right(), px(10.));
        assert_eq!(
            window.find("window-controls").bounds().left() - bar.right(),
            px(10.)
        );
        // The frame has a 1px border and a single 12px inset.
        assert_eq!(before.left() - bar.left(), px(13.));
        assert!(before.top() > bar.top() && before.bottom() < bar.bottom());
        window.simulate_mouse_move(gpui_kit::point(bar.right() - px(3.), bar.center().y), cx);
        window.render_frame(cx);
        let copy = window.find("copy");
        assert!(copy.visible());
        assert_eq!(copy.bounds().size, size(px(24.), px(24.)));
        assert!(copy.bounds().top() > bar.top() && copy.bounds().bottom() < bar.bottom());
        let gap = copy.bounds().left() - before.right();
        assert!((gap - px(6.)).abs() <= px(0.5), "gap: {gap:?}");
        assert_eq!(before, text(cx));
        window.simulate_mouse_move(before.center(), cx);
        window.render_frame(cx);
        assert!(window.find("copy").visible());
        assert_eq!(window.find("copy").bounds(), copy.bounds());
        window.simulate_mouse_move(
            gpui_kit::point(before.right() + gap / 2., before.center().y),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find("copy").visible());
        window.hover("copy", cx);
        assert!(window.find("copy").visible());
        window.hover("new", cx);
        assert!(!window.find("copy").visible());
        window.press("ctrl-l", cx);
        window.input(r"C:\unsent", cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            r"C:\unsent"
        );
        assert!(window.try_find("copy").is_none());
        window.press("escape", cx);
        window.simulate_mouse_move(text(cx).center(), cx);
        window.render_frame(cx);
        window.click("copy", cx);
        assert_eq!(*app.copied.borrow(), [PathBuf::from(shared)]);
        let check = window.find("copy");
        assert_eq!(
            check.label(),
            Some(app.view.read(cx).locale.text(text::PATH_COPY_DONE))
        );
        assert_eq!(check.bounds(), copy.bounds());
        window.press("ctrl-1", cx);
        window.render_frame(cx);
        assert!(!app.view.read(cx).feedback.busy());
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert!(window.try_find(("entry", 0_u64)).is_some());
        window.press("ctrl-2", cx);
        let active = app.view.read(cx).tabs.active_tab().unwrap();
        assert!(matches!(active.directory_load(), Some(Load::Pending(_))));
    })
    .unwrap();
}

#[gpui_kit::test]
fn address_hint_keeps_the_path_and_copy_target_in_place(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, WindowAppearance};

    for location in [
        LOCAL.to_owned(),
        format!(r"{}\{}", LOCAL, "긴 경로".repeat(60)),
    ] {
        let app = open(cx, &[location]);
        cx.update_window(app.window.into(), |_, w, cx| {
            for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
                crate::theme::apply(mode, None, cx);
                w.render_frame(cx);
                w.hover("path", cx);
                let end = |cx: &gpui_kit::App| {
                    let input = app.view.read(cx).address.read(cx);
                    let end = input.text().len();
                    input.range_to_bounds(&(end..end)).unwrap()
                };
                let path = end(cx);
                let copy = w.find("copy").bounds();
                assert!(w.try_find("address-key").is_none());
                w.change_modifiers(
                    Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    cx,
                );
                let key = w.find("address-key");
                assert_eq!(key.label(), Some("L"));
                assert!(key.bounds().left() >= copy.right());
                assert!(key.bounds().right() <= w.find("path-bar").bounds().right() - px(12.));
                assert_eq!(end(cx), path);
                assert_eq!(w.find("copy").bounds(), copy);
                w.change_modifiers(Modifiers::default(), cx);
                assert!(w.try_find("address-key").is_none());
                assert_eq!(w.find("copy").bounds(), copy);
                assert_eq!(end(cx), path);
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn confirming_a_lossy_address_does_not_redirect_navigation_or_copy(cx: &mut TestAppContext) {
    use std::os::windows::ffi::OsStringExt;
    let name = std::ffi::OsString::from_wide(&[0x61, 0xd800]);
    let original = PathBuf::from(LOCAL)
        .join("한글 작업 폴더".repeat(24))
        .join(name);
    let app = open(cx, std::slice::from_ref(&original));
    let (initial, _pending) = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-l", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let input = app.view.read(cx).address.read(cx);
        let end = input.text().len();
        let last = input.range_to_bounds(&(end..end)).unwrap();
        window.hover("path", cx);
        let copy = window.find("copy");
        assert!(copy.visible());
        assert!(copy.bounds().left() >= last.right());
        assert!(copy.bounds().right() <= window.find("path-bar").bounds().right() - px(12.));
        window.click("copy", cx);
        assert_eq!(app.view.read(cx).path(), original);
        assert_eq!(
            app.copied.borrow().as_slice(),
            std::slice::from_ref(&original)
        );
    })
    .unwrap();
    let (refresh, _) = app.requests.try_recv().unwrap();
    assert_ne!(initial.request_id, refresh.request_id);
    assert_eq!(
        filesystem::path(refresh.location.as_ref().unwrap()),
        Some(original)
    );
}

#[gpui_kit::test]
fn only_path_links_use_the_hand_cursor(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\업무\도면", r"C:\업무\현재"]);
    let (_, _other) = app.requests.try_recv().unwrap();
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![entry(5, "문서.txt")],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let cursor = |cx: &mut TestAppContext, expected: &str| {
        cx.update_window(app.window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update(|app| assert_eq!(app.debug_state()["windows"][0]["cursor_style"], expected));
    };
    for id in [
        "new".into(),
        ("tab", 1_u64).into(),
        ("close", 1_u64).into(),
        "place-1".into(),
        "toggle-1".into(),
        "sort-name".into(),
        ("entry", 5_u64).into(),
    ] as [gpui_kit::ElementId; 7]
    {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.hover(id, cx);
        })
        .unwrap();
        cursor(cx, "Arrow");
    }
    cx.update_window(app.window.into(), |_, window, cx| {
        window.hover("path", cx);
        window.render_frame(cx);
        window.hover("copy", cx);
    })
    .unwrap();
    cursor(cx, "Arrow");
    cx.update_window(app.window.into(), |_, window, cx| {
        let input = app.view.read(cx).address.read(cx);
        let range = r"C:\".len()..r"C:\업무".len();
        let part = input.range_to_bounds(&range).unwrap().center();
        window.simulate_mouse_move(part, cx);
    })
    .unwrap();
    cursor(cx, "PointingHand");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("ctrl-l", cx);
        window.render_frame(cx);
        window.hover("path", cx);
    })
    .unwrap();
    cursor(cx, "IBeam");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        window.right_click(("entry-name", 5_u64), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (request, send) = app.menus.try_recv().unwrap();
    send.try_send(page(request.request_id, "잠김", false))
        .unwrap();
    cx.run_until_parked();
    let open = cx.update(|cx| app.view.read(cx).locale.text(text::MENU_OPEN));
    for (label, expected) in [(open, "Arrow"), ("잠김", "OperationNotAllowed")] {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.simulate_mouse_move(window.find_by_label(label).bounds().center(), cx);
        })
        .unwrap();
        cursor(cx, expected);
    }
}

#[gpui_kit::test]
fn shares_use_the_server_as_parent_for_menus_and_navigation(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let _local = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-l", cx);
        window.input(r"\\\fileserver\", cx);
        window.press("enter", cx);
    })
    .unwrap();
    let (request, scan) = app.requests.try_recv().unwrap();
    let server = PathBuf::from(r"\\fileserver\");
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()),
        Some(server.clone())
    );
    scan.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: [(3, "공유 자료"), (4, "도면")]
            .map(|(id, name)| DirectoryEntry {
                directory: true,
                ..entry(id, name)
            })
            .into(),
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.right_click(("entry-name", 3_u64), cx);
        window.render_frame(cx);
        let (query, _reply) = app.menus.try_recv().unwrap();
        assert_eq!(query.kind(), MenuKind::Selection);
        let popup = window.find("popup-menu").bounds();
        let copy = window
            .find_by_label(app.view.read(cx).locale.text(text::FILE_COPY_PATH))
            .bounds();
        window.click_at("popup-menu", copy.center() - popup.origin, cx);
        assert_eq!(
            *app.copied.borrow(),
            [server.join("공유 자료"), server.join("도면")]
        );
        window.render_frame(cx);
        window.double_click(("entry-name", 3_u64), cx);
        assert_eq!(app.view.read(cx).path(), server.join("공유 자료"));
        window.press("alt-up", cx);
        assert_eq!(app.view.read(cx).path(), server);
    })
    .unwrap();
}
