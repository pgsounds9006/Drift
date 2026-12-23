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
        w.click("reset-display", cx);
        w.render_frame(cx);
        let values = &app.view.read(cx).settings.values;
        assert_eq!(values.tab_backdrop(), TabBackdrop::Mica);
        assert!(w.try_find("acrylic-strength").is_none());
        assert_eq!(values.design.unwrap().tab_border, Some(0));
        assert!(values.pin_in_system_favorites);
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_page_routes_folder_selection_and_confirms_only_index_deletion(cx: &mut TestAppContext) {
    use crate::index::manager::{Command, Service};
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
        assert!(commands.try_recv().is_err());
        w.click("index-manual", cx);
        assert!(matches!(commands.try_recv(), Ok(Command::Schedule(key, crate::index::manager::Schedule::Manual)) if key.is_nil()));
        w.click("index-sync", cx);
        assert!(matches!(commands.try_recv(),Ok(Command::Sync(key)) if key.is_nil()));
        w.click("index-add", cx);
    })
    .unwrap();
    cx.simulate_path_prompt_response(|opts| {
        assert!(opts.directories && !opts.files && !opts.multiple);
        Some(vec![PathBuf::from(r"D:\sample")])
    });
    cx.run_until_parked();
    assert!(
        matches!(commands.try_recv(),Ok(Command::Add(path)) if path == std::path::Path::new(r"D:\sample"))
    );
    for accept in [false, true] {
        let answer = cx
            .update_window(app.window.into(), |_, w, cx| {
                w.render_frame(cx);
                w.click("index-clear", cx);
                app.view.read(cx).locale.text(if accept {
                    text::INDEX_CLEAR
                } else {
                    text::FILE_CANCEL
                })
            })
            .unwrap();
        assert!(cx.has_pending_prompt() && commands.try_recv().is_err());
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        assert_eq!(matches!(commands.try_recv(), Ok(Command::Clear)), accept);
        assert!(app.transfers.is_empty());
    }
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(860.)));
    cx.update_window(app.window.into(), |_, w, cx| {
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
