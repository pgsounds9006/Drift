use super::*;

#[gpui_kit::test]
fn closing_a_background_tab_preserves_the_active_query_caret_and_selection(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL, r"D:\other"]);
    let (_, other) = app.requests.try_recv().unwrap();
    let (_, pending) = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        let background = app.view.read(cx).tabs.active_id();
        let first = app.view.read(cx).tabs.ordered()[0].id;
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.input("ac", cx);
        w.press("left", cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        let active = view.tabs.active_id();
        let input = view.active().field.as_ref().unwrap().input.clone();
        assert_eq!(input.read(cx).selected_range(), 1..1);

        w.click_with_options(
            ("tab", background),
            ClickOptions::new().with_button(MouseButton::Middle),
            cx,
        );
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.tabs.active_id(), active);
        assert!(view.tabs.listing(background).is_none());
        assert_eq!(input.read(cx).selected_range(), 1..1);
        w.input("b", cx);
        assert_eq!(input.read(cx).value().as_ref(), "abc");

        w.press("shift-left", cx);
        assert_eq!(input.read(cx).selected_range(), 1..2);
        w.render_frame(cx);
        w.hover(("tab", first), cx);
        w.render_frame(cx);
        w.click(("close", first), cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 1);
        w.input("d", cx);
        assert_eq!(input.read(cx).value().as_ref(), "adc");
    })
    .unwrap();
    cx.run_until_parked();
    assert!(pending.is_closed() && other.is_closed());
}

#[gpui_kit::test]
fn vertical_tabs_reveal_the_active_row_and_keep_new_in_the_title_bar(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let first = app.view.read(cx).tabs.active_id();
        // A rejected close must not discard the only listing or cancel its scan.
        app.view.update(cx, |view, cx| {
            view.dispatch(drift_core::v1::event::Action::CloseTab(first), window, cx);
        });
        assert!(app.view.read(cx).active().scan.is_some());
        let plus = window.find("new").bounds();
        let search = window.find("new-search").bounds();
        assert!(search.left() > plus.right() + px(30.));
        assert!(
            window
                .find("window-drag")
                .bounds()
                .contains(&search.center())
        );
        let list = window.find("tabs").bounds();
        let tree = window.find("places").bounds();
        let bar = window.find("title-bar").bounds();
        assert!(window.try_find(("close", first)).is_none());
        assert!(bar.contains(&plus.center()));
        assert!(bar.contains(&window.find("path-bar").bounds().center()));
        assert_eq!(list.top(), bar.bottom());
        assert_eq!(tree.top(), list.top());
        assert_eq!(window.find(("tab", first)).bounds().top(), list.top());
        assert_eq!(tree.left(), list.right());
        let settings = window.find("settings").bounds();
        let status = window.find("status-bar").bounds();
        assert_eq!(settings.top() - list.bottom(), px(6.));
        assert_eq!(status.bottom() - settings.bottom(), px(6.));
        assert_eq!(tree.bottom(), status.top());
        assert_eq!(status.left() + px(1.), list.right());
        for count in 2..=24 {
            window.click("new", cx);
            window.render_frame(cx);
            let session = app.view.read(cx).tabs.state();
            assert_eq!(session.tabs.len(), count);
            assert_eq!(session.active_tab_id, session.tabs.last().unwrap().id);
            let row = window.find(("tab", session.active_tab_id));
            assert_eq!(row.selected(), Some(true));
            let bounds = row.bounds();
            assert!(
                bounds.top() >= list.top() && bounds.bottom() <= list.bottom(),
                "{count}: {bounds:?} in {list:?}"
            );
            assert_eq!(window.find("new").bounds(), plus);
        }
        let last = app.view.read(cx).tabs.active_id();
        let place = window.find("place-1").bounds();
        let before = window.find(("tab", last)).bounds();
        window.scroll(
            "tabs",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(18.))),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find(("tab", last)).bounds().top() > before.top());
        assert_eq!(window.find("place-1").bounds(), place);
        assert_eq!(window.find("settings").bounds(), settings);
        assert_eq!(app.view.read(cx).tabs.active_id(), last);
        window.press("ctrl-1", cx);
        window.render_frame(cx);
        let second = app.view.read(cx).tabs.ordered()[1].id;
        assert!(window.find(("tab", first)).bounds().top() >= list.top());
        assert!(
            window.find(("tab", first)).bounds().bottom()
                <= window.find(("tab", second)).bounds().top()
        );
        window.click_with_options(
            ("tab", second),
            ClickOptions::new().with_button(MouseButton::Middle),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(app.view.read(cx).tabs.active_id(), first);
        window.click(("close", first), cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 22);
        window.press("ctrl-9", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let active = app.view.read(cx).tabs.active_id();
        let list = window.find("tabs").bounds();
        let row = window.find(("tab", active)).bounds();
        assert!(
            row.top() >= list.top() && row.bottom() <= list.bottom(),
            "{row:?} in {list:?}"
        );
        assert!(window.find(("tab-title", active)).bounds().size.width > px(0.));
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 23);
        window.press("ctrl-w", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 22);
    })
    .unwrap();
    // Closing both background and active tabs should cancel just their reads,
    // even though every tab here points at the same folder.
    cx.run_until_parked();
    let mut scans = std::iter::from_fn(|| app.requests.try_recv().ok());
    assert!(scans.next().unwrap().1.is_closed());
    assert!(scans.next().unwrap().1.is_closed());
    assert_eq!(scans.filter(|(_, tx)| !tx.is_closed()).count(), 22);
}

#[gpui_kit::test]
fn tab_drop_uses_tab_identity_inside_strip_and_folder_only_in_tree(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL, r"D:\other", LOCAL]);
    let _scans: Vec<_> = std::iter::from_fn(|| app.requests.try_recv().ok()).collect();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let ids = |cx: &gpui_kit::App| {
            app.view
                .read(cx)
                .tabs
                .ordered()
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        let original = ids(cx);
        let (a, b, c) = (original[0], original[1], original[2]);
        let blank = w.find("tab-blank").bounds();
        assert!(blank.top() >= w.find(("tab", c)).bounds().bottom());
        let drag = |w: &mut gpui_kit::Window,
                    cx: &mut gpui_kit::App,
                    id: u64,
                    to,
                    cancel,
                    marker: &'static str| {
            let from = w.find(("tab", id)).bounds().center();
            w.simulate_mouse_move(from, cx);
            w.dispatch_event(
                MouseDownEvent {
                    position: from,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            for position in [from + gpui_kit::point(px(0.), px(10.)), to] {
                w.render_frame(cx);
                w.dispatch_event(
                    gpui_kit::MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Default::default(),
                    }
                    .to_platform_input(),
                    cx,
                );
            }
            w.render_frame(cx);
            assert!(cx.has_active_drag());
            w.find(marker);
            if cancel {
                w.press("escape", cx);
            }
            w.dispatch_event(
                MouseUpEvent {
                    position: to,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
            assert!(!cx.has_active_drag() && w.try_find("tab-gap").is_none());
        };
        // The fixed root isn't pinnable, but its two tabs are independently movable.
        drag(w, cx, a, blank.center(), true, "tab-gap");
        assert_eq!(ids(cx), original);
        drag(w, cx, a, blank.center(), false, "tab-gap");
        assert_eq!(ids(cx), [b, c, a]);
        assert_eq!(app.view.read(cx).tabs.active_id(), c);
        let top = w.find(("tab", b)).bounds().center();
        drag(w, cx, c, top, false, "tab-gap");
        assert_eq!(ids(cx), [c, b, a]);
        assert_eq!(app.view.read(cx).tabs.active_id(), c);
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
        let tree = w.find("places").bounds().center();
        // A tab is a source for pinning, never for deleting its folder.
        let bin = w.find("place-trash").bounds().center();
        drag(w, cx, b, bin, false, "shortcut-gap");
        assert!(app.transfers.is_empty());
        assert_eq!(ids(cx), [c, b, a]);
        assert!(app.view.read(cx).tree.pinned(r"D:\other".as_ref()));
        // Repeating a drop from the same tab adds a second independent shortcut.
        assert!(tree.y > w.find("place-trash").bounds().bottom());
        assert!(w.find("place-2").bounds().bottom() <= w.find("place-trash").bounds().top());
        app.view.update(cx, |view, cx| {
            view.put_shortcut(r"C:\Notes".as_ref(), view.tree.shortcut_count(), cx);
        });
        w.render_frame(cx);
        drag(w, cx, b, tree, false, "shortcut-gap");
        let shortcuts = &app.view.read(cx).tree;
        assert_eq!(shortcuts.shortcut_count(), 3);
        let folders = shortcuts.snapshot().folders;
        assert_eq!(folders[0], folders[2]);
        assert!(w.find("place-2").bounds().bottom() <= w.find("place-3").bounds().top());
        assert!(w.find("place-3").bounds().bottom() <= w.find("place-4").bounds().top());
        assert!(w.find("place-4").bounds().bottom() <= w.find("place-trash").bounds().top());
        w.press("ctrl-2", cx);
        assert_eq!(app.view.read(cx).tabs.active_id(), b);
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_hints_use_the_same_slots_and_targets_as_the_first_nine_tabs(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL; 10]);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let tabs = &app.view.read(cx).tabs.ordered();
        let (first, ninth, tenth) = (tabs[0].id, tabs[8].id, tabs[9].id);
        let icon = window.find(("tab-icon", first)).bounds();
        let name = window.find(("tab-title", first)).bounds();
        let active_name = window.find(("tab-title", tenth)).bounds();
        let plus = window.find("new").bounds();
        let search = window.find("new-search").bounds();
        let close = window.find(("close", tenth)).bounds();
        window.change_modifiers(
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(window.find(("tab-key", first)).bounds(), icon);
        assert_eq!(window.find(("tab-title", first)).bounds(), name);
        assert!(window.find(("tab-key", ninth)).visible());
        assert_eq!(window.find("new-key").label(), Some("T"));
        assert_eq!(window.find("new-search-key").label(), Some("P"));
        assert_eq!(window.find(("close-key", tenth)).label(), Some("W"));
        assert_eq!(window.find("new").bounds(), plus);
        assert_eq!(window.find("new-search").bounds(), search);
        assert_eq!(window.find(("close", tenth)).bounds(), close);
        assert_eq!(window.find(("tab-title", tenth)).bounds(), active_name);
        assert_eq!(window.find(("tab-key", tenth)).label(), Some("`"));
        let terminal = window.find(("tab-terminal", tenth)).bounds();
        assert_eq!(terminal.size.width, icon.size.width);
        assert!(terminal.right() <= active_name.left());
        assert!(
            window.find(("terminal-icon", tenth)).bounds().bottom()
                <= window.find(("tab-key", tenth)).bounds().top()
        );
        window.key_down("9", false, cx);
        window.key_up("9", cx);
        assert_eq!(app.view.read(cx).tabs.active_id(), ninth);
        window.render_frame(cx);
        assert!(window.find(("tab-terminal", ninth)).visible());
        assert!(window.find(("tab-icon", tenth)).visible());
        assert!(window.try_find(("close-key", tenth)).is_none());
        window.change_modifiers(Default::default(), cx);
        assert_eq!(window.find(("tab-icon", first)).bounds(), icon);
        assert!(window.try_find(("tab-key", first)).is_none());
        assert!(
            window.try_find("new-search-key").is_none() && window.try_find("new-key").is_none()
        );
        assert!(window.try_find(("tab-terminal", ninth)).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_buttons_act_on_the_same_tab_as_the_keyboard(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let first = app.view.read(cx).tabs.active_id();
        w.change_modifiers(
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert!(w.try_find(("close-key", first)).is_none());
        for (button, search) in [("new-key", false), ("new-search-key", true)] {
            let at = w.find(button).bounds().center();
            w.pointer_down(at, MouseButton::Left, cx);
            w.pointer_up(at, MouseButton::Left, cx);
            w.render_frame(cx);
            let view = app.view.read(cx);
            assert_eq!(view.tabs.ordered().len(), 2);
            assert_eq!(view.active().search().is_some(), search);
            let id = view.tabs.active_id();
            assert_eq!(w.try_find(("tab-terminal", id)).is_some(), !search);
            assert!(w.try_find(("close-key", first)).is_none());
            let at = w.find(("close-key", id)).bounds().center();
            w.pointer_down(at, MouseButton::Left, cx);
            w.pointer_up(at, MouseButton::Left, cx);
            w.render_frame(cx);
            assert_eq!(app.view.read(cx).tabs.active_id(), first);
            assert_eq!(app.view.read(cx).tabs.ordered().len(), 1);
        }
        assert!(app.terminals.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn tab_captions_distinguish_matching_names_and_network_roots(cx: &mut TestAppContext) {
    let paths = [
        r"C:\",
        r"C:\설계\도면",
        r"D:\검토\도면",
        r"\\host\",
        r"\\host\자료",
    ];
    let app = open(cx, &paths);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let ids: Vec<_> = app
            .view
            .read(cx)
            .tabs
            .ordered()
            .iter()
            .map(|t| t.id)
            .collect();
        assert!(w.try_find(("tab-parent", ids[3])).is_none());
        assert_eq!(w.find(("tab-title", ids[3])).label(), Some(paths[3]));
        let generic = app.view.read(cx).locale.text(text::DRIVE_GENERIC);
        for (i, parent, name) in [
            (0, generic, paths[0]),
            (1, r"C:\설계", "도면"),
            (2, r"D:\검토", "도면"),
            (4, r"\\host\", "자료"),
        ] {
            let id = ids[i];
            let title = w.find(("tab-title", id));
            let hint = w.find(("tab-parent", id));
            assert_eq!(title.label(), Some(name));
            assert_eq!(hint.label(), Some(parent));
            assert_eq!(title.bounds().left(), hint.bounds().left());
            assert_eq!(title.bounds().bottom() - hint.bounds().top(), px(2.));
            assert_eq!(hint.bounds().bottom() - title.bounds().top(), px(32.));
            assert_eq!(w.find(("tab", id)).label(), Some(paths[i]));
            w.click(("tab", id), cx);
            w.render_frame(cx);
            assert_eq!(app.view.read(cx).path(), PathBuf::from(paths[i]));
        }
        w.click("place-1", cx);
        w.render_frame(cx);
        assert_eq!(w.find(("tab-title", ids[4])).label(), Some("work"));
        assert_eq!(w.find(("tab-parent", ids[4])).label(), Some(r"C:\"));
        assert_eq!(w.find(("tab-parent", ids[1])).label(), Some(r"C:\설계"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn both_dividers_preserve_file_space_and_restore_after_a_shrink(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\작업"]);
    let widths = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let drag =
                |w: &mut gpui_kit::Window, cx: &mut gpui_kit::App, id: &'static str, x: f32, y| {
                    let band = w.find(id).bounds();
                    let start = gpui_kit::point(band.center().x, y);
                    let end = gpui_kit::point(px(x), start.y);
                    w.pointer_move(start, None, cx);
                    w.pointer_down(start, MouseButton::Left, cx);
                    w.pointer_move(
                        start + gpui_kit::point(px(10.), px(0.)),
                        Some(MouseButton::Left),
                        cx,
                    );
                    w.pointer_move(end, Some(MouseButton::Left), cx);
                    w.pointer_up(end, MouseButton::Left, cx);
                    w.render_frame(cx);
                };
            let tree_width = w.find("places").bounds().size.width;
            let band = w.find("tree-divider").bounds();
            // At rest only the divider between the tree and file list is visible.
            let line = w.find("divider-line").bounds();
            assert_eq!(line.center(), band.center());
            let inset = line.top() - band.top();
            assert!(inset > px(3.));
            let edge = w.find("places").bounds().right();
            assert_eq!(edge - w.find("place-1").bounds().right(), inset);
            assert_eq!(w.find("sort-name").bounds().left() - edge, inset);
            let tabs_edge = w.find("tabs-divider").bounds();
            assert_eq!(tabs_edge.top(), px(0.));
            assert_eq!(tabs_edge.bottom(), w.viewport_size().height);
            assert_eq!(tabs_edge.size.width, px(9.));
            let header = w.find("title-bar").bounds().center().y;
            let footer = w.find("status-bar").bounds().center().y;
            drag(w, cx, "tabs-divider", 254., header);
            let tabs = w.find("tabs").bounds();
            assert_eq!(tabs.right(), px(254.));
            assert_eq!(tabs.right(), w.find("window-drag").bounds().right());
            assert!(w.find("path-bar").bounds().left() > tabs.right());
            assert_eq!(w.find("places").bounds().size.width, tree_width);
            drag(w, cx, "tree-divider", 540., band.top() + px(3.));
            assert_eq!(w.find("places").bounds().right(), px(540.));
            assert_eq!(w.find("tabs").bounds(), tabs);
            assert!(app.view.read(cx).tree.snapshot().folders.is_empty());
            assert!(w.try_find("shortcut-gap").is_none());
            let saved_tree = w.find("places").bounds().size.width;
            w.press("ctrl-p", cx);
            w.render_frame(cx);
            drag(w, cx, "tabs-divider", 280., footer);
            assert_eq!(w.find("tabs").bounds().right(), px(280.));
            w.press("escape", cx);
            w.render_frame(cx);
            assert_eq!(w.find("places").bounds().size.width, saved_tree);
            let tree_width = w.find("places").bounds().size.width;
            let splitter = w.find("tabs-divider").bounds();
            w.click("settings", cx);
            w.render_frame(cx);
            assert!(w.try_find("tree-divider").is_none());
            assert_eq!(w.find("tabs-divider").bounds(), splitter);
            w.hover("tabs-divider", cx);
            w.render_frame(cx);
            assert_eq!(
                w.find("tabs-divider-line").bounds().center(),
                splitter.center()
            );
            drag(w, cx, "tabs-divider", 290., splitter.center().y);
            let categories = w.find("categories").bounds();
            assert_eq!(categories.right(), px(290.));
            assert_eq!(w.find("window-drag").bounds().right(), categories.right());
            w.click("drift://settings/appearance", cx);
            assert_eq!(w.find("categories").bounds(), categories);
            w.click("back-to-files", cx);
            w.render_frame(cx);
            assert_eq!(w.find("tabs").bounds(), categories);
            assert_eq!(w.find("places").bounds().size.width, tree_width);
            (categories.size.width, tree_width)
        })
        .unwrap();
    for width in [540., 1080.] {
        cx.simulate_window_resize(app.window.into(), size(px(width), px(320.)));
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let tabs = w.find("tabs").bounds().size.width;
            let tree = w.find("places").bounds().size.width;
            assert!(tabs >= px(136.) && tree >= px(144.) && tabs + tree <= px(width - 220.));
            assert_eq!(w.find("window-drag").bounds().size.width, tabs);
            if width == 1080. {
                assert_eq!((tabs, tree), widths);
            }
        })
        .unwrap();
    }
}
