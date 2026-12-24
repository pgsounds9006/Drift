use super::*;
use crate::shortcuts::Store;
use drift_core::v1::{MoveTab, event::Action};

#[gpui_kit::test]
fn app_quit_saves_latest_bounds_before_the_window_is_released(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("shortcuts.pb"));
    let app = open(cx, &[LOCAL]);
    let placement = crate::window_state::Placement::from_store(&store).unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        app.view
            .update(cx, |view, cx| view.track_placement(placement, window, cx));
    })
    .unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(764.), px(481.)));
    cx.run_until_parked();
    cx.quit();
    let saved = store
        .sibling::<drift_core::v1::WindowPlacement>("window.pb")
        .read(|_| true)
        .unwrap();
    assert_eq!((saved.width, saved.height), (764, 481));
}

#[gpui_kit::test]
fn restart_matches_a_hidden_expanded_branch_to_its_registered_occurrence(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    let app = open_with_store(cx, &[LOCAL], store());
    scan(&app, vec![]);
    cx.run_until_parked();
    let folder = r"D:\Same";
    let child = || {
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "child")
        }]
    };
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(folder.as_ref(), 0, cx);
            view.put_shortcut(folder.as_ref(), 1, cx);
            view.create_group(0, true, vec![2], w, cx);
        });
        w.press("escape", cx);
        app.view.update(cx, |view, cx| {
            view.update_group(
                3,
                |g| {
                    g.name = "도면".into();
                    g.color = 3;
                },
                cx,
            );
            view.create_group(3, false, vec![2], w, cx);
            // Deliver the real writer's replies before the test scheduler
            // starts waiting for them on the UI thread.
            view.host.shortcuts.as_mut().unwrap().flush();
        });
        w.press("escape", cx);
        w.render_frame(cx);
        w.click("toggle-3", cx);
    })
    .unwrap();
    cx.run_until_parked();
    scan(&app, child());
    cx.run_until_parked();
    let saved = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("toggle-2").expanded(), Some(false));
            assert_eq!(w.find("toggle-3").expanded(), Some(true));
            w.click(("location-group", 4_u64), cx);
            w.click(("section-bar", 3_u64), cx);
            app.view.update(cx, |view, _| {
                let branches = view.tree.saved_branches();
                assert_eq!(branches.len(), 1);
                assert_eq!(branches[0].shortcut_id, 2);
                view.flush_tabs();
                drop(view.host.shortcuts.take());
                view.tree.snapshot()
            })
        })
        .unwrap();
    let next = open_with_store(cx, &[] as &[&str], store());
    cx.run_until_parked();
    assert_eq!(next.requests.len(), 2);
    for _ in 0..2 {
        let (request, reply) = next.requests.try_recv().unwrap();
        let path = filesystem::path(request.location.as_ref().unwrap()).unwrap();
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                complete: true,
                entries: if path == std::path::Path::new(folder) {
                    child()
                } else {
                    vec![]
                },
            }))
            .unwrap();
    }
    cx.run_until_parked();
    // A notification while the section is collapsed still belongs to the
    // expanded copy. The other registration must stay closed.
    cx.update(|cx| {
        next.view.update(cx, |view, cx| {
            view.update_directory(crate::platform::path_key(folder.as_ref()), None, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(next.requests.len(), 1);
    scan(
        &next,
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "updated")
        }],
    );
    cx.run_until_parked();
    cx.update_window(next.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(next.view.read(cx).tree.snapshot(), saved);
        next.view
            .update(cx, |view, _| drop(view.host.shortcuts.take()));
        let bar = ("section-bar", 3_u64);
        assert_eq!(w.find(bar).label(), Some("도면"));
        assert_eq!(w.find(bar).expanded(), Some(false));
        assert!(w.try_find(("location-group", 4_u64)).is_none());
        w.click(bar, cx);
        w.render_frame(cx);
        assert!(w.try_find("place-3").is_none());
        w.click(("location-group", 4_u64), cx);
        w.render_frame(cx);
        assert_eq!(w.find("toggle-2").expanded(), Some(false));
        assert_eq!(w.find("toggle-3").expanded(), Some(true));
        assert!(
            next.view
                .read(cx)
                .tree
                .paths
                .values()
                .any(|path| path.ends_with("updated"))
        );
        assert!(next.requests.is_empty());
        w.click("place-3", cx);
        w.press("f2", cx);
        w.press("delete", cx);
        assert!(next.view.read(cx).rename.edit().is_none());
        assert!(next.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_drive_present_at_startup_keeps_both_saved_registrations(cx: &mut TestAppContext) {
    use crate::{places::Drives, platform};
    use drift_core::v1::{ExpandedBranch, Shortcuts};
    use prost::Message;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let root = platform::encode(r"c:\WORK".as_ref());
    let saved = Shortcuts {
        folders: vec![root.clone(), root.clone()],
        ..Default::default()
    };
    std::fs::write(&file, saved.encode_to_vec()).unwrap();
    let app = open_with_store(cx, &[r"D:\Other"], Some(Store::new(file)));
    let _initial = app.requests.try_recv().unwrap();
    let child = platform::encode(r"C:\WORK\Child".as_ref());
    let branches = [1, 2, 3].map(|shortcut_id| ExpandedBranch {
        root: Some(root.clone()),
        descendants: if shortcut_id == 1 {
            vec![child.clone()]
        } else {
            vec![]
        },
        shortcut_id,
    });
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            assert_eq!(view.tree.shortcut_count(), 0);
            view.tree.resume_branches(&branches, &view.host, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(app.requests.len(), 2);
    for _ in 0..2 {
        scan(
            &app,
            vec![DirectoryEntry {
                directory: true,
                ..entry(0, "Child")
            }],
        );
    }
    cx.run_until_parked();
    assert_eq!(app.requests.len(), 1);
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.replace_drives(Drives::default(), cx);
            assert_eq!(view.tree.snapshot(), saved);
            assert_eq!(view.tree.shortcut_count(), 2);
            let restored = view.tree.saved_branches();
            assert_eq!(restored.len(), 2);
            assert_eq!(restored[0].shortcut_id, 1);
            assert_eq!(restored[0].descendants.len(), 1);
            assert_eq!(restored[1].shortcut_id, 2);
            assert!(restored[1].descendants.is_empty());
        });
    });
}

#[gpui_kit::test]
fn folder_order_and_widths_follow_the_path_across_restart(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    let app = open_with_store(cx, &[LOCAL], store());
    scan(&app, vec![entry(1, "notes.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let handle = w.find("resize-sort-name").bounds().center();
        w.drag(handle, handle + gpui_kit::point(px(38.), px(0.)), cx);
        app.view.update(cx, |v, cx| {
            v.sort(crate::listing::Column::Size, cx);
            v.sort(crate::listing::Column::Size, cx);
            v.settings = Default::default();
        });
    })
    .unwrap();
    let next = open_with_store(cx, &[r"C:\OtherFolder", LOCAL], store());
    cx.update(|cx| {
        let view = next.view.read(cx);
        for (_, listing) in view.tabs.entries() {
            let local = listing.folder_key == crate::platform::path_key(LOCAL.as_ref());
            assert_eq!(listing.sort.column == crate::listing::Column::Size, local);
            assert_eq!(listing.sort.descending, local);
            assert_eq!(
                view.settings
                    .columns_for(&listing.folder_key)
                    .name_width
                    .is_some(),
                local
            );
        }
    });
}

#[gpui_kit::test]
fn old_window_reopens_empty_search_and_links_history_to_a_later_tab(cx: &mut TestAppContext) {
    use drift_core::v1::SavedTabs;
    use prost::Message;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tabs.pb");
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    // Frozen v1 wire data in creation order. Display order is History, C, D, Search.
    // History returns to D, while the empty search's original caller was closed.
    let old = b"\x0a\x0b\x08\x01\x12\x07\x1a\x05\x0a\x03C:\\\
                 \x0a\x0d\x08\x03\x12\x07\x1a\x05\x0a\x03E:\\\x1a\x00\
                 \x0a\x0d\x12\x07\x1a\x05\x0a\x03D:\\\x20\x03\x28\x01\
                 \x0a\x0b\x08\x02\x12\x07\x1a\x05\x0a\x03D:\\";
    std::fs::write(&path, old).unwrap();
    let first = open_with_store(cx, &[] as &[&str], store());
    cx.update(|cx| {
        first.view.update(cx, |v, _| {
            assert!(v.is_recent() && v.tabs.ordered().len() == 4);
            assert_eq!(v.tabs.ordered()[3].search().unwrap().query, "");
            assert_eq!(v.tabs.ordered()[3].return_to, None);
            v.flush_tabs();
        });
    });
    assert!(first.requests.is_empty() && first.searches.is_empty());
    let current = std::fs::read(&path).unwrap();
    assert_eq!(SavedTabs::decode(current.as_slice()).unwrap().tabs.len(), 4);
    let next = open_with_store(cx, &[] as &[&str], store());
    cx.update_window(next.window.into(), |_, w, cx| {
        w.press("ctrl-w", cx);
        let v = next.view.read(cx);
        assert_eq!(v.path(), PathBuf::from(r"D:\"));
        assert_eq!(next.requests.len(), 1);
        w.press("ctrl-3", cx);
        assert!(next.view.read(cx).active().search().is_some());
        w.press("ctrl-t", cx);
        assert_eq!(next.view.read(cx).path(), PathBuf::from(r"E:\"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn invalid_or_ambiguous_tabs_cannot_overwrite_the_saved_file(cx: &mut TestAppContext) {
    use drift_core::v1::{SavedTab, SavedTabs};
    use prost::Message;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tabs.pb");
    let tab = SavedTab {
        content: Some(drift_core::v1::saved_tab::Content::Navigation(
            drift_core::v1::SavedNavigation {
                location: Some(filesystem::location(LOCAL.as_ref())),
                ..Default::default()
            },
        )),
        ..Default::default()
    };
    let duplicate = SavedTabs {
        tabs: vec![tab.clone(), tab],
        active_position: 0,
        ..Default::default()
    }
    .encode_to_vec();
    let mixed = b"\x0a\x0d\x12\x07\x1a\x05\x0a\x03C:\\\x1a\x00\x28\x01";
    // An old analysis without a source remains invalid, and
    // future session kinds must still leave the stored bytes untouched.
    let missing_source = b"\x32\x02\x6a\x00";
    let unknown = b"\x32\x03\xfa\x07\x00";
    for corrupt in [duplicate.as_slice(), mixed, missing_source, unknown] {
        std::fs::write(&path, corrupt).unwrap();
        let app = open_with_store(
            cx,
            &[] as &[&str],
            Some(Store::new(dir.path().join("shortcuts.pb"))),
        );
        cx.update_window(app.window.into(), |_, w, cx| {
            assert_eq!(app.view.read(cx).tabs.ordered().len(), 1);
            w.press("ctrl-t", cx);
            assert!(!app.view.read(cx).tabs.can_save());
        })
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);
    }
}

#[gpui_kit::test]
fn a_search_burst_saves_one_current_window_after_input_settles(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("shortcuts.pb"));
    let mut tabs = store.sibling::<drift_core::v1::SavedTabs>("tabs.pb");
    let app = open_with_store(cx, &[LOCAL], Some(store));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("견", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 150);
    cx.update_window(app.window.into(), |_, w, cx| w.input("적", cx))
        .unwrap();
    app.busy_after_ms(cx, 150);
    assert!(tabs.snapshot().unwrap().is_none());

    // A resize does not schedule another save. The snapshot should still
    // include it, even though it happened after the last keystroke.
    cx.update(|cx| app.view.update(cx, |v, _| v.panes.tree = px(252.)));
    app.busy_after_ms(cx, 100);
    let saved = tabs.read(|_| true).unwrap();
    assert_eq!(saved.tree_width, 252);
    let state = saved.resume().unwrap();
    assert_eq!(state.active_tab().unwrap().search().unwrap().query, "견적");
}

#[gpui_kit::test]
fn restart_keeps_duplicates_order_and_search_origin_without_scanning_inactive_tabs(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    let app = open_with_store(cx, &[LOCAL, r"\\server\share", LOCAL], store());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-1", cx);
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("견적", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, cx| {
            let tab_id = v.tabs.active_id();
            v.dispatch(Action::MoveTab(MoveTab { tab_id, gap: 1 }), w, cx);
            // Close immediately, before the delayed write has started.
            v.flush_tabs();
        });
    })
    .unwrap();

    let next = open_with_store(cx, &[] as &[&str], store());
    cx.update_window(next.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let v = next.view.read(cx);
        assert_eq!(v.tabs.ordered().len(), 4);
        assert_eq!(v.tabs.active_id(), v.tabs.ordered()[1].id);
        let dormant = &v.tabs.ordered()[2];
        assert!(matches!(dormant.directory_load(), Some(Load::Dormant(_))));
        let read = drift_core::v1::read_resource::Query::Tab(drift_core::v1::ReadTabContext {
            tab: Some(drift_core::v1::TabRef {
                window_id: "restored".into(),
                tab_id: dormant.id,
            }),
        });
        let result = crate::context::finish(v.capture("restored", Some(read)));
        let Some(drift_core::v1::context_result::Outcome::Context(snapshot)) = result.outcome
        else {
            panic!()
        };
        assert_eq!(snapshot.tab.unwrap().tab_id, dormant.id);
        assert!(matches!(
            snapshot.selection.unwrap().state,
            Some(drift_core::v1::context_selection::State::Unavailable(_))
        ));
        assert_eq!(v.tabs.active_id(), v.tabs.ordered()[1].id);
        assert_eq!(
            v.active()
                .field
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .value()
                .as_ref(),
            "견적"
        );
        assert!(next.requests.is_empty());
    })
    .unwrap();
    next.busy_after_ms(cx, 180);
    assert_eq!(next.searches.try_recv().unwrap().0.query, "견적");
    cx.update_window(next.window.into(), |_, w, cx| {
        w.press("ctrl-w", cx);
        let v = next.view.read(cx);
        assert_eq!(v.tabs.active_id(), v.tabs.ordered()[0].id);
        assert_eq!(v.path(), PathBuf::from(LOCAL));
        assert_eq!(next.requests.len(), 1);
        w.press("ctrl-2", cx);
        assert_eq!(next.view.read(cx).path(), PathBuf::from(r"\\server\share"));
        w.press("ctrl-3", cx);
        assert_eq!(next.view.read(cx).path(), PathBuf::from(LOCAL));
        assert_eq!(next.requests.len(), 3);
        w.press("ctrl-1", cx);
        assert_eq!(next.requests.len(), 3);
    })
    .unwrap();
}

#[gpui_kit::test]
fn folder_order_applies_to_open_and_new_tabs_without_reversing_groups_or_losing_selection(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    let app = open_with_store(cx, &[LOCAL, LOCAL], store());
    let items = || {
        vec![
            entry(1, "a"),
            DirectoryEntry {
                directory: true,
                ..entry(2, "b")
            },
            entry(3, "c"),
        ]
    };
    scan(&app, items());
    scan(&app, items());
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(!app.view.read(cx).active().rows[0].directory);
        w.click(("entry-name", 1_u64), cx);
        w.click("settings", cx);
        w.render_frame(cx);
        w.click("drift://settings/files", cx);
        w.render_frame(cx);
        w.click("folders-first", cx);
        w.press("escape", cx);
        app.view.update(cx, |v, cx| {
            // Join the real writer before advancing GPUI's deterministic
            // scheduler. New tabs below must use the persisted preference.
            v.settings = Default::default();
            v.settings = crate::settings::Settings::load(store().as_ref());
            assert!(v.settings.values.folders_first);
            v.sort(crate::listing::Column::Name, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let v = app.view.read(cx);
        assert!(
            v.tabs
                .entries()
                .map(|(_, list)| list)
                .all(|l| l.rows[0].directory)
        );
        assert_eq!(v.active().rows[1].ordinal, 3);
        assert_eq!(v.active().selection.single(), Some(1));
        w.press("ctrl-t", cx);
        scan(&app, items());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(app.view.read(cx).active().rows[0].directory));
}

#[gpui_kit::test]
fn restart_expands_only_matching_children_under_the_original_root(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = || Some(Store::new(dir.path().join("shortcuts.pb")));
    let folders = || {
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "first")
        }]
    };
    let app = open_with_store(cx, &[LOCAL], store());
    scan(&app, folders());
    cx.run_until_parked();
    let toggle = |index: usize, cx: &mut TestAppContext| {
        cx.update(|cx| {
            app.view.update(cx, |v, cx| {
                let id = v
                    .tree
                    .state
                    .read(cx)
                    .entry(index)
                    .unwrap()
                    .item()
                    .id
                    .clone();
                v.tree.toggle(&id, &v.host, cx);
            })
        });
        cx.run_until_parked();
        if !app.requests.is_empty() {
            scan(&app, folders());
            cx.run_until_parked();
        }
    };
    toggle(0, cx);
    toggle(1, cx);
    cx.update(|cx| app.view.update(cx, |v, _| v.flush_tabs()));
    let again = open_with_store(cx, &[] as &[&str], store());
    for _ in 0..3 {
        if again.requests.is_empty() {
            break;
        }
        scan(&again, folders());
        cx.run_until_parked();
    }
    cx.update(|cx| {
        let v = again.view.read(cx);
        let paths: Vec<_> = v.tree.expanded_paths(cx).collect();
        assert_eq!(
            paths,
            [
                std::path::Path::new(LOCAL),
                std::path::Path::new(r"C:\work\first")
            ]
        );
    });
}
