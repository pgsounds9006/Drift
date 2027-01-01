use super::*;

#[gpui_kit::test]
fn settings_replace_navigation_without_losing_the_live_tab(cx: &mut TestAppContext) {
    let app = open(cx, &[r"\\server\shared", LOCAL]);
    let (pending, remote) = app.requests.try_recv().unwrap();
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            complete: true,
            entries: (0..100).map(|i| entry(i, &format!("{i}.txt"))).collect(),
        }))
        .unwrap();
    cx.run_until_parked();
    let original = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click(("entry-name", 0_u64), cx);
            w.scroll(
                "entry-area",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-180.))),
                cx,
            );
            w.render_frame(cx);
            let before = app.view.read(cx);
            let scroll = before.active().scroll.0.borrow().base_handle.offset();
            assert!(scroll.y < px(0.));
            let original = (before.tabs.active_tab().unwrap().clone(), scroll);
            let list = w.find("tabs").bounds();
            let folder = w.find(("tab", before.tabs.ordered()[0].id)).bounds();
            let footer = w.find("settings").bounds();
            let add = w.find("new").bounds();
            w.click("settings", cx);
            w.render_frame(cx);
            assert_eq!(w.find("toolbar-back").bounds(), add);
            for id in ["tabs", "new", "places", "entry-area", "settings"] {
                assert!(w.try_find(id).is_none(), "{id}");
            }
            assert_eq!(w.find("categories").bounds(), list);
            assert_eq!(w.find("back-to-files").bounds(), footer);
            let general = w.find("drift://settings").bounds();
            assert_eq!(general.origin, folder.origin);
            assert_eq!(general.size.height, folder.size.height);
            assert_eq!(general.right(), list.right());
            assert_eq!(w.find("drift://settings").selected(), Some(true));
            assert_eq!(
                app.view.read(cx).address.read(cx).value().as_ref(),
                "drift://settings"
            );
            w.click("drift://settings/appearance", cx);
            w.render_frame(cx);
            let uri = "drift://settings/appearance";
            assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), uri);
            assert_eq!(w.find(uri).selected(), Some(true));
            assert_eq!(w.find("drift://settings").selected(), Some(false));
            assert_eq!(w.find("drift://settings").bounds(), general);
            assert_eq!(w.find("back-to-files").bounds(), footer);
            w.hover("path", cx);
            assert!(app.view.read(cx).address.hover().is_none());
            w.click("copy", cx);
            assert_eq!(app.text.borrow().as_str(), uri);
            assert!(app.copied.borrow().is_empty());
            for key in [
                "ctrl-1",
                "ctrl-t",
                "ctrl-w",
                "ctrl-x",
                "ctrl-v",
                "shift-insert",
                "enter",
                "f5",
                "alt-up",
            ] {
                w.press(key, cx);
            }
            assert!(
                app.commands.is_empty()
                    && app.opened.is_empty()
                    && app.requests.is_empty()
                    && app.transfers.is_empty()
            );
            assert_eq!(app.view.read(cx).tabs.ordered().len(), 2);
            original
        })
        .unwrap();
    remote
        .try_send(Ok(DirectoryBatch {
            request_id: pending.request_id,
            entries: vec![entry(0, "late.txt")],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("back-to-files", cx);
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.tabs.active_tab(), Some(&original.0));
        assert_eq!(view.active().selection.single(), Some(0));
        assert_eq!(
            view.active().scroll.0.borrow().base_handle.offset(),
            original.1
        );
        assert_eq!(view.address.read(cx).value().as_ref(), LOCAL);
        assert!(matches!(
            view.tabs.ordered()[0].directory_load(),
            Some(Load::Ready(_))
        ));
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn internal_uris_never_become_folder_requests(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (_request, _pending) = app.requests.try_recv().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    let original = cx.update(|cx| app.view.read(cx).tabs.state().clone());
    let enter = |text: &str, cx: &mut TestAppContext| {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press("ctrl-l", cx);
            w.input(text, cx);
            w.press("enter", cx);
        })
        .unwrap();
    };
    let uri = "drift://settings/shortcuts";
    enter("DRIFT://settings/shortcuts/", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), uri);
        assert!(w.find("path").visible());
        assert_eq!(w.find(uri).selected(), Some(true));
    })
    .unwrap();
    enter("drift://settings/missing", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(matches!(
            app.view.read(cx).feedback.notice(),
            Some(crate::feedback::Notice::Error(_))
        ));
        w.press("escape", cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), uri);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.find("settings").visible());
        assert_eq!(app.view.read(cx).tabs.state(), &original);
        assert!(app.requests.is_empty());
        let footer = w.find("settings").bounds();
        w.press("shift-f1", cx);
        assert!(app.view.read(cx).page.is_none());
        w.press("f1", cx);
        w.render_frame(cx);
        assert_eq!(w.find(uri).selected(), Some(true));
        w.click("toolbar-back", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tabs.state(), &original);
        assert!(w.find("new").visible());
        w.press("f1", cx);
        w.press("ctrl-,", cx);
        w.render_frame(cx);
        assert_eq!(w.find("drift://settings").selected(), Some(true));
        assert_eq!(w.find("back-to-files").bounds(), footer);
        w.scroll(
            "categories",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-200.))),
            cx,
        );
        w.render_frame(cx);
        let about = w.find("drift://about").bounds();
        assert!(about.bottom() <= w.find("categories").bounds().bottom());
        assert_eq!(w.find("back-to-files").bounds(), footer);
        w.click("drift://about", cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            "drift://about"
        );
    })
    .unwrap();
    enter("reports", cx);
    // Wait for the host to resolve the relative address before checking navigation.
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert!(view.page.is_none());
        assert_eq!(view.path(), PathBuf::from(r"C:\work\reports"));
        assert_eq!(
            view.tabs
                .active_tab()
                .unwrap()
                .navigation()
                .unwrap()
                .history
                .len(),
            2
        );
        assert_eq!(app.requests.len(), 1);
        w.click("settings", cx);
        w.scroll(
            "categories",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-200.))),
            cx,
        );
        w.render_frame(cx);
        assert!(w.try_find("drift://history").is_none());
    })
    .unwrap();
    enter("drift://history", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("drift://history").is_none());
        assert!(app.view.read(cx).is_recent());
        assert!(w.find("query-bar").visible());
        assert!(w.try_find("places").is_none());
        assert_eq!(app.requests.len(), 1);
        w.press("ctrl-h", cx);
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 2);
        assert_eq!(
            app.view.read(cx).tabs.ordered()[0]
                .navigation()
                .unwrap()
                .history
                .len(),
            2
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_apply_immediately_and_reopen_independently_of_shortcuts(cx: &mut TestAppContext) {
    use crate::theme::SystemAppearance;
    use drift_core::v1::preferences::{ColorMode, TabBackdrop};
    use gpui_kit::{WindowAppearance, component::ActiveTheme, rgb};
    let dir = tempfile::tempdir().unwrap();
    let bookmarks = dir.path().join("shortcuts.pb");
    let store = crate::shortcuts::Store::new(bookmarks.clone());
    cx.update(|cx| {
        cx.set_global(SystemAppearance {
            mode: WindowAppearance::Light,
            accent: Some(rgb(0x0055a0).into()),
            transparency: true,
        })
    });
    let app = open_with_store(cx, &[LOCAL, LOCAL], Some(store));
    let picker = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click("settings", cx);
            w.click("drift://settings/appearance", cx);
            w.render_frame(cx);
            assert_eq!(app.view.read(cx).settings.strength(), 35);
            assert_eq!(
                app.view.read(cx).settings.values.color_mode(),
                ColorMode::System
            );
            w.click("mode-dark", cx);
            w.render_frame(cx);
            assert!(cx.theme().is_dark());
            assert_eq!(
                app.view.read(cx).settings.values.tab_backdrop(),
                TabBackdrop::Mica
            );
            w.click("backdrop-acrylic", cx);
            w.render_frame(cx);
            assert_eq!(
                app.view.read(cx).settings.values.tab_backdrop(),
                TabBackdrop::Acrylic
            );
            assert!(w.find("acrylic-strength").visible());
            w.click("backdrop-mica-alt", cx);
            w.render_frame(cx);
            assert_eq!(
                app.view.read(cx).settings.values.tab_backdrop(),
                TabBackdrop::MicaAlt
            );
            assert!(w.try_find("acrylic-strength").is_none());
            let picker = app.view.read(cx).settings.accent_picker().clone();
            picker.update(cx, |picker, cx| {
                assert!(picker.commit_hex("#e94280", w, cx).is_some());
            });
            picker
        })
        .unwrap();
    cx.update(|cx| assert_eq!(cx.theme().caret, rgb(0xe94280).into()));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("accent-windows", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(cx.theme().caret, rgb(0x0055a0).into()));
    cx.update_window(app.window.into(), |_, w, cx| {
        picker.update(cx, |picker, cx| {
            assert!(picker.commit_hex("#e94280", w, cx).is_some());
        });
    })
    .unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        // Join the real settings writer before pumping the deterministic
        // scheduler. The slider gesture is exercised on the in-memory host.
        app.view.update(cx, |view, cx| {
            view.change_settings(|p| p.acrylic_strength = Some(0), cx);
            view.set_design(crate::settings::design::TAB_TINT, 0, cx);
            view.set_design(crate::settings::design::HINT_SIZE, 11, cx);
            view.set_design(crate::settings::design::DRIVE_SPACE, 0, cx);
        });
        w.click("drift://settings/navigation", cx);
        w.render_frame(cx);
        let locale = app.view.read(cx).locale;
        assert_eq!(
            w.find("tab-numbers").label(),
            Some(locale.text(text::SETTINGS_TAB_NUMBERS_TOGGLE))
        );
        assert_eq!(
            w.find("close-buttons").label(),
            Some(locale.text(text::SETTINGS_CLOSE_BUTTONS))
        );
        w.click("tab-numbers", cx);
        w.click("close-buttons", cx);
        w.press("alt-left", cx);
        w.render_frame(cx);
        let first = app.view.read(cx).tabs.ordered()[0].id;
        assert!(w.find(("tab-key", first)).visible());
        assert!(w.find(("close", first)).visible());
        let expected = app.view.read(cx).settings.values.clone();
        app.view
            .update(cx, |view, _| view.settings = Default::default());
        let reloaded =
            crate::settings::Settings::load(Some(&crate::shortcuts::Store::new(bookmarks.clone())));
        assert_eq!(reloaded.values, expected);
        assert_eq!(reloaded.values.color_mode(), ColorMode::Dark);
        assert_eq!(reloaded.values.tab_backdrop(), TabBackdrop::MicaAlt);
        assert_eq!(reloaded.values.accent_color, Some(0xe94280));
        assert_eq!(reloaded.design().tab_tint, Some(0));
        assert_eq!(reloaded.design().hint_size, Some(11));
        assert_eq!(reloaded.design().drive_space, Some(false));
        assert_eq!(reloaded.strength(), 0);
        assert!(!bookmarks.exists());
    })
    .unwrap();
}

#[gpui_kit::test]
fn fixed_mode_keeps_live_accent_and_returns_to_the_latest_system_mode(cx: &mut TestAppContext) {
    use crate::theme::SystemAppearance;
    use gpui_kit::{WindowAppearance, component::ActiveTheme, rgb};
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        // English wraps the backdrop choices in this narrow window.
        app.view.update(cx, |view, cx| {
            view.locale = crate::localization::Locale::english();
            cx.notify();
        });
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/appearance", cx);
        w.click("mode-light", cx);
        w.click("backdrop-acrylic", cx);
    })
    .unwrap();
    let accent = rgb(0x0055a0).into();
    cx.update(|cx| {
        cx.set_global(SystemAppearance {
            mode: WindowAppearance::Dark,
            accent: Some(accent),
            transparency: false,
        })
    });
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(!cx.theme().is_dark());
        assert_eq!(cx.theme().caret, accent);
        let bottom = w.find("acrylic-strength").bounds().bottom();
        let edge = w.find("status-bar").bounds().top();
        if bottom > edge {
            w.scroll(
                "backdrop-acrylic",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), edge - bottom - px(8.))),
                cx,
            );
        }
        w.click("acrylic-strength", cx);
        w.click("mode-system", cx);
        w.render_frame(cx);
        assert!(cx.theme().is_dark());
    })
    .unwrap();
    cx.update(|cx| {
        cx.set_global(SystemAppearance {
            mode: WindowAppearance::Light,
            accent: Some(accent),
            transparency: true,
        })
    });
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(!cx.theme().is_dark());
        assert_eq!(app.view.read(cx).settings.values.acrylic_strength, None);
        w.click("acrylic-strength", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.values.acrylic_strength, Some(50));
        w.press("home", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(app.view.read(cx).settings.values.acrylic_strength, Some(0)));
}

#[gpui_kit::test]
fn changing_only_accent_recolors_selection_without_tinting_chrome_or_resetting_edits(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{WindowAppearance, component::ActiveTheme, rgb};
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-l", cx);
        window.input(r"C:\초안", cx);
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            crate::theme::apply(mode, Some(rgb(0x0078d4).into()), cx);
            window.render_frame(cx);
            let before = cx.theme().selection;
            let chrome = cx.theme().background;
            crate::theme::apply(mode, Some(rgb(0xb14c28).into()), cx);
            window.render_frame(cx);
            let theme = cx.theme();
            assert_eq!(theme.is_dark(), mode == WindowAppearance::Dark);
            assert_ne!(theme.selection, before);
            assert_eq!(theme.background, chrome);
            for neutral in [
                theme.background,
                theme.muted,
                theme.accent,
                theme.foreground,
                theme.button_active,
            ] {
                assert_eq!(neutral.s, 0.);
            }
            assert_eq!(
                app.view.read(cx).address.read(cx).value().as_ref(),
                r"C:\초안"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn native_backdrops_reach_only_the_tab_column_at_both_brightness_levels(cx: &mut TestAppContext) {
    use drift_core::v1::preferences::TabBackdrop::{Acrylic, Mica, MicaAlt, Solid};
    use gpui_kit::WindowAppearance;
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            for (effect, glass, strength, expected) in [
                (Acrylic, true, None, 0.35),
                (Acrylic, true, Some(0), 0.),
                (Acrylic, true, Some(80), 0.80),
                (Acrylic, true, Some(100), 1.),
                (Acrylic, false, Some(80), 0.),
                (Mica, true, Some(0), 1.),
                (MicaAlt, true, Some(0), 1.),
                (MicaAlt, false, None, 0.),
                (Solid, true, Some(80), 0.),
            ] {
                let system = crate::theme::SystemAppearance {
                    mode,
                    accent: None,
                    transparency: glass,
                };
                cx.set_global(system);
                app.view.update(cx, |view, cx| {
                    view.settings.values.tab_backdrop = effect.into();
                    view.settings.values.acrylic_strength = strength;
                    assert_eq!(
                        view.settings.effective_backdrop(system),
                        if expected == 0. { Solid } else { effect }
                    );
                    view.apply_appearance(w, cx);
                });
                w.refresh();
                w.render_frame(cx);
                let quads = w.painted_quads();
                // Any opaque ancestor would hide DWM, even when the tab
                // background itself has the requested alpha.
                let transmission = |at: gpui_kit::Point<gpui_kit::Pixels>| {
                    let point = at.scale(w.scale_factor());
                    quads
                        .iter()
                        .filter(|q| {
                            q.bounds.contains(&point) && q.content_mask.bounds.contains(&point)
                        })
                        .filter_map(|q| q.background.as_solid())
                        .map(|color| 1. - color.a)
                        .product::<f32>()
                };
                let blank = transmission(w.find("tabs").bounds().center());
                assert!((blank - expected).abs() < 0.001);
                assert_eq!(transmission(w.find("window-drag").bounds().center()), blank);
                let view = app.view.read(cx);
                let active = w.find(("tab", view.tabs.active_id())).bounds();
                let files = w
                    .find(("contents", view.active().scan_id.unwrap().0))
                    .bounds();
                for area in [
                    active,
                    files,
                    w.find("places").bounds(),
                    w.find("status-bar").bounds(),
                ] {
                    assert_eq!(transmission(area.center()), 0.);
                }
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn preview_tests_distances_across_rows_without_touching_the_live_selection(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{MouseButton, point};
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(7, "unchanged.txt")]);
    cx.run_until_parked();
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(840.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry", 7_u64), cx);
        w.click("settings", cx);
        w.click("drift://settings/files", cx);
        w.render_frame(cx);
        assert!(w.try_find("auto-file-columns").is_none());
        w.click("drag-custom", cx);
        w.render_frame(cx);
        let last = w.find(("file-name-text", 2_u64)).bounds();
        let locale = app.view.read(cx).locale;
        let expected = text::settings_sample_example(
            locale,
            32.to_string(),
            locale.text(text::SETTINGS_SAMPLE_FOLDER),
        );
        assert_eq!(w.find("sample-result").label().unwrap(), expected);
        let corner = last.bottom_right();
        let inside = corner + point(px(19.), px(25.));
        let outside = corner + point(px(24.), px(24.));
        let row = ("sample-file", 2_u64);
        for (at, expected) in [
            // The preceding, longer name is only one row (26px) away here.
            (corner + point(px(32.), px(0.)), false),
            (inside, true),
            (outside, false),
        ] {
            w.pointer_move(at, None, cx);
            w.render_frame(cx);
            assert_eq!(w.find(row).selected(), Some(expected), "{at:?}");
            assert_eq!(
                w.find(("sample-file", 1_u64)).selected(),
                Some(at.y == corner.y)
            );
        }
        // Hovering the short third row can still pick up the longer second label.
        let middle = w.find(("file-name-text", 1_u64)).bounds();
        let near = point(middle.right() - px(1.), last.center().y);
        assert!(w.find(row).bounds().contains(&near));
        w.pointer_down(near, MouseButton::Left, cx);
        w.pointer_move(outside, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        assert_eq!(w.find(("sample-file", 1_u64)).selected(), Some(true));
        assert!(!cx.has_active_drag());
        w.pointer_up(outside, MouseButton::Left, cx);
        w.render_frame(cx);
        let slider = w.find("drag-extra-width").bounds();
        w.click_at(
            "drag-extra-width",
            point(slider.size.width * 0.58, slider.size.height * 0.5),
            cx,
        );
        w.render_frame(cx);
        w.pointer_move(outside, None, cx);
        w.render_frame(cx);
        assert_eq!(w.find(row).selected(), Some(true));
        w.click("show-file-modified", cx);
        w.click("show-file-size", cx);
        w.render_frame(cx);
        let boundary = w.find("file-drag-preview").bounds().right() - px(2.);
        w.pointer_move(point(boundary, last.center().y), None, cx);
        w.render_frame(cx);
        assert_eq!(w.find(row).selected(), Some(false));
        w.click(("file-name-extra-width", 48_u32), cx);
        w.click("reset-drag", cx);
        w.render_frame(cx);
        let values = &app.view.read(cx).settings.values;
        assert_eq!(values.drag_extra_width, None);
        assert_eq!(values.file_columns.unwrap().auto_name_extra_width, Some(48));
        assert!(values.file_columns.unwrap().hide_size);
        assert!(w.try_find("drag-extra-width").is_none());
        w.click("drag-custom", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.values.drag_extra_width, Some(32));
        w.press("escape", cx);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(7));
        assert!(app.transfers.is_empty() && app.menus.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn narrow_file_settings_keep_the_same_values_and_pickup_boundaries(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, point};
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(960.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/files", cx);
        app.view.update(cx, |view, cx| {
            view.change_language("en-US", w, cx);
            view.settings.values.ui_scale = Some(125);
            cx.notify();
        });
        w.render_frame(cx);
        w.click("file-name-extra-width", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("down", cx);
        w.press("down", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        let values = &app.view.read(cx).settings.values;
        assert_eq!(values.file_columns.unwrap().auto_name_extra_width, Some(16));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("popup-menu").is_none());
        w.click("drag-custom", cx);
        w.render_frame(cx);
        let example = w
            .find("sample-result")
            .label()
            .unwrap()
            .replace(['\u{2068}', '\u{2069}'], "");
        assert!(example.contains("32 px of References"), "{example}");
        let slider = w.find("drag-extra-width").bounds();
        w.click_at(
            "drag-extra-width",
            point(px(1.), slider.size.height * 0.5),
            cx,
        );
        w.render_frame(cx);
        let name = w.find(("file-name-text", 2_u64)).bounds();
        let near = name.bottom_right() + point(px(2.), px(2.));
        let outside = name.bottom_right() + point(px(48.), px(60.));
        let row = ("sample-file", 2_u64);
        for (at, hit) in [(near, false), (name.center(), true)] {
            w.pointer_move(at, None, cx);
            w.render_frame(cx);
            assert_eq!(w.find(row).selected(), Some(hit));
        }
        w.press("end", cx);
        w.render_frame(cx);
        w.pointer_down(outside, MouseButton::Left, cx);
        w.render_frame(cx);
        // 76.8 screen px is within the 80px limit at 125% scale.
        assert_eq!(w.find(row).selected(), Some(true));
        let beyond = w.find("file-drag-preview").bounds().bottom_right() + point(px(1.), px(2.));
        w.pointer_up(beyond, MouseButton::Left, cx);
        w.render_frame(cx);
        assert_eq!(w.find(row).selected(), Some(false));
        assert!(!cx.has_active_drag() && app.transfers.is_empty());
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_window_resize(app.window.into(), size(px(1140.), px(960.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find(("file-name-extra-width", 16_u32)).selected(),
            Some(true)
        );
        assert_eq!(app.view.read(cx).settings.values.drag_extra_width, Some(64));
    })
    .unwrap();
}

#[gpui_kit::test]
fn tab_background_is_shared_but_only_display_reset_changes_it(cx: &mut TestAppContext) {
    use drift_core::v1::preferences::TabBackdrop;
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1060.), px(870.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/navigation", cx);
        w.render_frame(cx);
        w.click("backdrop-acrylic", cx);
        w.render_frame(cx);
        assert!(w.try_find("acrylic-strength").is_some());
        w.click("reset-navigation", cx);
        w.click("drift://settings/appearance", cx);
        w.render_frame(cx);
        assert_eq!(w.find("backdrop-acrylic").selected(), Some(true));
        assert_eq!(
            app.view.read(cx).settings.values.tab_backdrop(),
            TabBackdrop::Acrylic
        );
        w.click("reset-display", cx);
        w.click("drift://settings/navigation", cx);
        w.render_frame(cx);
        assert_eq!(w.find("backdrop-mica").selected(), Some(true));
        assert!(w.try_find("acrylic-strength").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn restoring_one_settings_group_preserves_other_groups_and_manual_widths(cx: &mut TestAppContext) {
    use drift_core::v1::preferences::{Design, FileColumns, TabBackdrop};
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(890.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.change_settings(
                |prefs| {
                    prefs.tab_backdrop = TabBackdrop::Acrylic.into();
                    prefs.acrylic_strength = Some(0);
                    prefs.accent_color = Some(0xe94280);
                    prefs.show_navigation_buttons = true;
                    prefs.file_columns = Some(FileColumns {
                        name_width: Some(279),
                        hide_size: true,
                        ..Default::default()
                    });
                    prefs.drag_extra_width = Some(0);
                    prefs.design = Some(Design {
                        tab_border: Some(0),
                        drive_space: Some(false),
                        ..Default::default()
                    });
                    prefs.pin_in_system_favorites = true;
                },
                cx,
            )
        });
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/files", cx);
        w.render_frame(cx);
        w.click("reset-files", cx);
        w.render_frame(cx);
        assert!(w.try_find("drag-extra-width").is_none());
        let values = &app.view.read(cx).settings.values;
        assert_eq!(values.file_columns.unwrap().name_width, Some(279));
        assert!(!values.file_columns.unwrap().hide_size);
        assert!(values.show_navigation_buttons);
        w.click("drift://settings/navigation", cx);
        w.render_frame(cx);
        w.click("reset-navigation", cx);
        w.render_frame(cx);
        let values = &app.view.read(cx).settings.values;
        assert!(!values.show_navigation_buttons);
        assert!(values.design.unwrap().drive_space.is_none());
        assert!(w.find("settings-low-space").visible());
        assert_eq!(values.acrylic_strength, Some(0));
        w.click("drift://settings/appearance", cx);
        w.render_frame(cx);
        assert!(
            app.view
                .read(cx)
                .settings
                .accent_picker()
                .read(cx)
                .value()
                .is_some()
        );
        w.click("reset-display", cx);
        w.render_frame(cx);
        let settings = &app.view.read(cx).settings;
        assert_eq!(settings.accent_picker().read(cx).value(), None);
        let values = &settings.values;
        assert_eq!(values.accent_color, None);
        assert_eq!(values.tab_backdrop(), TabBackdrop::Mica);
        assert!(w.try_find("acrylic-strength").is_none());
        assert_eq!(values.design.unwrap().tab_border, Some(0));
        assert!(values.pin_in_system_favorites);
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_page_routes_folder_selection_and_confirms_only_index_deletion(cx: &mut TestAppContext) {
    use crate::index::manager::{Edit, Service};
    let folder = PathBuf::from(LOCAL).join("project-".repeat(25));
    let commands = cx.update(|cx| Service::fixture(cx, folder));
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(890.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/index", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            "drift://settings/index"
        );
        let locale = app.view.read(cx).locale;
        let mut state = cx.global::<Service>().fixture_publication();
        for queued in [true, false] {
            state.status.locations[0].queued = queued;
            cx.global_mut::<Service>().publish(state.clone());
            w.refresh();
            w.render_frame(cx);
            assert!(w.try_find("index-summary").is_none());
            let expected = if queued {
                locale.text(text::INDEX_QUEUED).to_owned()
            } else {
                text::index_verified(locale, "42".to_owned())
            };
            assert!(
                w.find("index-details")
                    .label()
                    .unwrap()
                    .contains(&format!("\n{expected}  ·  "))
            );
        }
        assert!(commands.try_recv().is_err());
        w.click("index-common-search", cx);
        w.render_frame(cx);
        w.click("index-rule-hidden", cx);
        w.click("index-apply", cx);
        let command = commands.try_recv().unwrap();
        assert_eq!(command.expected_revision, Some(0));
        assert!(command.registration_id.is_none());
        let Some(Edit::Rules(rules)) = command.action else {
            panic!("expected a common search rule")
        };
        assert!(rules.search.as_ref().unwrap().exclude_hidden);
        assert!(rules.collection.is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("index-apply").is_none());
        assert!(w.try_find("index-collection-rules").is_none());
        w.click("index-details", cx);
        w.render_frame(cx);
        w.click("index-collection-rules", cx);
        w.render_frame(cx);
        w.click("index-cancel", cx);
        assert!(commands.try_recv().is_err());
        w.render_frame(cx);
        w.click("index-manual", cx);
        let command = commands.try_recv().unwrap();
        assert_eq!(command.expected_revision,Some(0));
        assert!(matches!(command.action, Some(Edit::Refresh(policy)) if command.registration_id == Some(vec![0;16]) && policy.watch_changes && matches!(policy.schedule,Some(crate::index::manager::Schedule::NoSchedule(_)))));
        w.click("index-sync", cx);
        let sync = commands.try_recv().unwrap();
        assert_eq!(sync.registration_id,Some(vec![0;16]));
        assert!(matches!(sync.action,Some(Edit::Sync(_))));
        w.click("index-details", cx);
        w.render_frame(cx);
        assert!(w.try_find("index-clear").is_none());
        w.click("index-storage", cx);
        w.render_frame(cx);
        w.click("index-add", cx);
    })
    .unwrap();
    cx.simulate_path_prompt_response(|opts| {
        assert!(opts.directories && !opts.files && !opts.multiple);
        Some(vec![PathBuf::from(r"D:\sample")])
    });
    cx.run_until_parked();
    let command = commands.try_recv().unwrap();
    assert_eq!(command.expected_revision, Some(0));
    assert!(
        matches!(command.action, Some(Edit::Add(path)) if path == crate::platform::encode(r"D:\sample".as_ref()))
    );
    for accept in [false, true] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click("index-clear", cx);
            w.render_frame(cx);
            let action = w.find("confirm-action").bounds();
            let cancel = w.find("confirm-cancel").bounds();
            assert!(action.right() <= cancel.left());
            assert!(w.find("confirm-detail").bounds().bottom() <= action.top());
        })
        .unwrap();
        assert!(commands.try_recv().is_err());
        if accept {
            // A different window changed the covered roots while we waited.
            cx.update(|cx| {
                let mut next = cx.global::<Service>().fixture_publication();
                next.advance_revision();
                cx.global_mut::<Service>().publish(next);
            });
        }
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            if accept {
                w.click("confirm-action", cx);
            } else {
                w.press("enter", cx);
            }
            w.render_frame(cx);
            assert!(w.try_find("confirm-action").is_none());
        })
        .unwrap();
        cx.run_until_parked();
        if accept {
            let command = commands.try_recv().unwrap();
            assert_eq!(command.expected_revision, Some(0));
            assert!(matches!(command.action, Some(Edit::Clear(_))));
        } else {
            assert!(commands.try_recv().is_err());
        }
        assert!(app.transfers.is_empty());
    }
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(860.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("index-details", cx);
        w.render_frame(cx);
        for id in [
            "index-enabled",
            "index-manual",
            "index-sync",
            "index-remove",
            "index-clear",
        ] {
            let bounds = w.find(id).bounds();
            assert!(bounds.right() <= px(540.), "{id} overflowed: {bounds:?}");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_details_keep_their_registration_and_only_clear_the_edited_layer(cx: &mut TestAppContext) {
    use crate::index::manager::{Edit, Service};
    use drift_core::v1::{IndexNameRules, IndexRules};
    let first = uuid::Uuid::nil();
    let second = uuid::Uuid::from_u128(42);
    let commands = cx.update(|cx| {
        let commands = Service::fixture(cx, PathBuf::from(r"C:\Projects"));
        let mut state = cx.global::<Service>().fixture_publication();
        state.add_location(second, PathBuf::from(r"\\archive\Projects"));
        state.configuration.registrations[0].rules = Some(IndexRules {
            collection: Some(IndexNameRules {
                exclude_folders: vec![".git".into()],
                ..Default::default()
            }),
            search: Some(IndexNameRules {
                exclude_hidden: true,
                ..Default::default()
            }),
        });
        cx.global_mut::<Service>().publish(state);
        commands
    });
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(870.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/index", cx);
        w.render_frame(cx);
        assert!(w.try_find("index-watch").is_none());
        for (id, parent) in [(first, r"C:\"), (second, r"\\archive\")] {
            let scope = gpui_kit::SharedString::from(id.to_string());
            assert_eq!(
                w.within(scope.clone()).find("index-name").label(),
                Some("Projects")
            );
            assert_eq!(w.within(scope).find("index-parent").label(), Some(parent));
        }
        w.within(gpui_kit::SharedString::from(first.to_string()))
            .click("index-sync", cx);
        let sync = commands.try_recv().unwrap();
        assert_eq!(sync.registration_id.as_deref(),Some(first.as_bytes().as_slice()));
        assert!(matches!(sync.action,Some(Edit::Sync(_))));
        w.within(gpui_kit::SharedString::from(second.to_string()))
            .click("index-enabled", cx);
        let command = commands.try_recv().unwrap();
        assert_eq!(command.expected_revision,Some(0));
        assert!(matches!(command.action, Some(Edit::Enable(false)) if command.registration_id.as_deref() == Some(second.as_bytes().as_slice())));
        assert!(app.view.read(cx).settings.index_page.expanded.is_empty());
        w.within(gpui_kit::SharedString::from(first.to_string()))
            .click("index-details", cx);
        w.render_frame(cx);
        assert!(w.find("index-watch").visible());
        w.press("space", cx);
        w.render_frame(cx);
        assert!(w.try_find("index-watch").is_none());
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.find("index-watch").visible());
        assert!(commands.try_recv().is_err());
        let mut changed = cx.global::<Service>().fixture_publication();
        changed.configuration.registrations.reverse();
        changed.configuration.paused = true;
        cx.global_mut::<Service>().publish(changed);
        w.refresh();
        w.render_frame(cx);
        w.within(gpui_kit::SharedString::from(first.to_string()))
            .click("index-sync", cx);
        assert!(commands.try_recv().is_err());
        w.click("index-search-rules", cx);
        w.render_frame(cx);
        w.click("index-reset-rules", cx);
        w.click("index-cancel", cx);
        w.render_frame(cx);
        assert!(commands.try_recv().is_err());
        w.click("index-search-rules", cx);
        w.render_frame(cx);
        w.click("index-reset-rules", cx);
        w.click("index-apply", cx);
        let command = commands.try_recv().unwrap();
        assert_eq!(command.expected_revision,Some(0));
        let Some(Edit::Rules(rules)) = command.action else {
            panic!("no location")
        };
        assert_eq!(command.registration_id.as_deref(),Some(first.as_bytes().as_slice()));
        assert!(rules.search.is_none());
        assert_eq!(rules.collection.unwrap().exclude_folders, [".git"]);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("drift://settings/files", cx);
        w.click("drift://settings/index", cx);
        w.render_frame(cx);
        assert!(w.try_find("index-watch").is_none());
        assert!(commands.try_recv().is_err());
    })
    .unwrap();
}

fn open_index_editor(cx: &mut TestAppContext, buttons: &[&'static str]) -> Fixture {
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(870.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/index", cx);
        for &button in buttons {
            w.click(button, cx);
        }
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    app
}

#[gpui_kit::test]
fn index_rule_reply_belongs_to_the_open_draft(cx: &mut TestAppContext) {
    use crate::index::manager::{Edit, Problem, Service};
    use drift_core::v1::{IndexNameRules, IndexRules};
    let commands = cx.update(|cx| Service::fixture(cx, LOCAL.into()));
    let app = open_index_editor(cx, &["index-common-search"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.input("cache", cx);
        w.press("enter", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.find("index-apply").visible());
        let original = commands.answer(Err(Problem::StaleRevision)).unwrap();
        assert_eq!(original.expected_revision, Some(0));
        assert!(commands.try_recv().is_err());
        let mut next = cx.global::<Service>().fixture_publication();
        next.advance_revision();
        next.configuration.common = Some(IndexRules {
            collection: Some(IndexNameRules {
                exclude_hidden: true,
                ..Default::default()
            }),
            search: None,
        });
        cx.global_mut::<Service>().publish(next);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("index-validation").label(),
            Some(app.view.read(cx).locale.text(text::INDEX_STALE))
        );
        w.click("index-apply", cx);
        let retry = commands.try_recv().unwrap();
        assert_eq!(retry.expected_revision, Some(1));
        let Some(Edit::Rules(rules)) = retry.action else {
            panic!("missing rules")
        };
        assert!(rules.collection.unwrap().exclude_hidden);
        assert_eq!(rules.search.unwrap().exclude_folders, ["cache"]);
        w.click("index-cancel", cx);
        w.render_frame(cx);
        w.click("index-common-collection", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("index-apply").visible());
        assert!(w.try_find("index-validation").is_none());
        w.click("index-cancel", cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_cleanup_warning_is_separate_from_a_successful_rule_save(cx: &mut TestAppContext) {
    use crate::index::manager::{Service, StorageProblem};
    let commands = cx.update(|cx| Service::fixture(cx, LOCAL.into()));
    let app = open_index_editor(cx, &["index-common-collection"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.input("cache", cx);
        w.press("enter", cx);
        let mut next = cx.global::<Service>().fixture_publication();
        next.advance_revision();
        next.storage_problem = Some(StorageProblem::Cleanup);
        commands.answer(Ok(next.configuration.revision)).unwrap();
        cx.global_mut::<Service>().publish(next);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("index-apply").is_none());
        assert_eq!(
            w.find("index-storage-error").label(),
            Some(app.view.read(cx).locale.text(text::INDEX_CLEANUP_ERROR))
        );
        let mut next = cx.global::<Service>().fixture_publication();
        next.storage_problem = None;
        cx.global_mut::<Service>().publish(next);
        w.refresh();
        w.render_frame(cx);
        assert!(w.try_find("index-storage-error").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_saving_a_draft_keeps_edits_made_while_waiting(cx: &mut TestAppContext) {
    use crate::index::manager::{Edit, Service};
    use drift_core::v1::IndexRules;
    let commands = cx.update(|cx| Service::fixture(cx, LOCAL.into()));
    let app = open_index_editor(cx, &["index-common-search"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.input("cache", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        w.click("index-reset-rules", cx);
        let first = commands.answer(Ok(1)).unwrap();
        assert_eq!(first.expected_revision, Some(0));
        assert!(matches!(
            first.action,
            Some(Edit::Rules(IndexRules {
                search: Some(_),
                ..
            }))
        ));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("index-validation").is_none());
        w.click("index-apply", cx);
        let second = commands.try_recv().unwrap();
        assert_eq!(second.expected_revision, Some(1));
        assert_eq!(second.action, Some(Edit::Rules(IndexRules::default())));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("index-apply").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_editors_validate_enter_before_committing_to_the_opened_location(cx: &mut TestAppContext) {
    use crate::index::manager::{Edit, Problem, Schedule, Service};
    let root = r"\\archive\Projects";
    let commands = cx.update(|cx| Service::fixture(cx, root.into()));
    let app = open_index_editor(cx, &["index-details", "index-daily"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("index-rule-target").label(), Some(root));
        w.input("24:00", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.find("index-time").visible());
        assert!(w.find("index-validation").visible());
        assert!(commands.try_recv().is_err());
        w.press("ctrl-a", cx);
        w.input("90", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        let command = commands.answer(Err(Problem::StaleRevision)).unwrap();
        assert_eq!(command.expected_revision, Some(0));
        assert_eq!(command.registration_id, Some(vec![0; 16]));
        assert!(matches!(command.action, Some(Edit::Refresh(policy))
            if policy.watch_changes && policy.schedule == Some(Schedule::IntervalMinutes(90))));
        assert!(commands.try_recv().is_err());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let mut next = cx.global::<Service>().fixture_publication();
        let refresh = next.configuration.registrations[0]
            .refresh
            .as_mut()
            .unwrap();
        let original = refresh.schedule.replace(Schedule::IntervalMinutes(30));
        next.advance_revision();
        cx.global_mut::<Service>().publish(next.clone());
        w.render_frame(cx);
        w.click("index-apply", cx);
        assert!(
            commands.try_recv().is_err(),
            "another window changed the schedule"
        );

        let refresh = next.configuration.registrations[0]
            .refresh
            .as_mut()
            .unwrap();
        refresh.schedule = original;
        refresh.watch_changes = false;
        next.advance_revision();
        cx.global_mut::<Service>().publish(next);
        w.render_frame(cx);
        w.click("index-apply", cx);
        let retry = commands.try_recv().unwrap();
        assert_eq!(retry.expected_revision, Some(2));
        assert!(matches!(retry.action, Some(Edit::Refresh(policy))
            if !policy.watch_changes && policy.schedule == Some(Schedule::IntervalMinutes(90))));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("index-search-rules", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.input("work/cache", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.find("index-folders").visible());
        let message = w.find("index-validation");
        let apply = w.find("index-apply").bounds();
        let locale = app.view.read(cx).locale;
        assert!(
            message
                .label()
                .unwrap()
                .contains(locale.text(text::INDEX_RULE_FOLDERS))
        );
        assert!(message.bounds().top() >= px(0.) && message.bounds().bottom() <= apply.top());
        assert!(apply.bottom() <= px(320.));
        assert!(commands.try_recv().is_err());
        w.press("ctrl-a", cx);
        w.input(".git; .vs", cx);
        w.render_frame(cx);
        assert!(w.try_find("index-validation").is_none());
        w.press("enter", cx);
        let command = commands.try_recv().unwrap();
        assert_eq!(command.expected_revision, Some(2));
        let Some(Edit::Rules(rules)) = command.action else {
            panic!("unexpected command")
        };
        assert_eq!(command.registration_id, Some(vec![0; 16]));
        assert!(rules.collection.is_none());
        assert_eq!(rules.search.unwrap().exclude_folders, [".git", ".vs"]);
        assert!(commands.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_watch_refresh_keeps_counts_without_listing_omissions(cx: &mut TestAppContext) {
    use crate::index::manager::Service;
    use drift_core::v1::IndexOmission;
    let _commands = cx.update(|cx| Service::fixture(cx, LOCAL.into()));
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/index", cx);
        let mut state = cx.global::<Service>().fixture_publication();
        state.set_omissions(
            0,
            vec![IndexOmission::Excluded, IndexOmission::AccessDenied],
        );
        let expected = text::index_verified(app.view.read(cx).locale, "42".to_owned());
        for theme in [
            gpui_kit::WindowAppearance::Light,
            gpui_kit::WindowAppearance::Dark,
        ] {
            crate::theme::apply(theme, None, cx);
            let mut bounds = None;
            for refresh in [false, true, false] {
                state.status.locations[0].refreshing = refresh;
                state.status.locations[0].queued = refresh;
                cx.global_mut::<Service>().publish(state.clone());
                w.refresh();
                w.render_frame(cx);
                assert!(w.try_find("index-summary").is_none());
                assert!(
                    w.find("index-details")
                        .label()
                        .unwrap()
                        .contains(&format!("\n{expected}  ·  "))
                );
                let row = w.find("index-details").bounds();
                assert_eq!(*bounds.get_or_insert(row), row);
                assert!(w.try_find("index-excluded").is_none());
            }
            w.click("index-details", cx);
            w.render_frame(cx);
            w.find("index-watch");
            assert!(w.try_find("index-recursive").is_none());
            assert!(w.try_find("index-excluded").is_none());
            assert!(w.try_find("folder-access-denied").is_none());
            let label = w.find("index-details").label().unwrap().to_owned();
            let locale = app.view.read(cx).locale;
            assert!(label.contains(&expected));
            assert!(!label.contains(locale.text(text::FOLDER_ACCESS_DENIED)));
            assert_eq!(cx.global::<Service>().state().omissions(0).len(), 2);
            w.click("index-details", cx);
            w.render_frame(cx);
            state.status.locations[0].watching = false;
            for enabled in [true, false] {
                state.configuration.registrations[0]
                    .refresh
                    .as_mut()
                    .unwrap()
                    .watch_changes = enabled;
                cx.global_mut::<Service>().publish(state.clone());
                w.refresh();
                w.render_frame(cx);
                let label = w.find("index-details").label().unwrap().to_owned();
                assert_eq!(label.contains(locale.text(text::INDEX_NO_WATCH)), enabled);
                assert!(label.contains(&expected));
            }
            state.configuration.registrations[0]
                .refresh
                .as_mut()
                .unwrap()
                .watch_changes = true;
            state.status.locations[0].watching = true;
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_disclosure_reveals_the_policy_once_without_following_progress(cx: &mut TestAppContext) {
    use crate::index::manager::Service;
    let _commands = cx.update(|cx| Service::fixture(cx, LOCAL.into()));
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/index", cx);
        w.render_frame(cx);
        let row = w.find("index-details").bounds();
        w.click("index-details", cx);
        w.render_frame(cx);
        w.render_frame(cx);
        let open = w.find("index-details").bounds();
        let scroll = &app.view.read(cx).settings.index_page.scroll;
        let viewport = scroll.bounds();
        assert!(
            open.top() < row.top() && open.top() >= viewport.top() - px(1.),
            "{open:?} {row:?} {viewport:?}"
        );
        assert!(w.find("index-watch").bounds().bottom() <= viewport.bottom());
        let scroll = app.view.read(cx).settings.index_page.scroll.clone();
        scroll.set_offset(gpui_kit::point(px(0.), px(-30.)));
        w.refresh();
        w.render_frame(cx);
        w.render_frame(cx);
        assert_eq!(scroll.offset().y, px(-30.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn win_e_dependency_only_gates_new_registrations_on_affected_pcs(cx: &mut TestAppContext) {
    use drift_core::v1::RegistrationState::{Off, On};
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1000.), px(790.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        for (requires_quick, quick, shortcut, blocked) in [
            (true, Off, Off, true),
            (true, On, Off, false),
            (true, Off, On, false),
            (false, Off, Off, false),
        ] {
            app.view.update(cx, |view, cx| {
                let settings = &mut view.settings;
                settings.launch_requires_quick = requires_quick;
                settings.launch_busy = false;
                settings.quick_busy = false;
                settings.launch.state = shortcut.into();
                settings.quick.state = quick.into();
                cx.notify();
            });
            w.render_frame(cx);
            assert_eq!(w.find("launch-shortcut").disabled() == Some(true), blocked);
        }
    })
    .unwrap();
}
