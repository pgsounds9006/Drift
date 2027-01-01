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
                directory_object_id: vec![],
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
            preview: None,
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
    tx.try_send(progress(request.request_id, 0, 23, vec![]))
        .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-2"]);
    cx.update(|cx| {
        assert_eq!(
            app.view
                .read(cx)
                .active()
                .analysis()
                .unwrap()
                .progress()
                .unwrap()
                .visited,
            49
        )
    });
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
        assert_eq!(view.tabs.ordered().len(), 2);
        assert!(!view.active().analysis().unwrap().running());
        let tab = view.tabs.active_id();
        let kind = view.locale.text(text::ANALYSIS_TITLE);
        let full = format!(r"{kind} · {LOCAL}\자료");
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
            let title = w.find(("tab-title", tab));
            let hint = w.find(("tab-parent", tab));
            assert_eq!(title.label(), Some("자료"));
            assert_eq!(hint.label(), Some(kind));
            assert_eq!(w.find(("tab", tab)).label(), Some(full.as_str()));
            assert_eq!(title.bounds().left(), hint.bounds().left());
            assert!(title.bounds().top() < hint.bounds().top());
            assert!(hint.bounds().bottom() <= w.find(("tab", tab)).bounds().bottom());
            let panel = w.find("analysis-panel").bounds();
            let total = w.find("analysis-total").bounds();
            let row = w.find(("usage-row", 0_usize)).bounds();
            let warning = w.find("analysis-warning").bounds();
            assert!(
                panel.top() >= px(0.) && panel.right() <= px(540.) && panel.bottom() <= px(420.),
                "{panel:?}"
            );
            let footer = w.find("status-bar").bounds();
            assert!(
                total.left() >= footer.left()
                    && total.right() <= warning.left()
                    && warning.right() <= footer.right()
            );
            assert!(row.top() >= panel.top() && row.bottom() <= panel.bottom());
            assert!(w.find("analysis-total").label().unwrap().starts_with('≈'));
            let percent = crate::platform::region::percent("16.7");
            let share = w.find(("usage-share", 0_usize));
            assert_eq!(share.label(), Some(percent.as_str()));
            assert!(share.bounds().right() <= w.find(("usage-size", 0_usize)).bounds().left());
            check_share_bar(w, ("usage-share", 0_usize), 1. / 6.);
            assert!(w.find("analysis-tree-toggle").visible());
            w.click("analysis-tree-toggle", cx);
            w.render_frame(cx);
            assert!(w.find("analysis-tree").visible());
            assert!(w.try_find(("usage-row", 0_usize)).is_none());
            w.press("down", cx);
            w.render_frame(cx);
            assert!(
                app.view
                    .read(cx)
                    .address
                    .read(cx)
                    .value()
                    .ends_with("child-1")
            );
            assert!(w.find("analysis-tree").visible());
            w.press("escape", cx);
            w.render_frame(cx);
            assert!(w.try_find("analysis-tree").is_none());
            assert!(w.try_find("analysis-up").is_none());
            w.press("alt-up", cx);
            w.render_frame(cx);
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
fn analysis_scope_controls_shares_and_direct_files_but_never_file_actions(cx: &mut TestAppContext) {
    use crate::index::analysis::files::{Failure, File};
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    let (reads, requested) = async_channel::unbounded();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            view.settings.values.show_navigation_buttons = true;
            view.host.analysis_files = Box::new(move |request| {
                let (tx, rx) = async_channel::bounded(1);
                reads.try_send((request, tx)).unwrap();
                rx
            });
        })
    });
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(1, "reports")
        }],
    );
    cx.run_until_parked();
    choose(&app, cx, ("entry-name", 1_u64).into(), false);
    let (request, tx) = calls.try_recv().unwrap();
    let mut root = sample(100);
    root.direct = Some(FolderTotals {
        folders: 4,
        ..Default::default()
    });
    root.subtree = Some(FolderTotals {
        logical_bytes: 100,
        files: 3,
        folders: 4,
    });
    root.coverage
        .as_mut()
        .unwrap()
        .omissions
        .push(IndexOmission::AccessDenied.into());
    let children = [
        ("videos", 60, 2),
        ("images", 40, 1),
        ("empty", 0, 0),
        ("protected", 0, 0),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, logical_bytes, files))| {
        let totals = Some(FolderTotals {
            logical_bytes,
            files,
            folders: 0,
        });
        FolderSize {
            folder_id: i as u64 + 1,
            name: Some(crate::platform::encode(name.as_ref())),
            direct: totals,
            subtree: totals,
            coverage: if name == "protected" {
                root.coverage.clone()
            } else {
                sample(0).coverage
            },
        }
    })
    .collect();
    let mut event = complete(&request, 0, root, children);
    let Some(Update::Tree(tree)) = &mut event.update else {
        unreachable!()
    };
    for i in [1, 2] {
        tree.nodes[i].directory_object_id = vec![i as u8];
    }
    tx.try_send(event).unwrap();
    cx.run_until_parked();
    let rate = crate::platform::region::percent;
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find(("usage-share", 0_usize)).label(),
            Some(rate("60.0").as_str())
        );
        assert_eq!(
            w.find(("usage-share", 1_usize)).label(),
            Some(rate("40.0").as_str())
        );
        assert_eq!(
            w.find(("usage-share", 2_usize)).label(),
            Some(rate("0.0").as_str())
        );
        assert_eq!(w.find(("usage-share", 3_usize)).label(), Some("—"));
        assert_eq!(w.find(("usage-size", 3_usize)).label(), Some("—"));
        check_share_bar(w, ("usage-share", 0_usize), 0.6);
        assert!(
            w.find(("analysis-branch", 1_usize)).bounds().right()
                <= w.find(("usage-row", 0_usize)).bounds().left()
        );
        assert!(w.try_find(("usage-toggle", 1_usize)).is_none());
        w.double_click(("usage-name", 1_usize), cx);
        assert!(
            app.view
                .read(cx)
                .address
                .read(cx)
                .value()
                .ends_with("images")
        );
        w.render_frame(cx);
        w.click(("analysis-branch", 1_usize), cx);
        assert!(
            app.view
                .read(cx)
                .address
                .read(cx)
                .value()
                .ends_with("videos")
        );
    })
    .unwrap();
    cx.run_until_parked();
    let (images, stale) = requested.try_recv().unwrap();
    assert_eq!(images.directory_object_id, vec![2]);
    assert!(stale.is_closed());
    let (videos, reply) = requested.try_recv().unwrap();
    assert_eq!(
        videos.path,
        Some(crate::platform::encode(r"C:\work\reports\videos".as_ref()))
    );
    assert_eq!(videos.directory_object_id, vec![1]);
    assert_eq!(videos.direct.unwrap().files, 2);
    reply
        .try_send(videos.listed(vec![
            File {
                name: Some(crate::platform::encode("a.mp4".as_ref())),
                logical_bytes: Some(15),
                hidden: false,
            },
            File {
                name: Some(crate::platform::encode("big.mp4".as_ref())),
                logical_bytes: Some(45),
                hidden: false,
            },
        ]))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find(("usage-share", 0_usize)).label(),
            Some(rate("75.0").as_str())
        );
        w.click(("usage-row", 0_usize), cx);
        w.render_frame(cx);
        w.click("sort-name", cx);
        w.render_frame(cx);
        assert!(
            w.find(("usage-row", 1_usize))
                .label()
                .unwrap()
                .starts_with("big.mp4")
        );
        w.press("delete", cx);
        w.press("ctrl-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.transfers.is_empty() && app.commands.is_empty() && app.opened.is_empty());
    scan(&app, vec![entry(10, "a.mp4"), entry(20, "big.mp4")]);
    cx.run_until_parked();
    assert_eq!(selected(&app, cx), vec![20]);
    cx.update(|cx| {
        assert_eq!(
            Some(crate::platform::encode(
                app.view.read(cx).path().as_os_str()
            )),
            videos.path
        )
    });
    keys(&app, cx, &["ctrl-w", "alt-up"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            app.view
                .read(cx)
                .address
                .read(cx)
                .value()
                .ends_with("reports")
        );
        // The outline keeps its own ordering after the table sort.
        w.click(("analysis-branch", 2_usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (request, reply) = requested.try_recv().unwrap();
    reply
        .try_send(request.failed(Failure::Changed(Default::default())))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("analysis-detail-warning").visible());
        assert!(
            w.find(("usage-row", 0_usize))
                .label()
                .unwrap()
                .starts_with(app.view.read(cx).locale.text(text::ANALYSIS_DIRECT))
        );
        w.click("history-back", cx);
        w.render_frame(cx);
        assert!(
            app.view
                .read(cx)
                .address
                .read(cx)
                .value()
                .ends_with("reports")
        );
    })
    .unwrap();
    assert!(requested.is_empty() && calls.is_empty() && app.requests.is_empty());
}

#[gpui_kit::test]
fn rescan_follows_names_and_a_stale_sort_cannot_change_the_open_folder(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(1, "reports")
        }],
    );
    cx.run_until_parked();
    choose(&app, cx, ("entry-name", 1_u64).into(), false);
    // The same folder moves to a different node number on the next scan,
    // then disappears. Neither its old number nor a pending sort may win.
    let respond = |count: u64, special: u64| {
        let (request, tx) = calls.try_recv().unwrap();
        let mut parent = sample(count);
        parent.direct = Some(FolderTotals {
            folders: count,
            ..Default::default()
        });
        parent.subtree = Some(FolderTotals {
            logical_bytes: count,
            files: count,
            folders: count,
        });
        let children = (1..=count)
            .map(|id| {
                let name = if id == special {
                    "current".to_owned()
                } else {
                    format!("folder-{id}")
                };
                FolderSize {
                    folder_id: id,
                    name: Some(crate::platform::encode(name.as_ref())),
                    ..sample(1)
                }
            })
            .collect();
        tx.try_send(complete(&request, 0, parent, children))
            .unwrap();
    };
    respond(1200, 1);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("sort-name", cx);
        w.render_frame(cx);
        w.click(("analysis-branch", 1_usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["f5"]);
    respond(3, 2);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            app.view
                .read(cx)
                .address
                .read(cx)
                .value()
                .ends_with("current")
        );
        assert!(w.try_find(("usage-row", 1_usize)).is_none());
    })
    .unwrap();
    keys(&app, cx, &["f5"]);
    respond(3, 0);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            app.view
                .read(cx)
                .address
                .read(cx)
                .value()
                .ends_with("reports")
        );
        assert!(
            w.find(("usage-row", 0_usize))
                .label()
                .unwrap()
                .starts_with("folder-1")
        );
        w.click(("usage-row", 0_usize), cx);
        w.render_frame(cx);
        w.click(("usage-reveal", 0_usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            ..entry(42, "folder-1")
        }],
    );
    cx.run_until_parked();
    assert_eq!(selected(&app, cx), vec![42]);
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
        let view = app.view.read(cx);
        let tab = view.tabs.active_id();
        let count = text::analysis_folders(view.locale, 2);
        assert_eq!(w.find(("tab-title", tab)).label(), Some(count.as_str()));
        assert_eq!(
            w.find(("tab-parent", tab)).label(),
            Some(view.locale.text(text::ANALYSIS_TITLE))
        );
        let job = view.active().analysis().unwrap();
        assert_eq!(job.reports()[0].path, PathBuf::from(LOCAL).join("b"));
        assert!(w.try_find("analysis-total").is_none());
        assert!(w.try_find(("usage-share", 0_usize)).is_none());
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
fn analysis_uses_one_layout_and_keeps_live_navigation_through_completion(cx: &mut TestAppContext) {
    use drift_core::v1::{AnalysisBranch, AnalysisPreview};
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.simulate_window_resize(app.window.into(), size(px(1280.), px(860.)));
    let scan = cx.update(|cx| app.view.read(cx).active().scan_id.unwrap().0);
    choose(&app, cx, ("contents", scan).into(), true);
    let (request, tx) = calls.try_recv().unwrap();
    let left = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("analysis-tree").visible());
            assert!(w.find(("analysis-branch", 0_usize)).visible());
            assert!(w.try_find("analysis-time").is_none());
            w.find("usage-basis").bounds().left()
        })
        .unwrap();
    let mut root = sample(100);
    root.direct = Some(FolderTotals {
        folders: 2,
        ..Default::default()
    });
    root.subtree = Some(FolderTotals {
        logical_bytes: 100,
        files: 2,
        folders: 3,
    });
    let mut nodes = [
        ("x", 60),
        ("a very long folder name for the second row", 40),
        ("nested", 60),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, bytes))| FolderSize {
        folder_id: i as u64 + 1,
        name: Some(crate::platform::encode(name.as_ref())),
        ..sample(bytes)
    })
    .collect::<Vec<_>>();
    nodes[0].direct = Some(FolderTotals {
        folders: 1,
        ..Default::default()
    });
    nodes[0].subtree.as_mut().unwrap().folders = 1;
    let branches = nodes
        .iter()
        .map(|node| AnalysisBranch {
            folder_id: node.folder_id,
            parent_id: u64::from(node.folder_id == 3),
            name: node.name.clone(),
            direct: node.direct,
            observed: node.subtree,
            coverage: (node.folder_id == 2).then(|| node.coverage.clone().unwrap()),
        })
        .collect();
    tx.try_send(FolderAnalysisEvent {
        request_id: request.request_id,
        target_index: 0,
        update: Some(Update::Progress(AnalysisProgress {
            visited: 5,
            measurements: vec![],
            preview: Some(AnalysisPreview {
                direct: root.direct,
                observed: root.subtree,
                branches,
            }),
        })),
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.set_global(crate::theme::SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            app.view.update(cx, |v, cx| v.apply_appearance(w, cx));
            w.render_frame(cx);
            assert!(w.find(("usage-pending", 0_usize)).visible());
            assert!(w.try_find(("usage-pending", 1_usize)).is_none());
            for (header, cell) in [
                ("usage-basis", "usage-share"),
                ("sort-size", "usage-size"),
                ("sort-files", "usage-count"),
            ] {
                let bounds = w.find(header).bounds();
                for i in [0_usize, 1] {
                    let row = w.find((cell, i)).bounds();
                    assert_eq!(
                        (bounds.left(), bounds.right()),
                        (row.left(), row.right()),
                        "{cell} {i}"
                    );
                }
            }
        }
        w.click(("usage-toggle", 1_usize), cx);
        w.render_frame(cx);
        assert_eq!(w.find(("analysis-branch", 2_usize)).label(), Some("nested"));
        w.click(("analysis-branch", 1_usize), cx);
        w.render_frame(cx);
        w.click("sort-name", cx);
        w.render_frame(cx);
        w.click(("usage-row", 0_usize), cx);
        assert!(
            w.find(("usage-row", 0_usize))
                .label()
                .unwrap()
                .starts_with("nested")
        );
    })
    .unwrap();
    let mut event = complete(&request, 0, root, nodes);
    let Some(Update::Tree(tree)) = &mut event.update else {
        unreachable!()
    };
    tree.nodes[3].parent_id = 1;
    tx.try_send(event).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("usage-basis").bounds().left(), left);
        assert_eq!(w.find(("analysis-branch", 2_usize)).label(), Some("nested"));
        let a = app.view.read(cx).active().analysis().unwrap();
        let tree = a.tree().unwrap();
        assert!(!tree.live());
        assert_eq!(tree.metric, crate::listing::analysis::Metric::Name);
        assert_eq!(tree.selected, Some(tree.rows[0]));
        assert_eq!(
            tree.path(tree.scope.unwrap()),
            PathBuf::from(LOCAL).join("x")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn analysis_streams_siblings_and_reorders_the_source_without_losing_selection(
    cx: &mut TestAppContext,
) {
    use drift_core::v1::{AnalysisBranch, AnalysisPreview};
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    let identity = |i| EntryIdentity {
        folder_key: vec![8],
        entry_key: vec![i],
    };
    scan(
        &app,
        ["alpha", "beta", "unknown"]
            .into_iter()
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
    choose(&app, cx, ("contents", scan).into(), true);
    let (request, tx) = calls.try_recv().unwrap();
    keys(&app, cx, &["ctrl-1"]);
    let click_size = |cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click("sort-size", cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    click_size(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 0_u64), cx);
    })
    .unwrap();
    let order = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            app.view
                .read(cx)
                .active()
                .rows
                .iter()
                .map(|r| r.ordinal)
                .collect::<Vec<_>>()
        })
    };
    let send = |bytes: u64, id: u8, branches| {
        let delta = AnalysisPreview {
            direct: Some(FolderTotals {
                folders: 3,
                ..Default::default()
            }),
            observed: Some(FolderTotals {
                logical_bytes: bytes,
                folders: 3,
                files: 2,
            }),
            branches,
        };
        let size = if id == 0 { 500 } else { 300 };
        let measurement = FolderMeasurement {
            parent: Some(crate::platform::encode(LOCAL.as_ref())),
            identity: Some(identity(id)),
            logical_bytes: size,
            observed_unix_ms: 1_750_000_000_000,
            coverage: sample(size).coverage,
        };
        tx.try_send(FolderAnalysisEvent {
            request_id: request.request_id,
            target_index: 0,
            update: Some(Update::Progress(AnalysisProgress {
                visited: bytes,
                measurements: vec![measurement],
                preview: Some(delta),
            })),
        })
        .unwrap();
    };
    let branch = |id, name: Option<&str>, bytes, done: bool| AnalysisBranch {
        folder_id: id,
        name: name.map(|s| crate::platform::encode(s.as_ref())),
        observed: sample(bytes).subtree,
        coverage: done.then(|| sample(bytes).coverage.unwrap()),
        ..Default::default()
    };
    send(
        320,
        1,
        vec![
            branch(1, Some("alpha"), 20, false),
            branch(2, Some("beta"), 300, true),
            branch(3, Some("unknown"), 0, false),
        ],
    );
    cx.run_until_parked();
    assert_eq!(order(cx), [1, 0, 2]);
    assert_eq!(selected(&app, cx), [0]);
    click_size(cx);
    keys(&app, cx, &["ctrl-2"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.set_global(crate::theme::SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            app.view.update(cx, |v, cx| v.apply_appearance(w, cx));
            w.render_frame(cx);
            assert!(w.find("analysis-stop").visible());
            assert!(
                w.find(("usage-row", 0_usize))
                    .label()
                    .unwrap()
                    .starts_with("beta")
            );
            assert!(w.try_find(("usage-pending", 0_usize)).is_none());
            assert!(w.find(("usage-pending", 1_usize)).visible());
            assert!(
                w.find(("usage-size", 1_usize))
                    .label()
                    .unwrap()
                    .starts_with('≈')
            );
            assert_eq!(w.find(("usage-size", 2_usize)).label(), Some("—"));
            assert!(w.find("analysis-total").label().unwrap().starts_with('≈'));
        }
    })
    .unwrap();
    send(800, 0, vec![branch(1, None, 500, true)]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.find(("usage-row", 0_usize))
                .label()
                .unwrap()
                .starts_with("alpha")
        );
        assert!(w.try_find(("usage-pending", 0_usize)).is_none());
        w.click("analysis-stop", cx);
        w.render_frame(cx);
        assert!(w.try_find(("usage-row", 0_usize)).is_none());
    })
    .unwrap();
    keys(&app, cx, &["ctrl-1"]);
    assert_eq!(order(cx), [0, 1, 2]);
    assert_eq!(selected(&app, cx), [0]);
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
        let progress = job.progress().unwrap();
        assert!(progress.completed == 0 && progress.visited == 50);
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

fn next_usage_publication(
    updates: &async_channel::Receiver<crate::index::manager::Publication>,
    ready: impl Fn(&crate::index::manager::Publication) -> bool,
) -> crate::index::manager::Publication {
    smol::block_on(smol::future::or(
        async {
            loop {
                let state = updates.recv().await.unwrap();
                if ready(&state) {
                    break state;
                }
            }
        },
        async {
            smol::Timer::after(std::time::Duration::from_secs(10)).await;
            panic!("index failed to publish");
        },
    ))
}

#[gpui_kit::test]
fn passive_usage_fills_open_list_and_waiting_tab_when_index_arrives(cx: &mut TestAppContext) {
    use crate::{
        index::manager::{Service, command},
        platform,
        shortcuts::Store,
    };
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let folder = root.join("reports");
    fs::create_dir_all(folder.join("child")).unwrap();
    fs::write(folder.join("direct"), [1; 8]).unwrap();
    fs::write(folder.join("child/note"), [2; 12]).unwrap();
    let store = || Store::new(tmp.path().join("shortcuts.pb"));
    let original = open_with_store(cx, &[&root], Some(store()));
    let calls = mock_analysis(&original, cx);
    let entries = || {
        platform::entries(&root, || false)
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    scan(&original, entries());
    cx.run_until_parked();
    choose(&original, cx, ("entry-name", 0_u64).into(), false);
    let (_, _reply) = calls.try_recv().unwrap();
    cx.update(|cx| original.view.update(cx, |v, _| v.flush_tabs()));
    let restored = open_with_store(cx, &[] as &[&str], Some(store()));
    fs::create_dir(root.join("zero")).unwrap();
    let directory = open(cx, &[&root]);
    let mut rows: Vec<_> = entries();
    for (ordinal, row) in rows.iter_mut().enumerate() {
        row.ordinal = ordinal as u64;
    }
    let reports = rows
        .iter()
        .find(|row| row.name.as_ref().and_then(platform::decode).unwrap() == "reports")
        .unwrap()
        .ordinal;
    scan(&directory, rows);
    cx.run_until_parked();
    cx.update(|cx| {
        directory
            .view
            .update(cx, |v, cx| v.sort(crate::listing::Column::Size, cx))
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            restored
                .view
                .read(cx)
                .active()
                .analysis()
                .unwrap()
                .waiting()
        )
    });

    let (updates, worker) = cx.update(|cx| Service::connect(cx, tmp.path().join("index")).unwrap());
    smol::block_on(cx.update(|cx| Service::submit(cx, command::add(&root)))).unwrap();
    let state = next_usage_publication(&updates, |s| s.usage_source(&root).is_some());
    cx.update(|cx| cx.global_mut::<Service>().publish(state.clone()));
    cx.run_until_parked();
    cx.update_window(directory.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let v = directory.view.read(cx);
        assert_eq!(
            w.find(("entry-size", reports)).label(),
            Some(crate::listing::size_label(20, v.locale).as_ref())
        );
        assert_eq!(v.active().rows[0].name, "zero");
        assert!(v.folder_sizes.for_parent(&v.active().folder_key).is_empty());
        let analysis = restored.view.read(cx).active().analysis().unwrap();
        let tree = analysis.tree().unwrap();
        assert_eq!(
            &*crate::index::analysis::files::name(&tree.files[0]),
            "direct"
        );
        assert_eq!(tree.rows.len(), 2);
        assert!(analysis.request_id() > 0);
        assert_eq!(
            analysis
                .single_result()
                .unwrap()
                .subtree
                .unwrap()
                .logical_bytes,
            20
        );
    })
    .unwrap();
    assert!(restored.requests.is_empty());
    let mut paused = state;
    paused.configuration.paused = true;
    cx.update(|cx| cx.global_mut::<Service>().publish(paused));
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(directory.view.read(cx).active().indexed_sizes.is_empty());
        assert_eq!(directory.view.read(cx).active().rows[0].name, "reports");
        assert!(
            restored
                .view
                .read(cx)
                .active()
                .analysis()
                .unwrap()
                .tree()
                .is_some()
        );
        cx.remove_global::<Service>();
    });
    worker.join().unwrap();
}

#[gpui_kit::test]
fn size_sort_keeps_the_last_complete_values_through_watch_refreshes(cx: &mut TestAppContext) {
    use crate::{
        index::manager::{Service, command},
        platform,
    };
    use std::fs;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let here = root.join("here");
    // Descending by size is the opposite of descending by name.
    let original: Vec<_> = (0..63)
        .map(|i| (format!("folder-{i:02}"), 62 - i))
        .collect();
    for (name, bytes) in &original {
        let path = here.join(name);
        fs::create_dir_all(&path).unwrap();
        if *bytes > 0 {
            fs::write(path.join("file"), vec![1; *bytes as usize]).unwrap();
        }
    }
    let entries = || {
        platform::entries(&here, || false)
            .unwrap()
            .enumerate()
            .map(|(i, row)| DirectoryEntry {
                ordinal: i as u64,
                ..row.unwrap()
            })
            .collect()
    };
    let app = open(cx, &[&here]);
    scan(&app, entries());
    cx.run_until_parked();
    let (updates, worker) = cx.update(|cx| Service::connect(cx, tmp.path().join("index")).unwrap());
    smol::block_on(cx.update(|cx| Service::submit(cx, command::add(&root)))).unwrap();
    let ready = || next_usage_publication(&updates, |s| s.usage_source(&here).is_some());
    let publish =
        |cx: &mut TestAppContext, state| cx.update(|cx| cx.global_mut::<Service>().publish(state));
    publish(cx, ready());
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("sort-size", cx);
        w.render_frame(cx);
        w.click("sort-size", cx);
    })
    .unwrap();
    cx.run_until_parked();
    keys(
        &app,
        cx,
        &[
            "end", "shift-up", "shift-up", "shift-up", "shift-up", "shift-up",
        ],
    );
    let selection = selected(&app, cx);
    assert_eq!(selection.len(), 6);
    let check = |cx: &mut TestAppContext, expected: &[(String, u64)]| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let v = app.view.read(cx);
            let list = v.active();
            let sizes = list.sizes(&v.folder_sizes);
            assert_eq!(list.rows.len(), expected.len());
            assert_eq!(list.selection.ordinals.len(), selection.len());
            assert!(selection.iter().all(|&i| list.selection.contains(i)));
            for (row, (name, bytes)) in list.rows.iter().zip(expected) {
                assert_eq!(row.name, name.as_str());
                assert_eq!(sizes.get(row).map(|s| s.bytes), Some(*bytes));
            }
            let i = expected.len() - 2;
            assert_eq!(
                w.find(("entry-size", list.rows[i].ordinal)).label(),
                Some(crate::listing::size_label(expected[i].1, v.locale).as_ref())
            );
        })
        .unwrap();
    };
    check(cx, &original);
    // A lost directory delta restarts enumeration in the same tab.
    cx.update(|cx| {
        app.view.update(cx, |v, cx| {
            v.update_directory(platform::path_key(&here), None, cx)
        })
    });
    cx.update(|cx| assert!(!app.view.read(cx).active().indexed_sizes.is_empty()));
    scan(&app, entries());
    cx.run_until_parked();
    check(cx, &original);

    let mut changed = original.clone();
    changed.rotate_right(1);
    changed[0].1 = 100;
    for (mode, path, expected) in [
        (WindowAppearance::Light, root.join("unrelated"), &original),
        (WindowAppearance::Dark, here.join("folder-62/new"), &changed),
    ] {
        cx.update_window(app.window.into(), |_, w, cx| {
            cx.set_global(crate::theme::SystemAppearance {
                mode,
                accent: None,
                transparency: false,
            });
            app.view.update(cx, |v, cx| v.apply_appearance(w, cx));
        })
        .unwrap();
        let before = cx.update(|cx| app.view.read(cx).active().rows.clone());
        fs::write(path, [2; 100]).unwrap();
        let updating = next_usage_publication(&updates, |s| {
            s.status.locations.iter().any(|l| l.refreshing)
        });
        publish(cx, updating);
        cx.run_until_parked();
        check(cx, &original);
        publish(cx, ready());
        // A new generation is available, but its asynchronous totals haven't arrived.
        check(cx, &original);
        cx.run_until_parked();
        check(cx, expected);
        if expected == &original {
            cx.update(|cx| {
                assert!(std::sync::Arc::ptr_eq(
                    &before,
                    &app.view.read(cx).active().rows
                ))
            });
        }
    }
    // Pause after the ascending sort starts. Its obsolete result would put
    // folder-61 (1 byte) first, before the alphabetical fallback takes over.
    let _guard = cx.update(|cx| {
        cx.observe(&app.view, |view, cx| {
            assert_ne!(view.read(cx).active().rows[0].name, "folder-61");
        })
    });
    cx.update(|cx| {
        app.view
            .update(cx, |v, cx| v.sort(crate::listing::Column::Size, cx));
        let mut paused = cx.global::<Service>().fixture_publication();
        paused.configuration.paused = true;
        cx.global_mut::<Service>().publish(paused);
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let list = app.view.read(cx).active();
        assert!(list.indexed_sizes.is_empty());
        assert_eq!(list.rows[0].name, "folder-00");
    });
    cx.update(|cx| cx.remove_global::<Service>());
    worker.join().unwrap();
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
    // Close before the debounce expires, then wait for disk outside GPUI.
    cx.update(|cx| first.view.update(cx, |v, _| v.host.size_cache = None));
    smol::block_on(crate::storage::cache_writes(Some(&path)));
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
fn partial_rescan_keeps_the_comparison_but_updates_verified_sizes(cx: &mut TestAppContext) {
    use drift_core::v1::DirectoryError;

    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    let identity = EntryIdentity {
        folder_key: vec![1],
        entry_key: vec![2],
    };
    scan(
        &app,
        vec![
            DirectoryEntry {
                directory: true,
                ..entry(0, "a")
            },
            DirectoryEntry {
                directory: true,
                identity: Some(identity.clone()),
                ..entry(1, "b")
            },
        ],
    );
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-a"]);
    choose(&app, cx, ("entry-name", 0_u64).into(), false);
    let (first, reply) = calls.try_recv().unwrap();
    for (index, bytes) in [(0, 10), (1, 20)] {
        reply
            .try_send(complete(&first, index, sample(bytes), vec![]))
            .unwrap();
    }
    cx.run_until_parked();
    keys(&app, cx, &["f5"]);
    let (next, reply) = calls.try_recv().unwrap();
    reply
        .try_send(FolderAnalysisEvent {
            request_id: next.request_id,
            target_index: 0,
            update: Some(Update::Failed(DirectoryError::Disconnected.into())),
        })
        .unwrap();
    // A late success for the failed folder must not stand in for the next one.
    reply
        .try_send(complete(&next, 0, sample(90), vec![]))
        .unwrap();
    let measurement = FolderMeasurement {
        parent: Some(crate::platform::encode(LOCAL.as_ref())),
        identity: Some(identity),
        observed_unix_ms: 1_750_000_000_000,
        logical_bytes: 30,
        coverage: sample(30).coverage,
    };
    reply
        .try_send(progress(next.request_id, 1, 5, vec![measurement]))
        .unwrap();
    reply
        .try_send(complete(&next, 1, sample(30), vec![]))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let view = app.view.read(cx);
        let analysis = view.active().analysis().unwrap();
        assert!(!analysis.running() && !analysis.stopped() && analysis.failed());
        assert_eq!(analysis.tree().unwrap().result.request_id, first.request_id);
        assert_eq!(analysis.reports()[0].result, Some(Ok(sample(30))));
        assert_eq!(
            analysis.reports()[1].result,
            Some(Err(DirectoryError::Disconnected))
        );
        let source = view.tabs.listing(view.tabs.ordered()[0].id).unwrap();
        let sizes = view.folder_sizes.for_parent(&source.folder_key);
        assert_eq!(sizes.get(&source.rows[1]).unwrap().bytes, 30);
        app.view.update(cx, |view, _| {
            view.host.analyze = Box::new(|_| Err(DirectoryError::Disconnected));
        });
    });

    // A rejected request must not leave the old comparison looking up to date.
    keys(&app, cx, &["f5"]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let analysis = app.view.read(cx).active().analysis().unwrap();
        assert_eq!(analysis.tree().unwrap().result.request_id, first.request_id);
        assert!(w.find("analysis-error").visible());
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
                analysis.tree().unwrap().result.request_id,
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
            assert_eq!(analysis.stopped(), cancelled);
            assert_eq!(analysis.failed(), !cancelled);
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
    let root = format!(r"{LOCAL}\reports");
    cx.update(|cx| assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), root));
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
        let result = &v.active().analysis().unwrap().tree().unwrap().result;
        assert_eq!(result.roots[0].observed_unix_ms, 1_750_000_000_000);
        v.internal_address().unwrap().to_string()
    });
    assert!(uri.starts_with("drift://tabs/"));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("usage-toggle", 0_usize), cx);
        w.render_frame(cx);
        assert!(w.try_find(("analysis-branch", 1_usize)).is_none());
        assert!(w.find(("usage-row", 1_usize)).visible());
        assert!(w.try_find(("usage-row", 2_usize)).is_none());
        w.click(("usage-toggle", 0_usize), cx);
        w.render_frame(cx);
        assert!(w.find(("analysis-branch", 2_usize)).visible());
        w.click("sort-name", cx);
        w.render_frame(cx);
        assert!(
            w.find(("usage-row", 0_usize))
                .label()
                .unwrap()
                .starts_with("another")
        );
        assert!(w.find("path").visible());
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), root);
        w.hover("path", cx);
        w.click("copy", cx);
        assert_eq!(app.text.borrow().as_str(), uri);
        assert!(app.copied.borrow().is_empty());
        w.click("path", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).selected_range(),
            0..root.len()
        );
        w.press("escape", cx);
        w.render_frame(cx);
        w.press("ctrl-l", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), root);
    })
    .unwrap();
    let child = format!(r"{root}\child");
    for entered in [
        "child",
        r"C:\work",
        r"C:\work\reports2",
        r"C:\work\reports\missing",
        r"c:\WORK\Reports\CHILD",
        r"\\unreachable\share",
    ] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.press("ctrl-l", cx);
            w.input(entered, cx);
            w.press("enter", cx);
        })
        .unwrap();
        cx.update(|cx| assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), child));
    }
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let range = LOCAL.len() + 1..root.len();
        let center = app
            .view
            .read(cx)
            .address
            .read(cx)
            .range_to_bounds(&range)
            .unwrap()
            .center();
        w.simulate_mouse_move(center, cx);
        assert_eq!(app.view.read(cx).address.hover(), Some(range));
        w.click_at("path", center - w.find("path").bounds().origin, cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), root);
        w.press("ctrl-l", cx);
        w.press("ctrl-space", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view
                .read(cx)
                .address
                .completion()
                .unwrap()
                .choices
                .len(),
            2
        );
        w.press("tab", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            format!(r"{root}\another\")
        );
        w.press("escape", cx);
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
        assert_eq!(v.internal_address().unwrap().to_string(), uri);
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
            .tree()
            .unwrap()
            .rows
            .len()),
        2
    );
    let restored = open_with_store(cx, &[] as &[&str], Some(store()));
    let scans = mock_analysis(&restored, cx);
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            restored.view.read(cx).address.read(cx).value().as_ref(),
            root
        )
    });
    cx.update_window(restored.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let v = restored.view.read(cx);
        let a = v.active().analysis().unwrap();
        assert!(a.waiting() && !a.running() && a.tree().is_none());
        assert_eq!(a.reports()[0].path, PathBuf::from(LOCAL).join("reports"));
        assert_ne!(v.internal_address().unwrap().to_string(), uri);
        assert!(w.find("analysis-again").visible());
        w.hover(("tab", v.tabs.active_id()), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(550));
    cx.run_until_parked();
    cx.update_window(restored.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let kind = restored.view.read(cx).locale.text(text::ANALYSIS_TITLE);
        let full = format!(r"{kind} · {LOCAL}\reports");
        assert_eq!(w.find("path-tooltip").label(), Some(full.as_str()));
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
    let tab = cx.update(|cx| app.view.read(cx).tabs.active_id());
    tx.try_send(FolderAnalysisEvent {
        request_id: first.request_id,
        update: Some(Update::Failed(DirectoryError::Disconnected.into())),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert_eq!(view.tabs.active_id(), tab);
        let session = view.tabs.active_tab().unwrap().analysis().unwrap();
        assert_eq!(session.request_id, 0);
        let report = &view.active().analysis().unwrap().reports()[0];
        assert_eq!(report.result, Some(Err(DirectoryError::Disconnected)));
    });
    assert!(calls.is_empty());

    keys(&app, cx, &["f5"]);
    let (retry, _replies) = calls.try_recv().unwrap();
    assert_eq!(retry.folders, first.folders);
    assert_ne!(retry.request_id, first.request_id);
    assert!(retry.force_rescan);
    cx.update(|cx| {
        let active = app.view.read(cx).tabs.active_tab().unwrap();
        assert_eq!(active.id, tab);
        assert_eq!(active.analysis().unwrap().request_id, retry.request_id);
    });
}

#[gpui_kit::test]
fn analysis_of_current_folder_can_be_stopped_before_a_late_reply(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1280.), px(860.)));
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
    tx.try_send(FolderAnalysisEvent {
        request_id: request.request_id,
        target_index: 0,
        update: Some(Update::Progress(AnalysisProgress {
            visited: 1,
            measurements: vec![],
            preview: Some(drift_core::v1::AnalysisPreview {
                direct: Some(FolderTotals {
                    folders: 1,
                    ..Default::default()
                }),
                observed: Some(FolderTotals {
                    folders: 1,
                    ..Default::default()
                }),
                branches: vec![drift_core::v1::AnalysisBranch {
                    folder_id: 1,
                    name: Some(crate::platform::encode("sub".as_ref())),
                    observed: Some(FolderTotals::default()),
                    ..Default::default()
                }],
            }),
        })),
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("analysis-branch", 1_usize), cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            format!(r"{LOCAL}\sub")
        );
        w.click("analysis-stop", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), LOCAL);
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

#[gpui_kit::test]
fn set_usage_analysis_replaces_only_its_own_targets_and_reports_verified_sizes(
    cx: &mut TestAppContext,
) {
    use super::context::{apply_tool, items, tool, tool_result};
    use serde_json::json;
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(&app, vec![]);
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let file = dir.path().join("file");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    std::fs::write(&file, "test").unwrap();
    let name = "set_usage_analysis";
    for args in [
        json!({"paths":[]}),
        json!({"paths":[a,file]}),
        json!({"paths":[a,a]}),
        json!({"paths":[a],"id":null}),
    ] {
        assert!(tool(name, args).is_err());
    }
    let run = |args, cx: &mut TestAppContext| apply_tool(&app, name, args, cx);
    let folder = cx.update(|cx| {
        let v = app.view.read(cx);
        format!("drift://tabs/{}-{}", v.window_id, v.tabs.active_id())
    });
    let wrong = run(json!({"id":folder,"paths":[a]}), cx);
    assert_eq!(tool_result(wrong)["isError"], true);
    assert!(calls.is_empty());
    let opened = run(json!({"paths":[a]}), cx);
    let (first, old) = calls.try_recv().unwrap();
    let op = opened.as_ref().unwrap();
    let crate::explorer::TabExecution::Analysis {
        run: started,
        observation,
        ..
    } = &op.execution
    else {
        panic!()
    };
    let id = op.uri.clone();
    let original = format!("{id}/items?generation={}&offset=0", started.generation);
    old.try_send(progress(first.request_id, 0, 4, vec![]))
        .unwrap();
    old.try_send(progress(first.request_id, 0, 9, vec![]))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(observation.progress.len(), 1);
        let update = observation.progress.try_recv().unwrap();
        assert_eq!((update.work, update.visited), (9, 9));
        assert!(observation.completion.is_empty());
        let page = items(app.view.read(cx), &original);
        assert_eq!(page["status"], "pending");
        assert_eq!(page["visited"], 9);
    });
    keys(&app, cx, &["ctrl-1"]);
    let replaced = run(json!({"id":id,"paths":[b,a]}), cx);
    assert_eq!(
        tool_result(opened)["structuredContent"]["status"],
        "superseded"
    );
    let (request, tx) = calls.try_recv().unwrap();
    assert_ne!(request.request_id, first.request_id);
    assert_eq!(request.folders.len(), 2);
    let _ = old.try_send(complete(&first, 0, sample(9999), vec![]));
    tx.try_send(progress(request.request_id, 0, 7, vec![]))
        .unwrap();
    tx.try_send(complete(&request, 0, sample(123), vec![]))
        .unwrap();
    tx.try_send(progress(request.request_id, 1, 2, vec![]))
        .unwrap();
    cx.run_until_parked();
    let crate::explorer::TabExecution::Analysis { observation, .. } =
        &replaced.as_ref().unwrap().execution
    else {
        panic!()
    };
    let update = observation.progress.try_recv().unwrap();
    assert_eq!((update.work, update.completed, update.visited), (10, 1, 2));
    let mut partial = sample(0);
    partial
        .coverage
        .as_mut()
        .unwrap()
        .omissions
        .push(IndexOmission::AccessDenied.into());
    tx.try_send(complete(&request, 1, partial, vec![])).unwrap();
    cx.run_until_parked();
    let result = tool_result(replaced);
    let value = &result["structuredContent"];
    assert_eq!(value["status"], "ready");
    assert_eq!(value["id"], id);
    assert_eq!(value["total"], 2);
    cx.update_window(app.window.into(), |_, w, cx| {
        let v = app.view.read(cx);
        assert!(v.focus.is_focused(w));
        assert!(v.active().is_directory());
        assert_eq!(v.tabs.ordered().len(), 2);
        assert_eq!(items(v, &original)["status"], "stale");
        let page = items(v, value["itemsUri"].as_str().unwrap());
        assert_eq!(page["items"][0]["path"]["text"], json!(b));
        assert_eq!(page["items"][0]["logicalBytes"], 123);
        assert_eq!(page["items"][0]["files"], 1);
        assert_eq!(page["items"][1]["status"], "partial");
        assert!(page["items"][1]["logicalBytes"].is_null());
        let restored = v.tabs.state().saved_tabs().resume().unwrap();
        assert_eq!(restored.tabs[1].analysis().unwrap().folders.len(), 2);
        assert_eq!(restored.tabs[1].analysis().unwrap().request_id, 0);
    })
    .unwrap();

    let stopped = run(json!({"id":id,"paths":[a]}), cx);
    let (request, tx) = calls.try_recv().unwrap();
    tx.try_send(FolderAnalysisEvent {
        request_id: request.request_id,
        target_index: 0,
        update: Some(Update::Cancelled(Default::default())),
    })
    .unwrap();
    cx.run_until_parked();
    let status = tool_result(stopped);
    assert_eq!(status["isError"], true);
    assert_eq!(status["structuredContent"]["status"], "stopped");
    let uri = status["structuredContent"]["itemsUri"].as_str().unwrap();
    cx.update(|cx| assert_eq!(items(app.view.read(cx), uri)["status"], "stopped"));
}

#[gpui_kit::test]
fn cancelling_a_tool_scan_does_not_stop_a_replacement_or_another_tab(cx: &mut TestAppContext) {
    use super::context::{apply_tool, tool_result};
    use serde_json::json;
    let app = open(cx, &[LOCAL]);
    let calls = mock_analysis(&app, cx);
    scan(&app, vec![]);
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let run = |args, cx: &mut TestAppContext| apply_tool(&app, "set_usage_analysis", args, cx);
    let first = run(json!({"paths":[dir.path()]}), cx);
    let op = first.as_ref().unwrap();
    let stale = op.target().unwrap();
    let (_, old) = calls.try_recv().unwrap();
    let second = run(json!({"id":op.uri, "paths":[dir.path()]}), cx);
    let cancel = second.as_ref().unwrap().target().unwrap();
    let (_, pending) = calls.try_recv().unwrap();
    let other = run(json!({"paths":[dir.path()]}), cx);
    let (other_request, active) = calls.try_recv().unwrap();
    let focused = cx.update(|cx| app.view.read(cx).tabs.active_id());
    cx.update(|cx| app.view.update(cx, |v, cx| stale.cancel(v, cx)));
    cx.run_until_parked();
    assert_eq!(
        tool_result(first)["structuredContent"]["status"],
        "superseded"
    );
    assert!(old.is_closed());
    assert!(!pending.is_closed() && !active.is_closed());
    cx.update(|cx| app.view.update(cx, |v, cx| cancel.cancel(v, cx)));
    cx.run_until_parked();
    assert!(pending.is_closed());
    assert!(!active.is_closed());
    assert_eq!(
        tool_result(second)["structuredContent"]["status"],
        "stopped"
    );
    active
        .try_send(complete(&other_request, 0, sample(321), vec![]))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(tool_result(other)["structuredContent"]["status"], "ready");
    cx.update(|cx| {
        let v = app.view.read(cx);
        assert_eq!(v.tabs.active_id(), focused);
        assert_eq!(v.tabs.ordered().len(), 3);
    });
}
