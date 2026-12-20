use super::*;
use crate::{settings::design::*, theme::SystemAppearance};
use drift_core::v1::preferences::{ColorMode, TabBackdrop};
use gpui_kit::{WindowAppearance, component::ActiveTheme, rgb};

#[gpui_kit::test]
fn compact_tree_keeps_the_full_path_after_one_hover_and_scales_with_rows(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "notes.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let height = w.find("place-1").bounds().size.height;
        assert!(w.try_find("place-parent").is_some());
        w.click("settings", cx);
        w.render_frame(cx);
        w.click("tree-paths", cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("place-parent").is_none());
        assert!(w.find("place-1").bounds().size.height < height);
        w.hover("place-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(550));
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("path-tooltip").label(), Some(LOCAL));
        let item = w.find(("entry", 1_u64)).bounds().size.height;
        for (button, factor) in [("scale-125", 1.25), ("scale-80", 0.8)] {
            w.click("settings", cx);
            w.render_frame(cx);
            w.click("drift://settings/appearance", cx);
            w.render_frame(cx);
            assert!(w.try_find("scale-120").is_none());
            w.click(button, cx);
            w.press("escape", cx);
            w.render_frame(cx);
            for h in [
                w.find("place-1").bounds().size.height,
                w.find(("entry", 1_u64)).bounds().size.height,
            ] {
                assert!((h - item * factor).abs() <= px(1.));
            }
            assert!((w.rem_size() - px(16.) * factor).abs() < px(0.1));
        }
    })
    .unwrap();
}

#[test]
fn invalid_design_values_fall_back_per_field_and_keep_explicit_zero() {
    let design = drift_core::v1::preferences::Design {
        tab_border: Some(0),
        input_height: Some(29),
        gauge_width: Some(u32::MAX),
        hover_ms: Some(0),
        ..Default::default()
    };
    assert_eq!(TAB_BORDER.value(&design), 0);
    assert_eq!(INPUT_HEIGHT.value(&design), 32);
    assert_eq!(GAUGE_WIDTH.value(&design), 7);
    assert_eq!(HOVER_MS.value(&design), 0);
    for &option in SECTIONS.iter().flat_map(|(_, controls)| *controls) {
        let value = option.value(&Default::default());
        assert!((option.min..=option.max).contains(&value));
        assert_eq!((value - option.min) % option.step, 0);
    }
}

#[test]
fn new_profiles_use_mica_and_saved_acrylic_still_loads() {
    use crate::{settings::Settings, shortcuts::Store};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("shortcuts.pb"));
    let fresh = Settings::load(Some(&store));
    assert_eq!(fresh.values.tab_backdrop(), TabBackdrop::Mica);
    assert_eq!(fresh.values.color_mode(), ColorMode::System);
    assert_eq!(fresh.values.accent_color, None);

    // The original protobuf encoding omits the zero-valued acrylic selection.
    std::fs::write(dir.path().join("preferences.pb"), []).unwrap();
    let existing = Settings::load(Some(&store));
    assert_eq!(existing.values.tab_backdrop(), TabBackdrop::Acrylic);
}

#[gpui_kit::test]
fn design_limits_keep_hit_targets_and_text_lines_intact(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\gpy\pg", LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        for high in [true, false] {
            app.view.update(cx, |view, cx| {
                for &spec in SECTIONS.iter().flat_map(|(_, controls)| *controls) {
                    view.set_design(spec, if high { spec.max } else { spec.min }, cx);
                }
            });
            w.render_frame(cx);
            let id = app.view.read(cx).session.active_tab_id;
            let tab = w.find(("tab", id)).bounds();
            assert_eq!(tab.size.height, px(38.));
            let name = w.find(("tab-title", id)).bounds();
            let hint = w.find(("tab-parent", id)).bounds();
            assert_eq!(name.size.height, px(18.));
            assert_eq!(hint.size.height, px(16.));
            assert_eq!(name.bottom() - hint.top(), px(if high { 2. } else { 0. }));
            let bar = w.find("path-bar").bounds();
            let title = w.find("title-bar").bounds();
            assert_eq!(bar.size.height, px(if high { 36. } else { 28. }));
            assert_eq!(bar.center().y, title.center().y);
            assert_eq!(title.bottom(), w.find("tabs").bounds().top());
            assert_eq!(w.find("tabs-divider").bounds().size.width, px(9.));
            assert_eq!(w.find("tree-divider").bounds().size.width, px(9.));
            assert!(w.find("new").bounds().right() < w.find("new-search").bounds().left());
            w.hover("tabs-divider", cx);
            w.render_frame(cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn tab_tint_tracks_windows_without_changing_acrylic_or_the_workspace(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        for (mode, accent, acrylic) in [
            (WindowAppearance::Light, Some(rgb(0x0066dd).into()), true),
            (WindowAppearance::Dark, Some(rgb(0xefa021).into()), false),
            (WindowAppearance::Dark, None, true),
        ] {
            cx.set_global(SystemAppearance {
                mode,
                accent,
                transparency: acrylic,
            });
            app.view.update(cx, |view, cx| {
                view.settings.values.tab_backdrop = TabBackdrop::Acrylic.into();
                view.apply_appearance(w, cx);
            });
            for amount in [6, 0, 20] {
                app.view
                    .update(cx, |view, cx| view.set_design(TAB_TINT, amount, cx));
                w.render_frame(cx);
                let theme = cx.theme();
                let base = accent.map_or(theme.tab_bar, |c| {
                    theme.tab_bar.blend(c.opacity(amount as f32 / 100.))
                });
                let expected = if acrylic { base.opacity(0.65) } else { base };
                let blank = w
                    .find("tab-blank")
                    .bounds()
                    .center()
                    .scale(w.scale_factor());
                let paper = w.find("places").bounds().center().scale(w.scale_factor());
                let quads = w.painted_quads();
                assert!(quads.iter().any(
                    |q| q.bounds.contains(&blank) && q.background.as_solid() == Some(expected)
                ));
                assert!(quads.iter().any(|q| q.bounds.contains(&paper)
                    && q.background.as_solid() == Some(theme.background)));
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn design_controls_preview_persist_and_reset_only_visual_overrides(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(890.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/appearance", cx);
        w.render_frame(cx);
        let defaults = app.view.read(cx).settings.design();
        assert_eq!(TAB_BORDER.value(&defaults), 15);
        assert_eq!(TAB_TINT.value(&defaults), 5);
        w.click("settings-tab-tint", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(
            app.view.read(cx).settings.values.design.unwrap().tab_tint,
            Some(10)
        );
        w.click("settings-rows", cx);
        w.render_frame(cx);
        w.click(("settings-hint-size", 11_usize), cx);
        w.click(("settings-hint-overlap", 0_usize), cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.design().hint_size, Some(11));
        assert_eq!(app.view.read(cx).settings.design().hint_overlap, Some(0));
        w.click("settings-drives", cx);
        w.render_frame(cx);
        assert!(w.find("drive-space").visible());
        w.click("settings-drive-space", cx);
        w.render_frame(cx);
        assert!(w.try_find("drive-space").is_none());
        w.click("settings-fields", cx);
        w.render_frame(cx);
        let slider = w.find("settings-input-height").bounds().size;
        w.click_at(
            "settings-input-height",
            gpui_kit::point(slider.width - px(3.), slider.height * 0.5),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("path-bar").bounds().size.height, px(36.));
        assert_eq!(w.find("title-bar").bounds().size.height, px(52.));
        w.click("settings-dividers", cx);
        w.render_frame(cx);
        w.click(("settings-active-width", 3_usize), cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.design().active_width, Some(3));
        app.view.update(cx, |view, cx| {
            view.change_settings(
                |pref| {
                    pref.acrylic_strength = Some(15);
                    pref.always_show_close_buttons = true;
                },
                cx,
            )
        });
        w.click("reset-design", cx);
        w.render_frame(cx);
        let settings = &app.view.read(cx).settings;
        assert_eq!(settings.values.design, None);
        assert_eq!(settings.strength(), 15);
        assert!(settings.values.always_show_close_buttons);
        assert_eq!(w.find("path-bar").bounds().size.height, px(32.));
        w.click("back-to-files", cx);
        w.render_frame(cx);
        assert_eq!(w.find("tabs").bounds().top(), px(48.));
    })
    .unwrap();
}
