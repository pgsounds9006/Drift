use super::*;
use crate::localization::Locale;

#[test]
fn locations_are_distinct_from_shortcuts_and_file_paths() {
    let en = Locale::english();
    let ko = Locale::from_preference("ko");
    for (id, korean, english) in [
        (text::LOCATIONS, "로케이션", "Locations"),
        (text::MENU_PIN, "로케이션에 추가", "Add to Locations"),
        (
            text::MENU_UNPIN,
            "로케이션에서 제거",
            "Remove from Locations",
        ),
        (
            text::SETTINGS_OPEN_LOCATION,
            "사용자 로케이션 이동",
            "Go to Custom Location",
        ),
        (text::SETTINGS_SHORTCUTS, "단축키", "Keyboard Shortcuts"),
        (text::COLUMN_LOCATION, "위치", "Location"),
    ] {
        assert_eq!(ko.text(id), korean);
        assert_eq!(en.text(id), english);
    }
}

#[test]
fn language_tags_and_fluent_plural_forms() {
    let en = Locale::english();
    let ko = Locale::from_preference("ko-KR");
    assert_eq!(Locale::from_preference("en-GB"), en);
    assert_eq!(Locale::from_preference("unsupported"), en);
    assert_eq!(ko.tag(), "ko");
    assert_ne!(en.text(text::MENU_REFRESH), ko.text(text::MENU_REFRESH));
    assert!(text::item_count(en, 0_usize).ends_with(" items"));
    assert!(text::item_count(en, 1_usize).ends_with(" item"));
    assert!(text::item_count(en, 2_usize).ends_with(" items"));
    assert!(text::item_count(ko, 2_usize).ends_with("개 항목"));
    for locale in Locale::all() {
        assert!(text::delete_description(locale, "one.txt\ntwo.txt").contains("\n\n"));
        assert!(text::file_size(locale, "kb", "1.5").contains("1.5"));
    }
}

#[gpui_kit::test]
fn language_picker_preserves_live_tabs_and_persists_the_choice(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let bookmarks = dir.path().join("shortcuts.pb");
    // Drift 0.2.0 stored folders_first and favorites_import_accepted at tags 6 and 9.
    std::fs::write(dir.path().join("preferences.pb"), [0x30, 1, 0x48, 0]).unwrap();
    let store = crate::shortcuts::Store::new(bookmarks.clone());
    let app = open_with_store(cx, &[r"\\server\share", LOCAL], Some(store));
    let (_, pending) = app.requests.try_recv().unwrap();
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![entry(1, "notes.txt"), entry(2, "draft.md")],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let en = Locale::english();
    let ko = Locale::from_preference("ko");
    let (session, input) = cx
        .update_window(app.window.into(), |_, w, cx| {
            app.view
                .update(cx, |view, cx| view.change_language(en.tag(), w, cx));
            w.render_frame(cx);
            w.press("ctrl-f", cx);
            w.render_frame(cx);
            w.input("notes", cx);
            let view = app.view.read(cx);
            (
                view.tabs.state().clone(),
                view.active().field.as_ref().unwrap().input.clone(),
            )
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry-name", 1_u64), cx);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(1));
        w.click("settings", cx);
    })
    .unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));

    let choose = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let button = w.find("ui-language").bounds();
            assert!(button.size.width > px(60.) && button.right() <= px(540.));
            w.click("ui-language", cx);
            w.render_frame(cx);
            let popup = w.find("popup-menu").bounds();
            let option = w.find_by_label(label).bounds();
            assert!(popup.contains(&option.center()));
            w.click_at("popup-menu", option.center() - popup.origin, cx);
            w.render_frame(cx);
        })
        .unwrap();
    };
    choose(cx, ko.text(text::LANGUAGE_NAME));
    cx.update_window(app.window.into(), |_, w, cx| {
        let view = app.view.read(cx);
        assert_eq!(view.locale, ko);
        assert_eq!(view.tabs.state(), &session);
        assert_eq!(
            w.find("drift://settings").label(),
            Some(ko.text(text::SETTINGS_GENERAL))
        );
        assert_eq!(view.active().selection.single(), Some(1));
        w.click("back-to-files", cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.active().field.as_ref().unwrap().input, input);
        assert_eq!(input.read(cx).value().as_ref(), "notes");
        assert_eq!(w.find("query").label(), Some(ko.text(text::SEARCH_FILTER)));
        assert_eq!(w.find(("entry", 1_u64)).selected(), Some(true));
        assert!(!pending.is_closed());
        assert!(app.requests.is_empty());
        w.click("settings", cx);
    })
    .unwrap();

    choose(cx, ko.text(text::LANGUAGE_SYSTEM));
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(app.view.read(cx).locale, Locale::from_preference(""));
        let system = app.view.read(cx).locale;
        w.click("drift://settings/appearance", cx);
        w.render_frame(cx);
        assert_eq!(
            w.find("drift://settings/appearance").label(),
            Some(system.text(text::SETTINGS_APPEARANCE))
        );
        w.click("drift://settings", cx);
    })
    .unwrap();
    choose(cx, ko.text(text::LANGUAGE_NAME));
    cx.update(|cx| {
        app.view
            .update(cx, |view, _| view.settings = Default::default());
        let reloaded =
            crate::settings::Settings::load(Some(&crate::shortcuts::Store::new(bookmarks)));
        assert_eq!(reloaded.values.ui_language, "ko");
        assert!(reloaded.values.folders_first);
        assert_eq!(reloaded.profile.favorites_import_accepted, Some(false));
    });
}
