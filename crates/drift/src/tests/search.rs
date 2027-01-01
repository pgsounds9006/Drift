use super::*;
use drift_core::v1::{SearchError, SearchHit, SearchPage, SearchRequest, SearchResult};

fn hit(path: &str, directory: bool) -> SearchHit {
    SearchHit {
        path: Some(crate::platform::encode(path.as_ref())),
        directory,
        ..Default::default()
    }
}

fn page(request: &SearchRequest, hits: Vec<SearchHit>) -> SearchResult {
    page_of(request, hits.len() as u32, hits)
}

fn page_of(request: &SearchRequest, total: u32, hits: Vec<SearchHit>) -> SearchResult {
    request.reply(Ok(SearchPage { total, hits }))
}

#[gpui_kit::test]
fn filter_tracks_batches_and_escape_restores_the_original_list(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    let send = |entries, complete| {
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries,
                complete,
            }))
            .unwrap()
    };
    send(vec![entry(0, "original"), entry(1, "내역.XLSX")], false);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 0_u64), cx);
        w.press("ctrl-f", cx);
        w.render_frame(cx);
        w.input("xlsx", cx);
    })
    .unwrap();
    cx.run_until_parked();
    send(vec![entry(2, "견적.xlsx"), entry(3, "견적.pdf")], true);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.active().rows.len(), 2);
        assert!(w.try_find("places").is_some());
        let filter = w.find("query-bar").bounds();
        let address = w.find("path-bar").bounds();
        assert!(filter.top() >= address.bottom());
        assert_eq!(filter.size.height, address.size.height);
        assert_eq!(view.address.read(cx).value().as_ref(), LOCAL);
        assert_eq!(view.tabs.ordered().len(), 1);
        w.press("ctrl-c", cx);
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty());
        w.click(("entry-name", 2_u64), cx);
        // Returning from a page must not steal file commands for the filter editor.
        w.press("ctrl-,", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        w.press("ctrl-x", cx);
        let cut = app.commands.try_recv().unwrap();
        assert_eq!(cut.operation(), Operation::Cut);
        assert_eq!(
            cut.items,
            [filesystem::item_target(
                &PathBuf::from(LOCAL).join("견적.xlsx"),
                false
            )]
        );
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("query-bar").is_none());
        let view = app.view.read(cx);
        assert_eq!(view.active().selection.single(), Some(0));
        assert_eq!(view.active().rows.len(), 4);
        assert!(app.searches.is_empty() && app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_includes_the_composing_syllable_without_restarting_on_commit(cx: &mut TestAppContext) {
    use gpui_kit::{ElementInputHandler, Window, test::TestInput};

    fn ime<'a>(view: &Explorer, w: &'a mut Window) -> TestInput<'a> {
        let field = view.active().field.as_ref().unwrap();
        let handler = ElementInputHandler::new(w.find("query").bounds(), field.input.clone());
        TestInput::new(handler, w)
    }

    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("견", cx);
    })
    .unwrap();
    cx.run_until_parked();
    for syllable in ["ㅈ", "저", "적"] {
        cx.update_window(app.window.into(), |_, w, cx| {
            ime(app.view.read(cx), w).compose_text(None, syllable, Some(1..1), cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    assert_eq!(request.query, "견적");
    reply
        .try_send(page(&request, vec![hit(r"D:\견적.xlsx", false)]))
        .unwrap();
    cx.run_until_parked();

    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let mut input = ime(app.view.read(cx), w);
        assert_eq!(input.marked_text_range(cx), Some(1..2));
        input.commit_text("적", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    assert!(app.searches.is_empty());
    cx.update_window(app.window.into(), |_, w, _| {
        assert_eq!(w.find(("result", 0_usize)).selected(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn internal_pages_isolate_search_commands_and_restore_the_live_query(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("견적", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-,", cx);
        w.render_frame(cx);
        assert!(w.try_find("query-bar").is_none());
        assert!(w.try_find("new-search").is_none());
        assert!(w.try_find("drift://history").is_none());
        w.click("drift://settings/navigation", cx);
    })
    .unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("tab-numbers").visible());
    })
    .unwrap();
    reply
        .try_send(page(&request, vec![hit(r"D:\견적.xlsx", false)]))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        for key in ["ctrl-x", "ctrl-c", "ctrl-p", "enter", "ctrl-enter", "f5"] {
            w.press(key, cx);
        }
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty() && app.opened.is_empty());
        assert!(app.requests.is_empty() && app.searches.is_empty());
        w.press("escape", cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert!(view.page.is_none());
        assert_eq!(view.tabs.ordered().len(), 2);
        assert_eq!(
            view.tabs.active_tab().unwrap().search().unwrap().query,
            "견적"
        );
        assert!(w.find(("result", 0_usize)).selected().unwrap());
        assert!(w.find("query-bar").visible());
        w.press("ctrl-c", cx);
        assert!(app.commands.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn global_search_keeps_native_targets_and_the_origin_across_reveal(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(8, "original")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 8_u64), cx);
        let address = w.find("path-bar").bounds();
        w.click("new-search", cx);
        w.render_frame(cx);
        assert_eq!(w.find("query-bar").bounds(), address);
        let dismiss = w.find("dismiss-query").bounds();
        assert!(dismiss.top() > address.top() && dismiss.bottom() < address.bottom());
        assert!(w.try_find("places").is_none());
        assert!(w.try_find("tree-divider").is_none());
        assert!(w.try_find("new-search").is_some());
        let contents = w
            .find(("tab-contents", app.view.read(cx).tabs.active_id()))
            .bounds();
        assert_eq!(contents.left(), w.find("tabs").bounds().right());
        assert_eq!(contents.right(), w.viewport_size().width);
        assert!(w.try_find("path-bar").is_none());
        assert!(w.try_find("copy-slot").is_none());
        assert!(app.requests.is_empty());
        w.input("견적", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    assert_eq!(request.query, "견적");
    let a = r"D:\업무\견적.xlsx";
    let b = r"\\server\영업팀\견적.xlsx";
    reply
        .try_send(page(
            &request,
            vec![
                SearchHit {
                    hidden: true,
                    may_be_placeholder: true,
                    ..hit(a, false)
                },
                hit(b, false),
                hit(r"D:\견적", true),
            ],
        ))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        use crate::icons::{Availability, Probe, Scan, SystemIcons};
        app.view.update(cx, |view, _| {
            view.host.icons = Some(Rc::new(SystemIcons::cached(
                a.into(),
                w.scale_factor(),
                Probe::Placeholder(Scan::Search {
                    epoch: request.query_id,
                    object: std::sync::Arc::default(),
                    modified: None,
                    size: None,
                }),
                Availability::Pinned,
            )));
        });
        w.render_frame(cx);
        assert_eq!(
            w.find("file-availability").label(),
            Some(app.view.read(cx).locale.text(text::CLOUD_PINNED))
        );
        super::density::assert_no_hover_fill(w, cx, ("result", 1_usize));
        assert_eq!(w.find(("result", 1_usize)).selected(), Some(false));
        assert!(w.find(("result", 0_usize)).selected().unwrap());
        let results = w.find("results").bounds();
        assert_eq!(results.right(), w.viewport_size().width);
        assert!(
            w.find(("result", 0_usize)).bounds().right()
                <= results.right() - gpui_kit::base::Scrollbar::width()
        );
        assert_eq!(
            w.find(("result", 0_usize)).bounds().top(),
            w.find("results").bounds().top()
        );
        let view = app.view.read(cx);
        let tab = view.tabs.active_id();
        let title = w.find(("tab-title", tab));
        let hint = w.find(("tab-parent", tab));
        assert_eq!(title.label(), Some("견적"));
        assert_eq!(
            hint.label(),
            Some(app.view.read(cx).locale.text(text::SEARCH_GLOBAL))
        );
        let name = w.find(("file-name-text", 0_u64));
        let parent = w.find(("entry-location", 0_u64));
        assert_eq!(name.label(), Some("견적.xlsx"));
        assert_eq!(parent.label(), Some(r"D:\업무"));
        let cell = w.find(("file-name-cell", 0_u64)).bounds();
        assert_eq!(parent.bounds().left(), name.bounds().left());
        assert!(parent.bounds().top() > name.bounds().top());
        assert!(parent.bounds().bottom() <= cell.bottom());
        assert!(parent.bounds().right() <= cell.right());
        assert_eq!(w.find("item-heading").bounds().size.width, cell.size.width);
        assert_eq!(
            w.find("sort-location").label(),
            Some(view.locale.text(text::COLUMN_LOCATION))
        );
        assert!(w.find("sort-modified").visible() && w.find("sort-size").visible());
        assert!(w.try_find("sort-time").is_none());
        assert!(w.try_find("file-columns").is_none());
        assert_eq!(
            w.find(("entry-location", 1_u64)).label(),
            Some(r"\\server\영업팀\")
        );
        let row = view.active().search().unwrap().hit(0).unwrap();
        assert_eq!(view.icon_opacity(&row.item.path, row.file.hidden), 0.5);
        // The initial highlight must not steal text commands from the query.
        w.press("ctrl-c", cx);
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty());
        w.press("down", cx);
        w.press("enter", cx);
        assert_eq!(app.opened.try_recv().unwrap().0, PathBuf::from(b));
        w.press("ctrl-enter", cx);
        w.render_frame(cx);
        assert!(w.try_find("path-bar").is_some());
        assert!(w.try_find("places").is_some());
        assert!(w.try_find("tree-divider").is_some());
        assert!(w.try_find("query-bar").is_none());
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"\\server\영업팀"));
    })
    .unwrap();
    scan(&app, vec![entry(13, "a.xlsx"), entry(7, "견적.xlsx")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(app.view.read(cx).active().selection.single(), Some(7));
        w.press("ctrl-2", cx);
        w.render_frame(cx);
        assert!(w.find(("result", 1_usize)).selected().unwrap());
        // Both results have the same basename. The selected path must be the
        // one handed to the external target, even before the pointer leaves.
        let from = w.find(("entry-name", 0_u64)).bounds().center();
        w.pointer_down(from, gpui_kit::MouseButton::Left, cx);
        w.pointer_move(
            from + gpui_kit::point(px(10.), px(0.)),
            Some(gpui_kit::MouseButton::Left),
            cx,
        );
        w.render_frame(cx);
        assert_eq!(w.find("carried-entries").label(), Some("견적.xlsx"));
        assert_eq!(w.find(("result", 0_usize)).selected(), Some(true));
        assert_eq!(w.find(("result", 1_usize)).selected(), Some(false));
        let outside = gpui_kit::point(px(-10.), from.y);
        w.pointer_move(outside, Some(gpui_kit::MouseButton::Left), cx);
        assert_eq!(
            cx.global::<OfferedFiles>().0.entries(),
            &[(PathBuf::from(a), false)]
        );
        w.pointer_up(outside, gpui_kit::MouseButton::Left, cx);
        w.render_frame(cx);
        w.click(("result", 1_usize), cx);
        w.click_with_options(
            ("result", 0_usize),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.press("ctrl-x", cx);
        let cut = app.commands.try_recv().unwrap();
        assert_eq!(cut.operation(), Operation::Cut);
        w.press("ctrl-c", cx);
        let copy = app.commands.try_recv().unwrap();
        assert_eq!(copy.operation(), Operation::Copy);
        assert_eq!(cut.items, copy.items);
        assert!(app.copied.borrow().is_empty());
        // The two hits have the same name but different native parent folders.
        w.press("ctrl-v", cx);
        assert!(app.transfers.is_empty());
        w.press("ctrl-shift-c", cx);
        assert_eq!(app.copied.take(), [PathBuf::from(a), PathBuf::from(b)]);
        w.render_frame(cx);
        let at = w.find(("result", 0_usize)).bounds().center();
        w.drag(at, gpui_kit::point(px(-10.), at.y), cx);
        assert_eq!(
            cx.global::<OfferedFiles>().0.entries(),
            &[(PathBuf::from(a), false), (PathBuf::from(b), false)]
        );
        w.right_click(("result", 1_usize), cx);
        w.render_frame(cx);
        let (menu, _reply) = app.menus.try_recv().unwrap();
        assert_eq!(menu.kind(), MenuKind::Selection);
        assert_eq!(copy.items, menu.items);
        assert!(menu.path.is_none());
        let locale = app.view.read(cx).locale;
        assert!(
            w.try_find_by_label(locale.text(text::MENU_REVEAL))
                .is_none()
        );
        assert!(
            w.try_find_by_label(locale.text(text::MENU_ANALYZE))
                .is_none()
        );
        let copy = w.find_by_label(locale.text(text::FILE_COPY_PATH)).bounds();
        w.click_at(
            "popup-menu",
            copy.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
        assert_eq!(*app.copied.borrow(), [PathBuf::from(a), PathBuf::from(b)]);
        w.render_frame(cx);
        w.right_click(("result", 2_usize), cx);
        w.render_frame(cx);
        assert!(w.find_by_label(locale.text(text::MENU_REVEAL)).visible());
        assert!(w.find_by_label(locale.text(text::MENU_ANALYZE)).visible());
        assert!(
            w.try_find_by_label(locale.text(text::MENU_OPEN_TAB))
                .is_none()
        );
        w.press("escape", cx);
        w.render_frame(cx);
        w.double_click(("result", 2_usize), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"D:\견적"));
        // Put the origin last. Closing the first tab must skip both result folders.
        app.view.update(cx, |v, cx| {
            let tab_id = v.tabs.ordered()[0].id;
            v.dispatch(
                drift_core::v1::event::Action::MoveTab(drift_core::v1::MoveTab { tab_id, gap: 4 }),
                w,
                cx,
            );
        });
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        let v = app.view.read(cx);
        assert_eq!(v.tabs.active_tab().unwrap().search().unwrap().query, "견적");
        assert_eq!(v.active().selection.single(), Some(2));
        w.press("escape", cx);
        let view = app.view.read(cx);
        assert_eq!(view.active().selection.single(), Some(8));
        assert_eq!(view.path(), PathBuf::from(LOCAL));
        assert_eq!(view.tabs.ordered().len(), 3);
    })
    .unwrap();
}

#[gpui_kit::test]
fn delete_search_selection_refreshes_its_query_without_switching_back(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("보고서", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (req, tx) = app.searches.try_recv().unwrap();
    let paths = [r"C:\work\보고서", r"D:\보관\보고서"];
    tx.try_send(page(&req, paths.map(|p| hit(p, false)).to_vec()))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("delete", cx);
        assert!(app.transfers.is_empty());
        w.click(("result", 0_usize), cx);
        w.click_with_options(
            ("result", 1_usize),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.press("delete", cx);
        w.press("delete", cx);
        w.press("ctrl-1", cx);
    })
    .unwrap();
    let (Transfer::Delete(delete), finish) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        delete.mode(),
        drift_core::v1::delete_items::Mode::ConfirmIfPermanent
    );
    assert_eq!(
        delete.items,
        paths.map(|p| filesystem::item_target(p.as_ref(), false))
    );
    assert!(app.transfers.is_empty());
    finish
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            source_folders: vec![crate::platform::encode(LOCAL.as_ref())],
            ..Default::default()
        })
        .unwrap();
    app.busy_after_ms(cx, 180);
    let (retry, _reply) = app.searches.try_recv().unwrap();
    assert_eq!(retry.query, req.query);
    assert_ne!(retry.query_id, req.query_id);
    cx.update(|cx| assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL)));
    assert_eq!(app.requests.len(), 1);
}

#[gpui_kit::test]
fn search_tab_reorders_without_restarting_or_pinning_the_origin(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL, r"D:\other"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("견적", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    reply
        .try_send(page(
            &request,
            vec![hit(r"D:\견적", true), hit(r"C:\견적", true)],
        ))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("down", cx);
        w.render_frame(cx);
        let session = app.view.read(cx).tabs.state();
        let first = session.tabs[0].id;
        let search = session.active_tab_id;
        let start = w.find(("tab", search)).bounds().center();
        let top = w.find(("tab", first)).bounds().center();
        w.drag(start, top, cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.tabs.ordered()[0].id, search);
        assert_eq!(view.tabs.active_id(), search);
        assert_eq!(
            view.active().displayed,
            crate::listing::SnapshotId::Query(request.query_id)
        );
        assert!(w.find(("result", 1_usize)).selected().unwrap());
        w.press("ctrl-2", cx);
        w.render_frame(cx);
        let tree = w.find("places").bounds().center();
        w.drag(w.find(("tab", search)).bounds().center(), tree, cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
        w.press("ctrl-l", cx);
        w.input(r"C:\ac", cx);
        w.press("left", cx);
        w.render_frame(cx);
        let blank = w.find("tab-blank").bounds().center();
        w.drag(w.find(("tab", search)).bounds().center(), blank, cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.tabs.active_id(), first);
        assert_eq!(view.tabs.ordered()[2].id, search);
        w.input("b", cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            r"C:\abc"
        );
        w.press("ctrl-3", cx);
        w.render_frame(cx);
        assert!(w.find(("result", 1_usize)).selected().unwrap());
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    assert!(app.searches.is_empty());
}

#[gpui_kit::test]
fn live_index_refresh_keeps_the_viewport_and_only_the_same_object(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("work", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let batch = |q: &SearchRequest, shift: u32, replace: bool| {
        page_of(
            q,
            1000,
            (q.offset..q.offset + q.limit)
                .map(|n| {
                    let index = (n + 1000 - shift) % 1000;
                    let mut item = hit(&format!(r"C:\work\{index}"), false);
                    item.object_id = if replace && index == 300 {
                        vec![0]
                    } else {
                        index.to_le_bytes().to_vec()
                    };
                    item
                })
                .collect(),
        )
    };
    let (first, reply) = app.searches.try_recv().unwrap();
    reply.try_send(batch(&first, 0, false)).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view
            .read(cx)
            .active()
            .scroll
            .scroll_to_item_strict(300, gpui_kit::ScrollStrategy::Center);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (visible, reply) = app.searches.try_recv().unwrap();
    assert_eq!(visible.offset, 256);
    reply.try_send(batch(&visible, 0, false)).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click(("result", 300usize), cx);
        w.render_frame(cx);
        assert!(app.view.read(cx).menu.is_open());
        app.view.update(cx, |v, cx| v.index_changed(true, cx));
        w.render_frame(cx);
        assert!(w.find(("result", 300usize)).selected().unwrap());
    })
    .unwrap();
    let original_icon = cx.update(|cx| {
        let search = app.view.read(cx).active().search().unwrap();
        assert!(!search.pending());
        search.hit(300).unwrap().icon_scan.clone()
    });
    for replaced in [false, true] {
        cx.run_until_parked();
        let (request, reply) = app.searches.try_recv().unwrap();
        assert_ne!(first.query_id, request.query_id);
        assert_eq!(request.offset, 256);
        reply.try_send(batch(&request, 1, replaced)).unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find(("result", 301usize)).selected().unwrap(), !replaced);
            let menu = app.view.read(cx).menu.active();
            assert_eq!(menu.is_some(), !replaced);
            if let Some(menu) = menu {
                assert!(menu.targets_row(|i| i == 301));
                assert!(w.find("popup-menu").visible());
            }
            let row = app
                .view
                .read(cx)
                .active()
                .search()
                .unwrap()
                .hit(301)
                .unwrap();
            assert_eq!(row.icon_scan == original_icon, !replaced);
            app.view.update(cx, |v, cx| v.index_changed(true, cx));
        })
        .unwrap();
    }
    // The entire last page was removed, leaving exactly two full pages.
    cx.run_until_parked();
    let (tail, reply) = app.searches.try_recv().unwrap();
    assert_eq!(tail.offset, 256);
    reply.try_send(page_of(&tail, 256, vec![])).unwrap();
    cx.run_until_parked();
    let (top, reply) = app.searches.try_recv().unwrap();
    assert_eq!((top.query_id, top.offset), (tail.query_id, 0));
    reply
        .try_send(page_of(&top, 256, vec![hit(r"C:\work\a", false); 128]))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find(("result", 0usize)).visible());
        // A source or policy retirement cannot wait on the next page.
        app.view.update(cx, |v, cx| v.index_changed(false, cx));
        assert!(
            app.view
                .read(cx)
                .active()
                .search()
                .unwrap()
                .total()
                .is_none()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn reloading_an_evicted_page_retires_only_the_replaced_objects_menu(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("work", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let deliver = |cx: &mut TestAppContext, page: usize, object: u8| {
        let (q, reply) = app
            .searches
            .try_recv()
            .unwrap_or_else(|error| panic!("page {page}, object {object}: {error}"));
        assert_eq!(q.offset as usize, page * crate::search::PAGE);
        let hits = (q.offset..q.offset + q.limit)
            .map(|n| {
                let mut row = hit(&format!(r"C:\work\{n}"), false);
                row.object_id = vec![object];
                row
            })
            .collect();
        reply.try_send(page_of(&q, 50_000, hits)).unwrap();
        cx.run_until_parked();
    };
    deliver(cx, 0, 1);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click(("result", 0usize), cx);
        w.render_frame(cx);
    })
    .unwrap();
    let (_, provider) = app.menus.try_recv().unwrap();
    for object in [1, 2] {
        for page in (1..=8).chain([0]) {
            let at = page * crate::search::PAGE;
            cx.update_window(app.window.into(), |_, w, cx| {
                app.view
                    .read(cx)
                    .active()
                    .scroll
                    .scroll_to_item_strict(at + 40, gpui_kit::ScrollStrategy::Center);
                w.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            deliver(cx, page, object);
        }
        cx.update(|cx| {
            let view = app.view.read(cx);
            assert_eq!(view.active().selection.contains(0), object == 1);
            assert_eq!(view.menu.is_open(), object == 1);
        });
        assert_eq!(provider.is_closed(), object == 2);
    }
}

#[gpui_kit::test]
fn rapid_scroll_discards_queued_pages_without_losing_the_list(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input(r"skills\", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    let batch = |q: &SearchRequest| {
        page_of(
            q,
            100_000,
            (q.offset..q.offset + q.limit)
                .map(|i| hit(&format!(r"C:\skills\{i}"), false))
                .collect(),
        )
    };
    reply.try_send(batch(&request)).unwrap();
    cx.run_until_parked();
    // Do not let the worker consume the queue while the viewport keeps moving.
    for i in 1..=32 {
        cx.update_window(app.window.into(), |_, w, cx| {
            app.view.read(cx).active().scroll.scroll_to_item_strict(
                i * request.limit as usize + 40,
                gpui_kit::ScrollStrategy::Center,
            );
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    let mut delivered = vec![];
    while let Ok((q, reply)) = app.searches.try_recv() {
        if !reply.is_closed() {
            delivered.push(q.offset);
            reply.try_send(q.reply(Err(SearchError::TimedOut))).unwrap();
        }
        cx.run_until_parked();
    }
    assert_eq!(delivered, [32 * request.limit]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("results").is_some());
        w.click("retry-pages", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (retry, reply) = app.searches.try_recv().unwrap();
    assert_eq!(
        (retry.query_id, retry.offset),
        (request.query_id, 32 * request.limit)
    );
    reply.try_send(batch(&retry)).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("retry-search").is_none());
        assert!(w.try_find("retry-pages").is_none());
        w.find(("result", 32 * request.limit as usize + 40));
        let search = app.view.read(cx).active().search().unwrap();
        assert_eq!(
            search.single_hit().unwrap().path,
            PathBuf::from(r"C:\skills\0")
        );
        let at = 32 * request.limit as usize + 40;
        w.click_with_options(
            ("entry-location", at),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.press("ctrl-c", cx);
        let items = app.commands.try_recv().unwrap().items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].path, hit(r"C:\skills\0", false).path);
        assert_eq!(items[1].path, hit(&format!(r"C:\skills\{at}"), false).path);
    })
    .unwrap();
}

#[gpui_kit::test]
fn late_search_is_discarded_and_far_scroll_requests_only_visible_pages(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("old", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (old, delayed) = app.searches.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-a", cx);
        w.input("new", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (next, reply) = app.searches.try_recv().unwrap();
    assert_eq!(next.query, "new");
    assert_ne!(old.query_id, next.query_id);
    assert!(delayed.is_closed());
    assert!(next.limit > 0 && next.limit <= 256);
    let first = page_of(
        &next,
        500_000,
        (0..next.limit)
            .map(|i| hit(&format!(r"C:\new{i}"), false))
            .collect(),
    );
    reply.try_send(first).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(app.searches.is_empty());
        let view = app.view.read(cx);
        assert_eq!(view.active().search().unwrap().total(), Some(500_000));
        view.active()
            .scroll
            .scroll_to_item_strict(400_000, gpui_kit::ScrollStrategy::Center);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    // A page boundary needs two replies. Free the queue slot and let the
    // second sender proceed while both replies are still outstanding.
    let mut pages = Vec::new();
    while let Ok(job) = app.searches.try_recv() {
        pages.push(job);
        cx.run_until_parked();
    }
    assert!(
        (1..=2).contains(&pages.len()),
        "fetched {} pages",
        pages.len()
    );
    assert!(
        pages
            .iter()
            .all(|(q, _)| q.offset.abs_diff(400_000) <= next.limit && q.limit == next.limit)
    );
    assert!(
        pages
            .iter()
            .any(|(q, _)| (q.offset..q.offset + q.limit).contains(&400_000))
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("escape", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 1);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(pages.iter().all(|(_, tx)| tx.is_closed()));
}

#[gpui_kit::test]
fn search_tabs_route_reverse_replies_and_ctrl_l_selects_the_visible_query(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let submit = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.press("ctrl-p", cx);
            w.render_frame(cx);
            w.input(text, cx);
        })
        .unwrap();
        app.busy_after_ms(cx, 180);
        app.searches.try_recv().unwrap()
    };
    let (a, first) = submit(cx, "aa");
    let (b, second) = submit(cx, "bb");
    assert_ne!(a.query_id, b.query_id);
    second
        .try_send(page(&b, vec![hit(r"D:\bb", true)]))
        .unwrap();
    first.try_send(page(&a, vec![hit(r"C:\aa", true)])).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("result", 0_usize), cx);
        w.press("ctrl-l", cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        let query = view.active().field.as_ref().unwrap().input.read(cx);
        assert_eq!(query.value().as_ref(), "bb");
        assert_eq!(query.selected_range(), 0..2);
        w.press("enter", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"D:\bb"));
        w.press("ctrl-2", cx);
        w.render_frame(cx);
        w.press("enter", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\aa"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn unavailable_provider_does_not_block_navigation_and_can_retry(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("test", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    reply
        .try_send(request.reply(Err(SearchError::Unavailable)))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("retry-search", cx);
        w.press("ctrl-1", cx);
        w.press("f5", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (retry, _) = app.searches.try_recv().unwrap();
    assert_eq!(retry.query, request.query);
    assert_ne!(retry.query_id, request.query_id);
    assert_eq!(app.requests.len(), 2);
}

#[gpui_kit::test]
fn ctrl_p_searches_the_registered_tree_and_retracts_hidden_results(cx: &mut TestAppContext) {
    use crate::index::manager::{Service, command};
    use drift_core::v1::{IndexNameRules, IndexRules};
    use std::{fs, time::Duration};

    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("plans");
    fs::create_dir(&folder).unwrap();
    let target = folder.join("[01] 설계 확정.pdf");
    for name in [
        &target,
        &folder.join("설계 초안.pdf"),
        &folder.join("설계.hwp"),
    ] {
        fs::write(name, b"plan").unwrap();
    }

    let app = open(cx, &[LOCAL]);
    // Only this thread may wake the GPUI test scheduler. Bridge the two
    // real worker queues synchronously at the same boundaries as Service.
    let (updates, worker) = cx.update(|cx| Service::connect(cx, tmp.path().join("cache")).unwrap());
    let publish = |cx: &mut TestAppContext| {
        let state = smol::block_on(smol::future::or(
            async { updates.recv().await.unwrap() },
            async {
                smol::Timer::after(Duration::from_secs(15)).await;
                panic!("index failed to publish");
            },
        ));
        cx.update(|cx| cx.global_mut::<Service>().publish(state));
        cx.run_until_parked();
    };
    publish(cx);
    smol::block_on(cx.update(|cx| Service::submit(cx, command::add(&folder)))).unwrap();
    while !cx.update(|cx| {
        cx.global::<Service>()
            .state()
            .status
            .locations
            .first()
            .is_some_and(|s| s.verified_count.is_some())
    }) {
        publish(cx);
    }
    let answer = |cx: &mut TestAppContext| {
        app.busy_after_ms(cx, 180);
        let (request, reply) = app.searches.try_recv().unwrap();
        let provider = cx.update(|cx| Service::provider(cx).unwrap());
        let result = smol::block_on(provider.request(request)).unwrap();
        reply.try_send(result).unwrap();
        cx.run_until_parked();
    };
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("설계 ext:pdf !초안", cx);
    })
    .unwrap();
    answer(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find(("result", 0usize)).selected(), Some(true));
        let search = app.view.read(cx).active().search().unwrap();
        assert_eq!(search.single_hit().unwrap().path, target);
        smol::block_on(Service::submit(
            cx,
            command::rules(
                None,
                IndexRules {
                    collection: None,
                    search: Some(IndexNameRules {
                        exclude_files: vec!["*.pdf".into()],
                        ..Default::default()
                    }),
                },
            ),
        ))
        .unwrap();
    })
    .unwrap();
    publish(cx);
    answer(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        let locale = app.view.read(cx).locale;
        let mut state = cx.global::<Service>().fixture_publication();
        for (queued, refreshing, message) in [
            (true, false, text::SEARCH_NO_RESULTS_YET),
            (true, true, text::SEARCH_NO_RESULTS),
            (false, false, text::SEARCH_NO_RESULTS),
        ] {
            state.status.locations[0].queued = queued;
            state.status.locations[0].refreshing = refreshing;
            cx.global_mut::<Service>().publish(state.clone());
            w.refresh();
            w.render_frame(cx);
            assert_eq!(w.find("search-message").label(), Some(locale.text(message)));
            let count = text::search_result_count(locale, 0);
            assert_eq!(w.find("status-text").label(), Some(count.as_str()));
        }
    })
    .unwrap();
    cx.update(|cx| {
        assert!(
            app.view
                .read(cx)
                .active()
                .search()
                .unwrap()
                .single_hit()
                .is_none()
        );
        assert_eq!(
            app.view.read(cx).active().search().unwrap().total(),
            Some(0)
        );
        assert_eq!(
            cx.global::<Service>().state().status.locations[0].verified_count,
            Some(3)
        );
        assert!(app.searches.is_empty());
        cx.remove_global::<Service>();
    });
    worker.join().unwrap();
}

#[gpui_kit::test]
fn search_opens_without_an_external_provider_and_links_to_index_settings(cx: &mut TestAppContext) {
    use crate::index::manager::Service;
    let app = open(cx, &[LOCAL]);
    let _commands = cx.update(|cx| Service::fixture(cx, PathBuf::from(LOCAL)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        assert!(app.view.read(cx).active().search().is_some());
        assert!(w.find("search-index-settings").visible());
        w.click("search-index-settings", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).page,
            Some(drift_core::InternalPage::Index)
        );
    })
    .unwrap();
    assert!(cx.opened_url().is_none());
}

#[gpui_kit::test]
fn review_filter_refresh_does_not_retarget_a_click(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "old.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-f", cx);
        w.render_frame(cx);
        w.input("txt", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let clicked = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press("f5", cx);
            let (req, _reply) = app.requests.try_recv().unwrap();
            app.view.update(cx, |v, cx| {
                // Keep the time between receiving a new snapshot and finishing
                // the asynchronous filter deterministic. Ordinal 0 now means new.txt.
                let rows = crate::listing::append_sorted(
                    Default::default(),
                    vec![entry(0, "new.txt"), entry(1, "aaa.txt")],
                    Default::default(),
                )
                .unwrap();
                v.receive_test_snapshot(req.request_id, rows, cx);
            });
            w.render_frame(cx);
            let v = app.view.read(cx);
            if !v
                .active()
                .rows
                .iter()
                .any(|row| row.label.as_ref() == "old.txt")
            {
                return false; // Hiding the old frame is also safe.
            }
            w.click(("entry-name", 0_u64), cx);
            true
        })
        .unwrap();
    cx.run_until_parked();
    if clicked {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press("ctrl-c", cx);
        })
        .unwrap();
        // Clearing the stale selection is safe. A different file is not.
        if let Ok(command) = app.commands.try_recv() {
            assert_eq!(
                command.items,
                [filesystem::item_target(
                    &PathBuf::from(LOCAL).join("old.txt"),
                    false
                )]
            );
        }
    }
}

#[gpui_kit::test]
fn result_menu_opens_the_original_file_after_repeated_index_changes(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("notes", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let deliver = |cx: &mut TestAppContext, ids: &[u8]| {
        let (req, tx) = app.searches.try_recv().unwrap();
        let hits = ids
            .iter()
            .map(|&id| SearchHit {
                object_id: vec![id],
                ..hit(&format!(r"C:\notes-{id}.txt"), false)
            })
            .collect();
        tx.try_send(page(&req, hits)).unwrap();
        cx.run_until_parked();
    };
    deliver(cx, &[1, 2]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click(("result", 1usize), cx);
        w.render_frame(cx);
    })
    .unwrap();
    for order in [[2, 1], [3, 2], [2, 3]] {
        cx.update(|cx| app.view.update(cx, |v, cx| v.index_changed(true, cx)));
        cx.run_until_parked();
        deliver(cx, &order);
    }
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let label = app.view.read(cx).locale.text(text::MENU_OPEN);
        let at = w.find_by_label(label).bounds().center();
        w.click_at("popup-menu", at - w.find("popup-menu").bounds().origin, cx);
        let (path, done) = app.opened.try_recv().unwrap();
        assert_eq!(path, PathBuf::from(r"C:\notes-2.txt"));
        assert!(app.view.read(cx).feedback.busy());
        done.try_send(ActionResult::completed()).unwrap();
    })
    .unwrap();
    assert!(app.busy_after_ms(cx, 100));
    assert!(!app.busy_after_ms(cx, 500));
}

#[gpui_kit::test]
fn refreshed_search_retires_row_inputs_even_at_the_same_path_and_position(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("notes", cx);
    })
    .unwrap();
    let results = |cx: &mut TestAppContext| {
        app.busy_after_ms(cx, 180);
        let (req, tx) = app.searches.try_recv().unwrap();
        tx.try_send(page(&req, vec![hit(r"C:\notes.txt", false)]))
            .unwrap();
        cx.run_until_parked();
        req.query_id
    };
    let first = results(cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("result", 0_usize), cx);
        w.press("f2", cx);
        w.render_frame(cx);
        w.input("draft", cx);
        app.view.update(cx, |view, cx| {
            assert!(view.rename.edit().is_some());
            view.refresh_search(view.tabs.origin(), cx);
            assert!(view.rename.edit().is_none());
        });
    })
    .unwrap();
    assert_ne!(first, results(cx));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("rename-input").is_none());
        w.click_with_options(
            ("result", 0_usize),
            ClickOptions::new().with_button(MouseButton::Right),
            cx,
        );
        w.render_frame(cx);
        app.view.update(cx, |view, cx| {
            assert!(view.menu.is_open());
            view.refresh_search(view.tabs.origin(), cx);
            assert!(!view.menu.is_open());
        });
        assert!(app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn review_cancelled_search_delete_does_not_arm_another_file(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("txt", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let results = |req: &SearchRequest| {
        page(
            req,
            vec![hit(r"C:\first.txt", false), hit(r"C:\chosen.txt", false)],
        )
    };
    let (req, tx) = app.searches.try_recv().unwrap();
    tx.try_send(results(&req)).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("result", 1_usize), cx);
        w.press("delete", cx);
    })
    .unwrap();
    let (Transfer::Delete(selected), reply) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        selected.items,
        [filesystem::item_target(r"C:\chosen.txt".as_ref(), false)]
    );
    reply
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            source_folders: vec![crate::platform::encode(r"C:\".as_ref())],
            ..Default::default()
        })
        .unwrap();
    app.busy_after_ms(cx, 180);
    if let Ok((req, tx)) = app.searches.try_recv() {
        tx.try_send(results(&req)).unwrap();
        cx.run_until_parked();
    }
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("delete", cx);
    })
    .unwrap();
    // No new user selection. A repeated command may never target first.txt.
    if let Ok((Transfer::Delete(second), _)) = app.transfers.try_recv() {
        assert_eq!(second.items, selected.items);
    }
}

#[gpui_kit::test]
fn cancelling_after_a_hover_switch_refreshes_the_original_search_and_destination(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("new-search", cx);
        w.render_frame(cx);
        w.input("report", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    reply
        .try_send(page(
            &request,
            vec![
                hit(r"C:\other\report.doc", false),
                hit(r"C:\other\report.txt", false),
            ],
        ))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("result", 0_usize), cx);
        w.click_with_options(
            ("result", 1_usize),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        w.render_frame(cx);
        let at = w.find(("result", 0_usize)).bounds().center();
        let tab = w.find(("tab", 1_u64)).bounds().center();
        w.pointer_down(at, MouseButton::Left, cx);
        w.pointer_move(
            at + gpui_kit::point(px(0.), px(14.)),
            Some(MouseButton::Left),
            cx,
        );
        w.render_frame(cx);
        w.pointer_move(tab, Some(MouseButton::Left), cx);
        w.render_frame(cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 650);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        let tab = w.find(("tab", 1_u64)).bounds().center();
        w.pointer_up(tab, MouseButton::Left, cx);
    })
    .unwrap();
    let (Transfer::InternalDrop(drop), finish) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(drop.items.len(), 2);
    finish
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            source_folders: vec![crate::platform::encode(r"C:\other".as_ref())],
            ..Default::default()
        })
        .unwrap();
    app.busy_after_ms(cx, 180);
    let (next, _) = app.searches.try_recv().unwrap();
    assert_eq!(next.query, request.query);
    assert_ne!(next.query_id, request.query_id);
    scan(&app, vec![entry(3, "report.txt")]);
    assert!(app.transfers.is_empty());
}

#[gpui_kit::test]
fn index_orders_the_entire_query_and_shift_keeps_paths(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("report", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, tx) = app.searches.try_recv().unwrap();
    let files = || {
        vec![
            hit(r"C:\a\report1", false),
            hit(r"D:\b\report2", false),
            hit(r"D:\c\report3", false),
        ]
    };
    let mut original = files();
    original.reverse();
    tx.try_send(page(&request, original)).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-location", 0_usize), cx);
        w.click_with_options(
            ("entry-location", 1_usize),
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                shift: true,
                ..Default::default()
            }),
            cx,
        );
        w.press("ctrl-c", cx);
        assert_eq!(app.commands.try_recv().unwrap().items.len(), 2);
        w.click("sort-location", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (sorted, tx) = app.searches.try_recv().unwrap();
    assert_ne!(request.query_id, sorted.query_id);
    assert_eq!(
        sorted.order(),
        drift_core::v1::search_request::Order::Location
    );
    assert!(!sorted.descending);
    tx.try_send(page(&sorted, files())).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let selection = &app.view.read(cx).active().selection;
        assert_eq!(selection.ordinals, vec![1, 2]);
        assert_eq!((selection.anchor, selection.cursor), (Some(2), Some(1)));
        w.press("ctrl-c", cx);
        let items = app.commands.try_recv().unwrap().items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].path, files()[1].path);
        assert_eq!(items[1].path, files()[2].path);
        w.click("sort-location", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (descending, tx) = app.searches.try_recv().unwrap();
    assert!(descending.descending);
    let mut changed = files();
    changed.reverse();
    changed[1].directory = true;
    tx.try_send(page(&descending, changed)).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(app.view.read(cx).active().selection.ordinals.is_empty());
        w.press("delete", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn select_all_resolves_offscreen_pages_before_running_file_actions(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("report", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, tx) = app.searches.try_recv().unwrap();
    let count = 4 * request.limit + 2;
    let reply = |q: &SearchRequest| {
        page_of(
            q,
            count,
            (q.offset..(q.offset + q.limit).min(count))
                .map(|n| hit(&format!(r"C:\reports\report{n}"), false))
                .collect(),
        )
    };
    tx.try_send(reply(&request)).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("result", 0_usize), cx);
        w.press("ctrl-a", cx);
        w.press("ctrl-c", cx);
        w.press("delete", cx);
        assert!(app.commands.is_empty() && app.transfers.is_empty());
    })
    .unwrap();
    cx.run_until_parked();
    let (next, tx) = app.searches.try_recv().unwrap();
    assert_eq!(next.offset, request.limit);
    assert!(app.searches.is_empty());
    tx.try_send(reply(&next)).unwrap();
    cx.run_until_parked();
    // Each accepted page advances the selection even without another frame.
    let (middle, tx) = app.searches.try_recv().unwrap();
    assert_eq!(middle.offset, 2 * request.limit);
    keys(&app, cx, &["ctrl-1"]);
    tx.try_send(reply(&middle)).unwrap();
    cx.run_until_parked();
    assert!(app.searches.is_empty());
    keys(&app, cx, &["ctrl-2"]);

    let (covered, tx) = app.searches.try_recv().unwrap();
    assert_eq!(covered.offset, 3 * request.limit);
    cx.update_window(app.window.into(), |_, w, cx| w.click("settings", cx))
        .unwrap();
    tx.try_send(reply(&covered)).unwrap();
    cx.run_until_parked();
    assert!(app.searches.is_empty());
    keys(&app, cx, &["escape"]);

    let (tail, tx) = app.searches.try_recv().unwrap();
    assert_eq!(tail.offset, 4 * request.limit);
    assert_eq!(tail.query_id, request.query_id);
    assert!(app.searches.is_empty());
    tx.try_send(tail.reply(Err(SearchError::TimedOut))).unwrap();
    cx.run_until_parked();
    assert!(app.searches.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-c", cx);
        assert!(app.commands.is_empty());
        assert!(app.searches.is_empty());
        w.click("retry-pages", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (retry, tx) = app.searches.try_recv().unwrap();
    assert_eq!(retry, tail);
    tx.try_send(reply(&retry)).unwrap();
    cx.run_until_parked();
    assert!(app.commands.is_empty() && app.transfers.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-c", cx);
        assert_eq!(app.commands.try_recv().unwrap().items.len(), count as usize);
    })
    .unwrap();
}
