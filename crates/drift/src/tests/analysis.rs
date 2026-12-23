use super::*;
use drift_core::v1::{
    AnalysisNode, AnalysisProgress, AnalysisRoot, AnalyzeFolders, FolderAnalysisEvent, FolderSize,
    FolderTotals, IndexCoverage, IndexOmission, folder_analysis_event::Update,
    index_coverage::Freshness,
};
use drift_core::v1::{EntryIdentity, FolderMeasurement};
use gpui_kit::WindowAppearance;

type Call = (AnalyzeFolders, async_channel::Sender<FolderAnalysisEvent>);

fn mock_analysis(app: &Fixture, cx: &mut TestAppContext) -> async_channel::Receiver<Call> {
    let (request, rx) = async_channel::unbounded();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            view.host.analyze = Box::new(move |folders| {
                let (tx, events) = async_channel::bounded(4);
                request.try_send((folders, tx)).unwrap();
                Ok(events)
            });
        })
    });
    rx
}

fn choose(app: &Fixture, cx: &mut TestAppContext, target: gpui_kit::ElementId, background: bool) {
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click(target, cx);
        w.render_frame(cx);
        let popup = w.find("popup-menu").bounds();
        let label = if background {
            text::MENU_ANALYZE_HERE
        } else {
            text::MENU_ANALYZE
        };
        let row = w
            .find_by_label(app.view.read(cx).locale.text(label))
            .bounds();
        w.click_at("popup-menu", row.center() - popup.origin, cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn complete(
    request: &AnalyzeFolders,
    target_index: u32,
    root: FolderSize,
    children: Vec<FolderSize>,
) -> FolderAnalysisEvent {
    let tree = AnalysisRoot {
        target: Some(request.folders[target_index as usize].clone()),
        observed_unix_ms: 1_750_000_000_000,
        nodes: std::iter::once(root)
            .chain(children)
            .map(|size| AnalysisNode {
                parent_id: 0,
                size: Some(size),
            })
            .collect(),
        ..Default::default()
    };
    FolderAnalysisEvent {
        request_id: request.request_id,
        target_index,
        update: Some(Update::Tree(tree)),
    }
}

fn progress(
    request_id: u64,
    target_index: u32,
    visited: u64,
    measurements: Vec<FolderMeasurement>,
) -> FolderAnalysisEvent {
    FolderAnalysisEvent {
        request_id,
        target_index,
        update: Some(Update::Progress(AnalysisProgress {
            visited,
            measurements,
        })),
    }
}

fn sample(bytes: u64) -> FolderSize {
    FolderSize {
        subtree: Some(FolderTotals {
            logical_bytes: bytes,
            files: 1,
            folders: 0,
        }),
        direct: Some(FolderTotals {
            logical_bytes: bytes,
            files: 1,
            folders: 0,
        }),
        coverage: Some(IndexCoverage {
            freshness: Freshness::Current.into(),
            omissions: vec![],
        }),
        ..Default::default()
    }
}

#[gpui_kit::test]
fn analysis_tab_keeps_its_request_and_fits_both_themes(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(
        &app,
        vec![
            DirectoryEntry {
                directory: true,
                ..entry(1, "자료")
            },
            entry(2, "file"),
        ],
    );
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-a"]);
    choose(&app, cx, ("entry-name", 1_u64).into(), false);
    let (request, tx) = calls.try_recv().unwrap();
    assert_eq!(request.folders.len(), 1);
    assert_eq!(request.folders[0].kind(), ItemKind::Folder);
    assert_eq!(
        request.folders[0].path,
        Some(crate::platform::encode(
            PathBuf::from(LOCAL).join("자료").as_os_str()
        ))
    );
    keys(&app, cx, &["ctrl-1"]);
    assert_eq!(selected(&app, cx).len(), 2);
    tx.try_send(FolderAnalysisEvent {
        request_id: request.request_id + 1,
        target_index: 0,
        update: Some(Update::Failed(1)),
    })
    .unwrap();
    tx.try_send(progress(request.request_id, 0, 49, vec![]))
        .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-2"]);
    cx.update(|cx| assert_eq!(app.view.read(cx).active().analysis().unwrap().visited, 49));
    let mut root = sample(12288);
    root.direct = sample(2048).direct;
    root.coverage
        .as_mut()
        .unwrap()
        .omissions
        .push(IndexOmission::Unavailable.into());
    let children = (1..=10)
        .map(|n| FolderSize {
            folder_id: n,
            name: Some(crate::platform::encode(format!("child-{n}").as_ref())),
            ..sample(1024)
        })
        .collect();
    root.direct.as_mut().unwrap().folders = 10;
    root.subtree.as_mut().unwrap().folders = 10;
    root.subtree.as_mut().unwrap().files = 11;
    tx.try_send(complete(&request, 0, root, children)).unwrap();
    cx.run_until_parked();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(420.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.session.tabs.len(), 2);
        assert!(!view.active().analysis().unwrap().running());
        for (mode, scale) in [
            (WindowAppearance::Light, 100),
            (WindowAppearance::Dark, 125),
        ] {
            cx.set_global(crate::theme::SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            app.view.update(cx, |view, cx| {
                view.settings.values.ui_scale = Some(scale);
                view.apply_appearance(w, cx);
            });
            w.render_frame(cx);
            let panel = w.find("analysis-panel").bounds();
            let total = w.find("analysis-total").bounds();
            let row = w.find(("usage-row", 0_usize)).bounds();
            let warning = w.find("analysis-warning").bounds();
            assert!(
                panel.top() >= px(0.) && panel.right() <= px(540.) && panel.bottom() <= px(420.),
                "{panel:?}"
            );
            assert!(
                total.right() <= panel.right()
                    && row.top() >= warning.bottom()
                    && row.bottom() <= panel.bottom()
            );
        }
        w.press("ctrl-w", cx);
        w.render_frame(cx);
        assert!(w.try_find("analysis-panel").is_none());
        assert!(app.view.read(cx).active().is_directory());
    })
    .unwrap();
    assert!(calls.is_empty() && app.requests.is_empty());
}

#[gpui_kit::test]
fn analysis_compares_only_selected_folders_without_changing_the_listing(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(
        &app,
        vec![
            DirectoryEntry {
                directory: true,
                ..entry(0, "a")
            },
            DirectoryEntry {
                directory: true,
                ..entry(1, "b")
            },
            entry(2, "file"),
        ],
    );
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-a"]);
    let previous = selected(&app, cx);
    choose(&app, cx, ("entry-name", 2_u64).into(), false);
    let (request, tx) = calls.try_recv().unwrap();
    assert_eq!(request.folders.len(), 2);
    for (target_index, bytes) in [(0, 100), (1, 300)] {
        tx.try_send(complete(&request, target_index, sample(bytes), vec![]))
            .unwrap();
    }
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let job = app.view.read(cx).active().analysis().unwrap();
        assert_eq!(job.reports[0].path, PathBuf::from(LOCAL).join("b"));
        assert!(w.try_find("analysis-total").is_none());
        assert!(
            w.find(("usage-row", 0_usize)).bounds().bottom()
                <= w.find(("usage-row", 1_usize)).bounds().top()
        );
    })
    .unwrap();
    keys(&app, cx, &["ctrl-w"]);
    assert_eq!(selected(&app, cx), previous);
}

#[gpui_kit::test]
fn analysis_sizes_follow_verified_rows_after_closing_sorting_and_reload(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    let folder = |id: u8, ordinal, name: &str| DirectoryEntry {
        directory: true,
        size_bytes: None,
        identity: Some(EntryIdentity {
            folder_key: vec![1],
            entry_key: vec![id],
        }),
        ..entry(ordinal, name)
    };
    let entries = vec![
        folder(1, 0, "a"),
        folder(2, 1, "b"),
        folder(3, 2, "c"),
        entry(3, "file"),
    ];
    scan(&app, entries.clone());
    cx.run_until_parked();
    let id = cx.update(|cx| app.view.read(cx).active().scan_id.unwrap().0);
    choose(&app, cx, ("contents", id).into(), true);
    let (req, tx) = calls.try_recv().unwrap();
    let mut root = sample(4096);
    root.coverage
        .as_mut()
        .unwrap()
        .omissions
        .push(IndexOmission::AccessDenied.into());
    let observed_unix_ms = 1_750_000_000_000;
    let measurements = [(0, 4096), (2, 0)]
        .into_iter()
        .map(|(index, logical_bytes)| FolderMeasurement {
            parent: Some(crate::platform::encode(LOCAL.as_ref())),
            identity: entries[index].identity.clone(),
            logical_bytes,
            observed_unix_ms,
            coverage: sample(logical_bytes).coverage,
        })
        .collect();
    tx.try_send(progress(req.request_id, 0, 1, measurements))
        .unwrap();
    tx.try_send(complete(&req, 0, root, vec![])).unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-w"]);
    let order = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            app.view
                .read(cx)
                .active()
                .rows
                .iter()
                .filter(|r| r.directory)
                .map(|r| r.ordinal)
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(order(cx), [0, 1, 2]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let locale = app.view.read(cx).locale;
        for (ordinal, bytes) in [(0_u64, 4096), (2, 0), (3, 2048)] {
            assert_eq!(
                w.find(("entry-size", ordinal)).label(),
                Some(crate::listing::size_label(bytes, locale).as_ref())
            );
        }
        assert!(w.try_find(("entry-size", 1_u64)).is_none());
        w.click("sort-size", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(order(cx), [2, 0, 1]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("sort-size", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(order(cx), [0, 2, 1]);
    keys(&app, cx, &["f5"]);
    scan(&app, vec![folder(4, 0, "a"), folder(3, 1, "c")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.try_find(("entry-size", 0_u64)).is_none(),
            "a was replaced"
        );
        assert!(
            w.try_find(("entry-size", 1_u64)).is_some(),
            "c moved to another ordinal"
        );
    })
    .unwrap();
    assert!(calls.is_empty());
}

#[gpui_kit::test]
fn analysis_shows_finished_branches_during_scan_and_keeps_them_after_stop(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    let identity = |id| EntryIdentity {
        folder_key: vec![1],
        entry_key: vec![id],
    };
    scan(
        &app,
        [
            "finished",
            "changing",
            "restricted",
            "unreadable",
            "waiting",
        ]
        .iter()
        .enumerate()
        .map(|(i, name)| DirectoryEntry {
            directory: true,
            size_bytes: None,
            identity: Some(identity(i as u8)),
            ..entry(i as u64, name)
        })
        .collect(),
    );
    cx.run_until_parked();
    let scan = cx.update(|cx| app.view.read(cx).active().scan_id.unwrap().0);
    let observation = |id, bytes, freshness: Freshness, omissions| FolderMeasurement {
        parent: Some(crate::platform::encode(LOCAL.as_ref())),
        identity: Some(identity(id)),
        observed_unix_ms: 1_750_000_000_000,
        logical_bytes: bytes,
        coverage: Some(IndexCoverage {
            freshness: freshness.into(),
            omissions,
        }),
    };
    let denied = vec![IndexOmission::AccessDenied.into()];
    choose(&app, cx, ("contents", scan).into(), true);
    let (req, tx) = calls.try_recv().unwrap();
    let batch =
        |target_index, measurements| progress(req.request_id, target_index, 50, measurements);
    tx.try_send(batch(
        1,
        vec![observation(4, 7, Freshness::Current, vec![])],
    ))
    .unwrap();
    tx.try_send(batch(
        0,
        vec![
            observation(0, 10, Freshness::Current, vec![]),
            observation(1, 20, Freshness::Pending, vec![]),
            observation(2, 30, Freshness::Current, denied.clone()),
            observation(3, 0, Freshness::Current, denied.clone()),
        ],
    ))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let job = app.view.read(cx).active().analysis().unwrap();
        assert!(job.running() && job.completed == 0 && job.visited == 50);
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        let locale = app.view.read(cx).locale;
        for (i, prefix, bytes) in [(0_u64, "", 10), (1, "≈", 20), (2, "≈", 30)] {
            let label = format!("{prefix}{}", crate::listing::size_label(bytes, locale));
            assert_eq!(w.find(("entry-size", i)).label(), Some(label.as_str()));
        }
        assert_eq!(w.find(("entry-size", 3_u64)).label(), Some("—"));
        assert!(w.try_find(("entry-size", 4_u64)).is_none());
        w.press("ctrl-2", cx);
        w.render_frame(cx);
        w.click("analysis-stop", cx);
        w.press("ctrl-w", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(tx.is_closed());
    choose(&app, cx, ("contents", scan).into(), true);
    let (next, tx) = calls.try_recv().unwrap();
    tx.try_send(progress(
        next.request_id,
        0,
        10,
        vec![
            observation(0, 1, Freshness::Current, denied),
            observation(1, 20, Freshness::Current, vec![]),
        ],
    ))
    .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-1"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let locale = app.view.read(cx).locale;
        for (i, bytes) in [(0_u64, 10), (1, 20)] {
            assert_eq!(
                w.find(("entry-size", i)).label(),
                Some(crate::listing::size_label(bytes, locale).as_ref())
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn analysis_restores_matching_rows_on_first_listing_without_rescanning(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sizes.pb");
    let open_window = |cx: &mut TestAppContext, parent: &str| {
        open_with_storage(
            cx,
            &[parent],
            None,
            Some(crate::listing::SizeCache::new(path.clone())),
        )
    };
    let identity = |id| EntryIdentity {
        folder_key: b"parent-evidence".to_vec(),
        entry_key: vec![id],
    };
    let folder = |ordinal, id, name| DirectoryEntry {
        directory: true,
        size_bytes: None,
        identity: Some(identity(id)),
        ..entry(ordinal, name)
    };
    let first = open_window(cx, LOCAL);
    let calls = mock_analysis(&first, cx);
    scan(
        &first,
        vec![folder(0, 1, "a"), folder(1, 2, "b"), folder(2, 3, "c")],
    );
    cx.run_until_parked();
    let scan_id = cx.update(|cx| first.view.read(cx).active().scan_id.unwrap().0);
    choose(&first, cx, ("contents", scan_id).into(), true);
    let (req, tx) = calls.try_recv().unwrap();
    let observation = |id, bytes, freshness: Freshness| FolderMeasurement {
        parent: Some(crate::platform::encode(LOCAL.as_ref())),
        identity: Some(identity(id)),
        logical_bytes: bytes,
        observed_unix_ms: 1_750_000_000_000,
        coverage: Some(IndexCoverage {
            freshness: freshness.into(),
            omissions: vec![],
        }),
    };
    tx.try_send(progress(
        req.request_id,
        0,
        25,
        vec![
            observation(1, 0, Freshness::Current),
            observation(2, 60, Freshness::Pending),
        ],
    ))
    .unwrap();
    tx.try_send(progress(
        req.request_id,
        0,
        30,
        vec![observation(3, 90, Freshness::Current)],
    ))
    .unwrap();
    tx.try_send(complete(&req, 0, sample(150), vec![])).unwrap();
    cx.run_until_parked();
    // Drop the writer immediately. No debounce wait or shared in-memory cache.
    cx.update(|cx| first.view.update(cx, |v, _| v.host.size_cache = None));
    let saved = std::fs::read(&path).unwrap();
    assert!(!saved.is_empty());
    assert!(
        !saved
            .windows(b"parent-evidence".len())
            .any(|s| s == b"parent-evidence")
    );

    let again = open_window(cx, LOCAL);
    scan(
        &again,
        vec![folder(0, 4, "c"), folder(1, 2, "b"), folder(2, 1, "a")],
    );
    cx.run_until_parked();
    cx.update_window(again.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let v = again.view.read(cx);
        assert!(v.active().analysis().is_none());
        assert!(
            w.try_find(("entry-size", 0_u64)).is_none(),
            "replaced folder"
        );
        let partial = format!("≈{}", crate::listing::size_label(60, v.locale));
        assert_eq!(
            w.find(("entry-size", 1_u64)).label(),
            Some(partial.as_str())
        );
        assert_eq!(
            w.find(("entry-size", 2_u64)).label(),
            Some(crate::listing::size_label(0, v.locale).as_ref())
        );
        let list = v.active();
        let sizes = v.folder_sizes.for_parent(&list.folder_key);
        assert_eq!(
            sizes.get(&list.rows[0]).unwrap().observed_ms,
            1_750_000_000_000
        );
        w.click("sort-size", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let rows = &again.view.read(cx).active().rows;
        assert_eq!(
            rows.iter().map(|r| r.ordinal).collect::<Vec<_>>(),
            [2, 1, 0]
        );
    });
    assert!(again.requests.is_empty());

    let elsewhere = open_window(cx, r"C:\elsewhere");
    scan(&elsewhere, vec![folder(0, 1, "a")]);
    cx.run_until_parked();
    cx.update_window(elsewhere.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(("entry-size", 0_u64)).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn invalid_or_cancelled_rescan_keeps_the_previous_tree(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "reports")
        }],
    );
    cx.run_until_parked();
    choose(&app, cx, ("entry-name", 0_u64).into(), false);
    let (request, tx) = calls.try_recv().unwrap();
    tx.try_send(complete(&request, 0, sample(10), vec![]))
        .unwrap();
    cx.run_until_parked();
    for cancelled in [false, true] {
        keys(&app, cx, &["f5"]);
        let (next, reply) = calls.try_recv().unwrap();
        let mut invalid = sample(50);
        invalid.direct.as_mut().unwrap().folders = 1;
        let mut event = complete(&next, 0, invalid, vec![]);
        if cancelled {
            event.update = Some(Update::Cancelled(Default::default()));
        }
        reply.try_send(event).unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let analysis = app.view.read(cx).active().analysis().unwrap();
            assert_eq!(
                analysis.tree.as_ref().unwrap().result.request_id,
                request.request_id
            );
            assert_eq!(
                analysis
                    .single_result()
                    .unwrap()
                    .subtree
                    .unwrap()
                    .logical_bytes,
                10
            );
            assert_eq!(analysis.stopped, cancelled);
            assert_eq!(analysis.error.is_some(), !cancelled);
            assert!(!analysis.running());
        });
    }
}

#[gpui_kit::test]
fn analysis_tab_address_survives_rescan_and_restart_restores_only_targets(cx: &mut TestAppContext) {
    use crate::shortcuts::Store;
    let temp = tempfile::tempdir().unwrap();
    let store = || Store::new(temp.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store()));
    let calls = mock_analysis(&app, cx);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "reports")
        }],
    );
    cx.run_until_parked();
    choose(&app, cx, ("entry-name", 0_u64).into(), false);
    let (request, tx) = calls.try_recv().unwrap();
    assert!(!request.force_rescan);
    // Closing the source only removes the return link.
    keys(&app, cx, &["ctrl-1", "ctrl-w"]);
    assert!(!tx.is_closed());
    let mut parent = sample(310);
    parent.direct = Some(FolderTotals {
        folders: 2,
        ..Default::default()
    });
    parent.subtree.as_mut().unwrap().folders = 2;
    parent.subtree.as_mut().unwrap().files = 2;
    let children = [("child", 300), ("another", 10)]
        .into_iter()
        .enumerate()
        .map(|(i, (name, bytes))| FolderSize {
            folder_id: i as u64 + 1,
            name: Some(crate::platform::encode(name.as_ref())),
            ..sample(bytes)
        })
        .collect();
    tx.try_send(complete(&request, 0, parent, children))
        .unwrap();
    cx.run_until_parked();
    let uri = cx.update(|cx| {
        let v = app.view.read(cx);
        let result = &v.active().analysis().unwrap().tree.as_ref().unwrap().result;
        assert_eq!(result.roots[0].observed_unix_ms, 1_750_000_000_000);
        v.address.read(cx).value().to_string()
    });
    assert!(uri.starts_with("drift://tabs/"));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("usage-toggle", 0_usize), cx);
        w.render_frame(cx);
        assert!(w.find(("usage-row", 2_usize)).visible());
        w.click("sort-name", cx);
        w.render_frame(cx);
        assert!(
            w.find(("usage-row", 0_usize))
                .label()
                .unwrap()
                .starts_with("another")
        );
        assert!(w.find("path").label().unwrap().contains("reports"));
        w.hover("path", cx);
        w.click("copy", cx);
        assert_eq!(app.text.borrow().as_str(), uri);
        assert!(app.copied.borrow().is_empty());
        w.click("path", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).selected_range(),
            0..uri.len()
        );
        w.press("escape", cx);
        w.render_frame(cx);
        w.press("ctrl-l", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), uri);
        w.press("escape", cx);
        w.render_frame(cx);
        w.click("analysis-again", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (next, rx) = calls.try_recv().unwrap();
    assert!(next.force_rescan);
    assert_ne!(next.request_id, request.request_id);
    assert_eq!(next.folders, request.folders);
    cx.update(|cx| {
        let v = app.view.read(cx);
        assert_eq!(v.address.read(cx).value().as_ref(), uri);
        assert!(v.current_path().is_none() && v.terminal_target().is_none());
    });
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("analysis-stop", cx);
        app.view.update(cx, |v, _| v.flush_tabs());
    })
    .unwrap();
    cx.run_until_parked();
    assert!(rx.is_closed());
    assert_eq!(
        cx.update(|cx| app
            .view
            .read(cx)
            .active()
            .analysis()
            .unwrap()
            .tree
            .as_ref()
            .unwrap()
            .rows
            .len()),
        3
    );
    let restored = open_with_store(cx, &[] as &[&str], Some(store()));
    let scans = mock_analysis(&restored, cx);
    cx.run_until_parked();
    cx.update_window(restored.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let v = restored.view.read(cx);
        let a = v.active().analysis().unwrap();
        assert!(a.waiting() && !a.running() && a.tree.is_none());
        assert_eq!(a.reports[0].path, PathBuf::from(LOCAL).join("reports"));
        assert_ne!(v.address.read(cx).value().as_ref(), uri);
        assert!(w.find("analysis-again").visible());
    })
    .unwrap();
    assert!(restored.requests.is_empty() && scans.is_empty());
    keys(&restored, cx, &["f5"]);
    let (retry, _) = scans.try_recv().unwrap();
    assert_eq!(retry.folders[0].path, request.folders[0].path);
    assert!(retry.force_rescan);
}

#[gpui_kit::test]
fn disconnected_analysis_can_retry_the_same_targets_in_the_open_tab(cx: &mut TestAppContext) {
    use drift_core::v1::DirectoryError;

    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "reports")
        }],
    );
    cx.run_until_parked();
    choose(&app, cx, ("entry-name", 0_u64).into(), false);
    let (first, tx) = calls.try_recv().unwrap();
    let tab = cx.update(|cx| app.view.read(cx).session.active_tab_id);
    tx.try_send(FolderAnalysisEvent {
        request_id: first.request_id,
        update: Some(Update::Failed(DirectoryError::Disconnected.into())),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert_eq!(view.session.active_tab_id, tab);
        let session = view.session.active_tab().unwrap().analysis().unwrap();
        assert_eq!(session.request_id, 0);
        let report = &view.active().analysis().unwrap().reports[0];
        assert_eq!(report.result, Some(Err(DirectoryError::Disconnected)));
    });
    assert!(calls.is_empty());

    keys(&app, cx, &["f5"]);
    let (retry, _replies) = calls.try_recv().unwrap();
    assert_eq!(retry.folders, first.folders);
    assert_ne!(retry.request_id, first.request_id);
    assert!(retry.force_rescan);
    cx.update(|cx| {
        let active = app.view.read(cx).session.active_tab().unwrap();
        assert_eq!(active.id, tab);
        assert_eq!(active.analysis().unwrap().request_id, retry.request_id);
    });
}

#[gpui_kit::test]
fn analysis_of_current_folder_can_be_stopped_before_a_late_reply(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(0, "sub")
        }],
    );
    cx.run_until_parked();
    let scan = cx.update(|cx| app.view.read(cx).active().scan_id.unwrap().0);
    choose(&app, cx, ("contents", scan).into(), true);
    let (request, tx) = calls.try_recv().unwrap();
    assert_eq!(
        request.folders[0].path,
        Some(crate::platform::encode(LOCAL.as_ref()))
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-w", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(tx.is_closed());
    cx.update(|cx| assert!(app.view.read(cx).active().analysis().is_none()));
    choose(&app, cx, ("entry-name", 0_u64).into(), false);
    let (next, _) = calls.try_recv().unwrap();
    assert_ne!(next.request_id, request.request_id);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("analysis-error").is_some());
    })
    .unwrap();
}
