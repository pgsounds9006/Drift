use super::*;

#[gpui_kit::test]
fn native_tree_and_list_resolve_the_same_child(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    for root in [LOCAL, r"\\host\", r"\\host\share"] {
        let parent = PathBuf::from(root);
        let request = ListDirectory {
            request_id: 17,
            location: Some(filesystem::location(&parent)),
        };
        let mut entries = vec![DirectoryEntry {
            directory: true,
            hidden: true,
            ..entry(3, "공유 자료")
        }];
        if root != r"\\host\" {
            entries.push(entry(4, "메모.txt"));
        }
        let snapshot =
            crate::listing::append_sorted(Default::default(), entries.clone(), Default::default())
                .unwrap();
        let expected = parent.join("공유 자료");
        for row in snapshot.iter() {
            let target = row.resolve_location(&parent);
            assert_eq!(target.as_ref(), (row.ordinal == 3).then_some(&expected));
        }
        for cached in [None, Some(snapshot)] {
            let fresh = cached.is_none();
            let read = app.view.update(cx, |view, _| {
                view.host.list_locations(request.clone(), cached)
            });
            if fresh {
                scan(&app, entries.clone());
            }
            assert!(app.requests.is_empty());
            let children = smol::block_on(read).unwrap();
            assert_eq!(children.len(), 1);
            assert_eq!(children[0].path, expected);
            assert!(children[0].hidden);
        }
    }
}

#[gpui_kit::test]
fn sidebar_double_click_navigates_once_and_toggles_the_branch(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.double_click("place-1", cx);
        window.render_frame(cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    let (_list, list) = app.requests.try_recv().unwrap();
    let (_branch, branch) = app.requests.try_recv().unwrap();
    assert!(app.requests.is_empty());
    assert!(!list.is_closed() && !branch.is_closed());
    cx.update_window(app.window.into(), |_, window, cx| {
        window.double_click("place-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(false));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
    cx.run_until_parked();
    assert!(branch.is_closed());
    cx.update_window(app.window.into(), |_, window, cx| {
        window.double_click("place-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
        window.press("left", cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(false));
        window.press("right", cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
}

#[gpui_kit::test]
fn tree_expansion_is_independent_of_navigation_and_cancels_hidden_work(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let label = window.find("place-1").bounds();
        let icon = window.find("place-icon");
        assert!(icon.visible() && !window.find("place-arrow").visible());
        window.hover("place-1", cx);
        let arrow = window.find("place-arrow");
        assert!(arrow.visible() && !window.find("place-icon").visible());
        assert_eq!(icon.bounds(), arrow.bounds());
        assert_eq!(window.find("place-1").bounds(), label);
        let toggle = window.find("toggle-1").bounds();
        window.hover("toggle-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").bounds(), toggle);
        assert!(!window.painted_quads().iter().any(|quad| {
            quad.bounds == toggle.scale(window.scale_factor())
                && quad.background.as_solid().is_some_and(|color| color.a > 0.)
        }));
        window.click("toggle-1", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
    })
    .unwrap();
    cx.run_until_parked();
    let (root, reply) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(root.location.as_ref().unwrap()),
        Some(PathBuf::from(LOCAL))
    );
    let folder = DirectoryEntry {
        directory: true,
        hidden: true,
        ..entry(1, "자료")
    };
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: root.request_id,
            entries: vec![
                entry(0, "숨겨야 할 파일"),
                folder,
                DirectoryEntry {
                    directory: true,
                    hidden: true,
                    system_managed: true,
                    ..entry(2, "보호 폴더")
                },
            ],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let child = PathBuf::from(LOCAL).join("자료");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
        window.hover("path", cx);
        assert!(window.within("toggle-1").find("place-arrow").visible());
        assert!(!window.within("toggle-1").find("place-icon").visible());
        let paths = &app.view.read(cx).tree.paths;
        assert_eq!(paths.len(), 2);
        let id = paths.iter().find(|(_, p)| **p == child).unwrap().0.clone();
        assert!(app.view.read(cx).tree.hidden.contains(&id));
        let parent_row = window.find("place-1").bounds();
        let child_row = window
            .find(gpui_kit::SharedString::from(format!("place-{id}")))
            .bounds();
        let indent = child_row.left() - parent_row.left();
        let icon_width = window
            .within("toggle-1")
            .find("place-icon")
            .bounds()
            .size
            .width;
        assert!(indent > px(0.) && indent <= icon_width * 0.5);
        assert_eq!(child_row.top(), parent_row.bottom());
        assert_eq!(child_row.size.height, px(26.));
        window.click(gpui_kit::SharedString::from(format!("place-{id}")), cx);
        assert_eq!(app.view.read(cx).path(), child);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("toggle-{id}")), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (_list, list_reply) = app.requests.try_recv().unwrap();
    let (_branch, late) = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("toggle-1", cx);
        window.hover("path", cx);
        assert!(window.within("toggle-1").find("place-icon").visible());
        assert!(!window.within("toggle-1").find("place-arrow").visible());
    })
    .unwrap();
    cx.run_until_parked();
    assert!(late.is_closed());
    assert!(!list_reply.is_closed());
    cx.update(|cx| {
        assert_eq!(app.view.read(cx).path(), child);
        assert_eq!(app.view.read(cx).tree.paths.len(), 1);
        assert!(app.view.read(cx).tree.hidden.is_empty());
    });
}

#[gpui_kit::test]
fn server_hints_follow_place_and_visibility_changes_without_painting(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    app.view.update(cx, |view, cx| {
        view.settings.values.hide_tree_paths = true;
        view.host.places = crate::places::Places::new(vec![
            PathBuf::from(r"\\office\"),
            PathBuf::from(r"\\other\share"),
        ]);
        view.host.server_hints = |_| panic!("no lookup while paths are hidden");
        view.tree.replace_places(&view.host.places, cx);
    });
    cx.run_until_parked();
    app.view.update(cx, |view, cx| {
        assert!(view.tree.server_hint("office").is_none());
        view.host.server_hints = |hosts| {
            assert_eq!(hosts, ["office"]);
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(drift_core::v1::ServerAddresses {
                host: hosts[0].clone(),
                addresses: vec!["192.0.2.1".into()],
            })
            .unwrap();
            Some(rx)
        };
        view.settings.values.hide_tree_paths = false;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            app.view.read(cx).tree.server_hint("office"),
            Some("192.0.2.1")
        );
    });
}

#[gpui_kit::test]
fn tree_probes_follow_hover_then_viewport_and_never_replace_the_listing(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (queue, probes) = async_channel::unbounded();
    app.view.update(cx, |view, _| {
        view.host.child_probe = Rc::new(move |folder| {
            let path = filesystem::path(&folder).unwrap();
            let (tx, rx) = async_channel::bounded(1);
            queue.try_send((path, tx)).unwrap();
            Box::pin(async move {
                drift_core::v1::ChildProbeResult {
                    outcome: rx
                        .recv()
                        .await
                        .ok()
                        .map(drift_core::v1::child_probe_result::Outcome::HasChildren),
                }
            })
        });
    });
    let children = (0..48).map(|i| DirectoryEntry {
        directory: true,
        ..entry(i, &format!("d{i:02}"))
    });
    scan(&app, children.chain([entry(48, "file.txt")]).collect());
    cx.run_until_parked();
    let root = PathBuf::from(LOCAL);
    let (first, release) = probes.try_recv().unwrap();
    let (second, wait) = probes.try_recv().unwrap();
    assert_eq!(first, root.join("d00"));
    assert_eq!(second, root.join("d01"));
    assert!(probes.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).active().rows.len(), 49);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        app.requests.is_empty(),
        "expansion reuses the completed tab"
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.hover("place-9", cx);
        assert!(w.within("toggle-9").find("place-icon").visible());
        assert!(!w.within("toggle-9").find("place-arrow").visible());
    })
    .unwrap();
    release.try_send(false).unwrap();
    cx.run_until_parked();
    let (hovered, answer) = probes.try_recv().unwrap();
    assert_eq!(hovered, root.join("d06"));
    answer.try_send(true).unwrap();
    cx.run_until_parked();
    let (third, busy) = probes.try_recv().unwrap();
    assert_eq!(third, root.join("d02"));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.hover("place-9", cx);
        assert!(w.within("toggle-9").find("place-arrow").visible());
        w.hover("place-3", cx);
        assert!(w.try_find("toggle-3").is_none());
        assert!(w.within("place-3").find("place-icon").visible());
        w.hover("path", cx);
        w.scroll(
            "places",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-690.))),
            cx,
        );
        w.render_frame(cx);
    })
    .unwrap();
    wait.try_send(false).unwrap();
    cx.run_until_parked();
    let (visible, visible_reply) = probes.try_recv().unwrap();
    cx.update(|cx| {
        let tree = &app.view.read(cx).tree;
        let viewport = tree.layout.scroll.bounds();
        let bounds = |path: &PathBuf| {
            let (id, _) = tree.paths.iter().find(|(_, p)| *p == path).unwrap();
            let index = tree.state.read(cx).index_of(id).unwrap();
            tree.layout.visible_bounds(index).unwrap()
        };
        assert!(bounds(&root.join("d03")).bottom() <= viewport.top());
        let row = bounds(&visible);
        assert!(
            row.bottom() > viewport.top() && row.top() < viewport.bottom(),
            "{visible:?} {row:?} {viewport:?}"
        );
    });
    let mut seen = std::collections::HashSet::from([first, second, hovered, third, visible]);
    busy.try_send(false).unwrap();
    visible_reply.try_send(false).unwrap();
    cx.run_until_parked();
    while let Ok((path, reply)) = probes.try_recv() {
        assert!(seen.insert(path), "a folder must only be checked once");
        reply.try_send(false).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(seen.len(), 48);
    assert!(app.requests.is_empty());
}

#[gpui_kit::test]
fn empty_branches_hide_the_arrow_only_after_success_and_refresh_allows_retry(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (root, reply) = app.requests.try_recv().unwrap();
    for complete in [false, true] {
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: root.request_id,
                entries: if complete {
                    vec![]
                } else {
                    vec![entry(1, "file")]
                },
                complete,
            }))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.hover("place-1", cx);
            if complete {
                assert!(w.try_find("toggle-1").is_none());
                assert!(w.try_find("place-arrow").is_none());
                assert!(w.find("place-icon").visible());
                let tree = app.view.read(cx).tree.state.read(cx);
                assert!(!tree.entry(0).unwrap().is_expanded());
                assert_eq!(
                    tree.entry(1).unwrap().item().id.as_ref(),
                    crate::tree::TRASH
                );
                assert!(tree.entry(2).is_none());
                w.click("place-icon", cx);
                assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
            } else {
                assert_eq!(w.find("toggle-1").expanded(), Some(true));
            }
        })
        .unwrap();
    }
    cx.run_until_parked();
    let _navigation = app.requests.try_recv().unwrap();
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("f5", cx);
        w.render_frame(cx);
        assert_eq!(w.find("toggle-1").expanded(), Some(false));
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let _refresh = app.requests.try_recv().unwrap();
    let (_, retry) = app.requests.try_recv().unwrap();
    assert!(app.requests.is_empty());
    retry
        .try_send(Err(drift_core::v1::DirectoryError::AccessDenied))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("toggle-1").expanded(), Some(true));
        let tree = app.view.read(cx).tree.state.read(cx);
        assert!(tree.entry(1).unwrap().is_disabled());
    })
    .unwrap();
}

fn expand_two_levels(cx: &mut TestAppContext, app: &Fixture) {
    for toggle in ["toggle-1", "toggle-7"] {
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
                entries: (0..48)
                    .map(|i| DirectoryEntry {
                        directory: true,
                        ..entry(i, &format!("Folder{i:02}"))
                    })
                    .collect(),
                complete: true,
            }))
            .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn paste_updates_the_expanded_branch_without_collapsing_surviving_children(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    expand_two_levels(cx, &app);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click("place-1", cx);
        w.render_frame(cx);
        let paste = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_PASTE))
            .bounds();
        w.click_at(
            "popup-menu",
            paste.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
    })
    .unwrap();
    let (request, send) = app.transfers.try_recv().unwrap();
    assert_eq!(request, paste_request(LOCAL, None));
    send.try_send(drift_core::v1::TransferResult {
        result: Some(ActionResult::completed()),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    let (scan, reply) = app.requests.try_recv().unwrap();
    assert_eq!(scan.location, Some(filesystem::location(LOCAL.as_ref())));
    assert!(app.requests.is_empty());
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: scan.request_id,
            complete: true,
            entries: ["Added", "Folder04"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| DirectoryEntry {
                    directory: true,
                    ..entry(i as u64, name)
                })
                .collect(),
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let tree = &app.view.read(cx).tree;
        assert_eq!(
            tree.state.read(cx).entry(1).unwrap().item().label.as_ref(),
            "Added"
        );
        assert_eq!(w.find("toggle-7").expanded(), Some(true));
        assert_eq!(tree.paths.len(), 1 + 2 + 48);
    })
    .unwrap();
}

#[gpui_kit::test]
fn sticky_parents_scroll_through_and_collapse_in_place(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    expand_two_levels(cx, &app);
    cx.update_window(app.window.into(), |_, w, cx| {
        let delta = |y| gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(y)));
        w.render_frame(cx);
        let root = w.find("toggle-1").bounds();
        assert!(w.try_find("sticky-1").is_none());
        w.scroll("places", delta(-335.), cx);
        w.render_frame(cx);
        let parent = w.find("sticky-7").bounds();
        assert_eq!(w.find("sticky-1").bounds().top(), root.top());
        assert_eq!(parent.top(), root.bottom());
        w.hover("path", cx);
        assert!(w.within("sticky-1").find("place-arrow").visible());
        assert!(w.within("sticky-7").find("place-arrow").visible());
        assert!(!w.within("sticky-7").find("place-icon").visible());
        // The previous sibling must be below its fixed parent, not behind it.
        w.press("up", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).tree.state.read(cx).selected_index(),
            Some(4)
        );
        assert!(w.find("toggle-6").bounds().top() >= root.bottom());
        w.scroll("places", delta(-300.), cx);
        w.render_frame(cx);
        let scroll = app.view.read(cx).tree.layout.scroll.clone();
        let before = scroll.offset().y;
        w.scroll("sticky-7", delta(-80.), cx);
        w.render_frame(cx);
        assert!(scroll.offset().y < before);
        assert_eq!(w.find("sticky-7").bounds(), parent);
        w.scroll("sticky-1", delta(-1250.), cx);
        w.render_frame(cx);
        assert!(w.try_find("sticky-7").is_none());
        w.scroll("sticky-1", delta(1250.), cx);
        w.render_frame(cx);
        assert_eq!(w.find("sticky-7").bounds(), parent);
        let arrow = w.within("sticky-7").find("toggle-7").bounds();
        w.click_at("sticky-7", arrow.center() - parent.origin, cx);
        w.render_frame(cx);
        assert!(w.try_find("sticky-7").is_none());
        assert_eq!(w.find("toggle-7").expanded(), Some(false));
        assert_eq!(w.find("toggle-7").bounds().top(), parent.top());
        assert_eq!(app.view.read(cx).tree.paths.len(), 49);
        w.click_at("sticky-1", root.center() - root.origin, cx);
        w.render_frame(cx);
        assert!(w.try_find("sticky-1").is_none());
        assert_eq!(w.find("toggle-1").expanded(), Some(false));
        assert_eq!(w.find("toggle-1").bounds(), root);
        assert_eq!(app.view.read(cx).tree.paths.len(), 1);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn sticky_parents_keep_the_nearest_branch_in_a_short_pane(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    expand_two_levels(cx, &app);
    // Half the viewport fits either parent individually, but not their stack.
    cx.simulate_window_resize(app.window.into(), size(px(800.), px(200.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let top = w.find("toggle-1").bounds().top();
        w.scroll(
            "places",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-335.))),
            cx,
        );
        w.render_frame(cx);
        assert!(w.try_find("sticky-1").is_none());
        assert_eq!(w.find("sticky-7").bounds().top(), top);
        w.double_click("place-7", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).path(),
            PathBuf::from(LOCAL).join("Folder04")
        );
        assert_eq!(w.find("toggle-7").expanded(), Some(false));
        assert!(w.find("toggle-7").bounds().top() >= w.find("sticky-1").bounds().bottom());
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(app.requests.len(), 1);
}
