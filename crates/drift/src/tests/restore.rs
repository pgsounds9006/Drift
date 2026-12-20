use super::*;
use crate::shortcuts::Store;
use drift_core::v1::{MoveTab, event::Action};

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
        for listing in view.listings.values() {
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
fn invalid_tab_order_cannot_overwrite_the_saved_file(cx: &mut TestAppContext) {
    use drift_core::v1::{SavedTab, SavedTabs};
    use prost::Message;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tabs.pb");
    let tab = SavedTab {
        location: Some(filesystem::location(LOCAL.as_ref())),
        ..Default::default()
    };
    let corrupt = SavedTabs {
        tabs: vec![tab.clone(), tab],
        active_position: 0,
    }
    .encode_to_vec();
    std::fs::write(&path, &corrupt).unwrap();
    let app = open_with_store(
        cx,
        &[] as &[&str],
        Some(Store::new(dir.path().join("shortcuts.pb"))),
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(app.view.read(cx).session.tabs.len(), 1);
        w.press("ctrl-t", cx);
        assert!(app.view.read(cx).tab_memory.is_none());
    })
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), corrupt);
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
            let tab_id = v.session.active_tab_id;
            v.dispatch(Action::MoveTab(MoveTab { tab_id, gap: 1 }), w, cx);
            // Close immediately, before the delayed write has started.
            drop(v.tab_memory.take());
        });
    })
    .unwrap();

    let next = open_with_store(cx, &[] as &[&str], store());
    cx.update_window(next.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let v = next.view.read(cx);
        assert_eq!(v.session.tabs.len(), 4);
        assert_eq!(v.session.active_tab_id, v.session.tabs[1].id);
        let dormant = &v.session.tabs[2];
        assert!(matches!(dormant.load, Some(Load::Dormant(_))));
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
        assert_eq!(v.session.active_tab_id, v.session.tabs[1].id);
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
        assert_eq!(v.session.active_tab_id, v.session.tabs[0].id);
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
        w.click(("entry", 1_u64), cx);
        w.click("settings", cx);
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
        assert!(v.listings.values().all(|l| l.rows[0].directory));
        assert_eq!(v.active().rows[1].ordinal, 3);
        assert_eq!(v.active().selection.single(), Some(1));
        w.press("ctrl-t", cx);
        scan(&app, items());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(app.view.read(cx).active().rows[0].directory));
}
