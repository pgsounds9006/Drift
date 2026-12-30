use super::*;
use crate::{settings::design::*, theme::SystemAppearance};
use drift_core::v1::preferences::{ColorMode, TabBackdrop};
use gpui_kit::{WindowAppearance, component::ActiveTheme, rgb};

#[gpui_kit::test]
fn expanded_index_settings_start_with_an_inset_rule_and_have_no_closing_rule(
    cx: &mut TestAppContext,
) {
    use crate::index::manager::Service;
    let _commands = cx.update(|cx| Service::fixture(cx, LOCAL.into()));
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(1080.), px(900.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/index", cx);
        w.click("index-details", cx);
        w.render_frame(cx);
        let scale = w.scale_factor();
        let header = w.find("index-details").bounds().scale(scale);
        let quads = w.painted_quads();
        for id in [
            "index-watch",
            "index-retain",
            "index-collection-rules",
            "index-search-rules",
            "index-common-collection",
            "index-common-search",
        ] {
            let point = w.find(id).bounds().center().scale(scale);
            // GPUI paints straight borders as solid fills clipped to each edge.
            let mut rules = quads.iter().filter(|q| {
                q.bounds.contains(&point)
                    && q.bounds.top() >= header.bottom()
                    && q.bounds.size.width > header.size.width * 0.75
                    && q.background.as_solid() == Some(cx.theme().border)
            });
            let row = rules
                .next()
                .unwrap_or_else(|| panic!("missing leading rule on {id}"));
            assert_eq!(row.content_mask.bounds.top(), row.bounds.top(), "{id}");
            assert_eq!(
                row.content_mask.bounds.size.height,
                px(1.).scale(scale),
                "{id}"
            );
            assert!(rules.next().is_none(), "extra divider on {id}");
            if id == "index-watch" {
                assert!(row.bounds.left() > header.left());
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn checkboxes_keep_their_edge_and_switches_distinguish_on_from_off(cx: &mut TestAppContext) {
    use crate::theme::tokens::{ControlColors, ICON_SIZE, SWITCH_KNOB_OFF, SWITCH_KNOB_ON};
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        cx.set_reduce_motion(true);
        w.render_frame(cx);
        w.click("settings", cx);
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            crate::theme::apply(mode, Some(rgb(0xe94280).into()), cx);
            let colors = ControlColors::new(mode == WindowAppearance::Dark);
            w.click("drift://settings/context-menu", cx);
            let command = "menu-command:file-copy";
            for _ in 0..2 {
                w.hover("categories", cx);
                w.render_frame(cx);
                let row = w.find(command);
                let checked = row.checked().unwrap();
                let bounds = row.bounds().scale(w.scale_factor());
                let quads = w.painted_quads();
                let edge = quads
                    .iter()
                    .find(|q| {
                        bounds.contains(&q.bounds.center())
                            && q.bounds.size.width == ICON_SIZE.scale(w.scale_factor())
                            && q.border_color == colors.check_border
                            && q.border_widths.top.0 > 0.
                    })
                    .expect("checkbox must keep its neutral outline");
                // GPUI paints the border and fill as separate quads.
                assert!(!quads.iter().any(|q| q.bounds == edge.bounds
                    && q.background.as_solid().is_some_and(|color| color.a > 0.)));
                w.click(command, cx);
                w.render_frame(cx);
                assert_eq!(w.find(command).checked(), Some(!checked));
            }
            w.click("drift://settings/navigation", cx);
            let id = "tab-numbers";
            for _ in 0..2 {
                w.hover("categories", cx);
                w.render_frame(cx);
                let switch = w.find(id);
                let checked = switch.checked().unwrap();
                let bounds = switch.bounds().scale(w.scale_factor());
                let (fill, diameter) = if checked {
                    (colors.knob, SWITCH_KNOB_ON)
                } else {
                    (colors.off, SWITCH_KNOB_OFF)
                };
                let quads = w.painted_quads();
                let border = if checked { colors.on } else { colors.off };
                assert!(
                    quads
                        .iter()
                        .any(|q| q.bounds == bounds && q.border_color == border)
                );
                assert_eq!(
                    quads
                        .iter()
                        .any(|q| q.bounds == bounds && q.background.as_solid() == Some(colors.on)),
                    checked
                );
                assert!(quads.iter().any(|q| bounds.contains(&q.bounds.center())
                    && q.bounds.size.width == diameter.scale(w.scale_factor())
                    && q.background.as_solid() == Some(fill)
                    && (q.bounds.center().x > bounds.center().x) == checked));
                w.click(id, cx);
                w.render_frame(cx);
                assert_eq!(w.find(id).checked(), Some(!checked));
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn accent_field_fits_localized_label_and_color_at_every_scale(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(560.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/appearance", cx);
        for lang in ["ko-KR", "en-US"] {
            app.view
                .update(cx, |view, cx| view.change_language(lang, w, cx));
            for scale in crate::settings::SCALES {
                app.view.update(cx, |view, cx| {
                    view.settings.values.ui_scale = Some(scale);
                    cx.notify();
                });
                w.render_frame(cx);
                let label = app.view.read(cx).locale.text(text::SETTINGS_CHOOSE_COLOR);
                let field = w.find("accent-field").bounds();
                assert!(
                    field.right() <= px(540.)
                        && field.left() >= w.find("drift://settings/appearance").bounds().right()
                );
                // Small ColorSelect has fixed 8px padding and a 1px border
                // on each side, a swatch, a caret and two half-rem gaps.
                let available = field.size.width - px(18.) - w.rem_size() * 2.875;
                for caption in [label, "#0088FF"] {
                    let mut style = w.text_style();
                    style.font_family = crate::theme::tokens::FONT_FAMILY.into();
                    let run = style.to_run(caption.len());
                    let width = w
                        .text_system()
                        .shape_line(caption.into(), w.rem_size() * 0.875, &[run], None)
                        .width;
                    assert!(
                        available >= width,
                        "{lang} {scale}% {caption} needs {width:?} in {field:?}"
                    );
                }
            }
        }
    })
    .unwrap();
}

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
        w.click("drift://settings/navigation", cx);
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
        header_rule: Some(true),
        drive_space: Some(false),
        hint_opacity: Some(85),
        gauge_angle: Some(20),
        low_space: Some(17),
        ..Default::default()
    };
    let resolved = Resolved::new(&design);
    assert_eq!(resolved.tab_border, 0.);
    assert_eq!(resolved.input_height, px(32.));
    assert_eq!(resolved.gauge_width, px(7.));
    assert!(resolved.hover_duration.is_zero());
    assert!(resolved.header_rule && !resolved.drive_space);
    assert_eq!(resolved.hint_opacity, 0.85);
    assert_eq!(resolved.gauge_angle_radians, 20_f32.to_radians());
    assert_eq!(resolved.low_space_percent, 17);
    for option in options() {
        let value = option.value(&Default::default());
        assert!(option.values().any(|choice| choice == value));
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
                for spec in options() {
                    let mut values = spec.values();
                    let value = if high { values.last() } else { values.next() };
                    view.set_design(spec, value.unwrap(), cx);
                }
            });
            w.render_frame(cx);
            let id = app.view.read(cx).tabs.active_id();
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
fn design_sections_share_edges_at_minimum_window_width(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(890.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("settings", cx);
        w.click("drift://settings/appearance", cx);
        w.render_frame(cx);
        w.click("toggle-design", cx);
        for lang in ["ko-KR", "en-US"] {
            app.view.update(cx, |view, cx| {
                view.change_language(lang, w, cx);
                view.settings.values.ui_scale = Some(125);
                cx.notify();
            });
            w.render_frame(cx);
            let mut previous = None;
            for &(label, _) in crate::settings::design::SECTIONS {
                let bounds = w.find(label.id()).bounds();
                if let Some(right) = previous {
                    assert_eq!(bounds.left(), right);
                }
                assert!(
                    bounds.right() <= w.viewport_size().width,
                    "{lang}: {bounds:?}"
                );
                previous = Some(bounds.right());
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
        let defaults = app.view.read(cx).settings.resolved_design();
        assert_eq!(defaults.tab_border, 0.15);
        assert_eq!(defaults.tab_tint, 0.05);
        assert!(w.try_find("settings-tab-tint").is_none());
        w.click("toggle-design", cx);
        w.render_frame(cx);
        let section = w.find("settings-tab-area");
        assert_eq!(section.selected(), Some(true));
        let bounds = section.bounds();
        assert_eq!(bounds.right(), w.find("settings-rows").bounds().left());
        assert!(w.find("toggle-design").bounds().bottom() < bounds.top());
        let painted = bounds.scale(w.scale_factor());
        assert!(
            w.painted_quads().iter().any(|quad| {
                quad.bounds == painted
                    && quad.border_widths.top.0 > 0.
                    && quad.border_widths.left.0 > 0.
                    && quad.border_widths.right.0 > 0.
                    && quad.border_widths.bottom.0 > 0.
            }),
            "design section button has no border"
        );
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
        let caption = text::settings_pixels(app.view.read(cx).locale, "11".to_owned());
        assert_eq!(
            w.find(("settings-hint-size", 11_usize)).label(),
            Some(caption.as_str())
        );
        w.click(("settings-hint-size", 11_usize), cx);
        w.click(("settings-hint-overlap", 0_usize), cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.design().hint_size, Some(11));
        assert_eq!(app.view.read(cx).settings.design().hint_overlap, Some(0));
        w.click(("settings-hint-size", 10_usize), cx);
        w.render_frame(cx);
        let design = app.view.read(cx).settings.design();
        assert_eq!(design.hint_size, None);
        assert_eq!(design.hint_overlap, Some(0));
        w.click("settings-drives", cx);
        w.render_frame(cx);
        assert!(w.find("drive-space").visible());
        w.click("drift://settings/navigation", cx);
        w.render_frame(cx);
        w.click("settings-header-rule", cx);
        let size = w.find("settings-low-space").bounds().size;
        w.click_at(
            "settings-low-space",
            gpui_kit::point(size.width - px(2.), size.height * 0.5),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).settings.design().low_space, Some(20));
        w.click("settings-drive-space", cx);
        w.render_frame(cx);
        assert!(w.try_find("settings-low-space").is_none());
        w.click("drift://settings/appearance", cx);
        w.render_frame(cx);
        assert!(w.try_find("drive-space").is_none());
        assert!(w.try_find("settings-gauge-width").is_none());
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
        let saved = settings.design();
        assert_eq!(saved.tab_tint, None);
        assert_eq!(saved.active_width, None);
        assert_eq!(saved.drive_space, Some(false));
        assert_eq!(saved.header_rule, Some(true));
        assert_eq!(saved.low_space, Some(20));
        assert_eq!(settings.strength(), 15);
        assert!(settings.values.always_show_close_buttons);
        assert_eq!(w.find("path-bar").bounds().size.height, px(32.));
        w.click("back-to-files", cx);
        w.render_frame(cx);
        assert_eq!(w.find("tabs").bounds().top(), px(48.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_actions_share_pointer_feedback_and_keep_their_hit_area(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let height = w.find(("tab", 1_u64)).bounds().size.height;
        for id in ["settings", "drift://settings/appearance", "back-to-files"] {
            let row = w.find(id).bounds();
            assert_eq!(row.size.height, height);
            let at = row.center();
            let fill = |w: &gpui_kit::Window, color| {
                let point = at.scale(w.scale_factor());
                w.painted_quads().iter().any(|q| {
                    q.bounds.contains(&point)
                        && q.content_mask.bounds.contains(&point)
                        && q.background.as_solid() == Some(color)
                        && q.bounds.bottom() == (row.bottom() - px(2.)).scale(w.scale_factor())
                        && q.bounds.right() == (row.right() - px(6.)).scale(w.scale_factor())
                })
            };
            w.hover(id, cx);
            w.render_frame(cx);
            assert!(fill(w, cx.theme().button_hover), "hover {id}");
            // The renderer can split the rounded corners from the rectangular centre.
            assert!(w.painted_quads().iter().any(|q| {
                q.background.as_solid() == Some(cx.theme().button_hover)
                    && q.bounds.contains(&at.scale(w.scale_factor()))
                    && q.corner_radii.top_right == px(6.).scale(w.scale_factor())
            }));
            w.pointer_down(at, MouseButton::Left, cx);
            w.render_frame(cx);
            assert!(fill(w, cx.theme().button_active), "press {id}");
            assert!(!fill(w, cx.theme().button_hover), "stacked hover {id}");
            assert_eq!(w.find(id).bounds(), row);
            w.pointer_up(at, MouseButton::Left, cx);
            w.render_frame(cx);
            if id.starts_with("drift:") {
                assert_eq!(w.find(id).selected(), Some(true));
                assert!(!fill(w, cx.theme().button_hover));
            }
        }
        assert!(app.view.read(cx).page.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn opposite_edges_keep_window_controls_and_status_during_resize(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    for dpi in [1., 1.25, 1.5] {
        cx.simulate_window_scale_factor_change(app.window.into(), dpi);
        for (width, height) in [
            (1080., 680.),
            (575., 680.),
            (575., 325.),
            (980., 620.),
            (540., 320.),
        ] {
            cx.simulate_window_resize(app.window.into(), size(px(width), px(height)));
            cx.update_window(app.window.into(), |_, w, cx| {
                w.render_frame(cx);
                let controls = w.find("window-controls").bounds();
                let status = w.find("status-bar").bounds();
                let viewport = w.viewport_size();
                assert!(controls.size.width > px(0.) && status.size.height > px(0.));
                assert!((controls.right() - viewport.width).abs() * dpi <= px(1.001));
                assert!((status.bottom() - viewport.height).abs() * dpi <= px(1.001));
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn title_groups_share_the_inset_with_or_without_navigation(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    for (dpi, zoom, inset) in [(1., 100, 10), (1.25, 90, 6), (1.5, 125, 16)] {
        cx.simulate_window_scale_factor_change(app.window.into(), dpi);
        cx.update_window(app.window.into(), |_, w, cx| {
            for enabled in [false, true] {
                app.view.update(cx, |view, cx| {
                    view.settings.values.show_navigation_buttons = enabled;
                    view.settings.values.ui_scale = Some(zoom);
                    view.set_design(TITLE_INSET, inset, cx);
                    cx.notify();
                });
                w.render_frame(cx);
                let edge = w.find("window-drag").bounds().right();
                let field = w.find("path-bar").bounds();
                let gap = px(inset as f32 * zoom as f32 / 100.);
                let check = |actual: gpui_kit::Pixels| {
                    assert!(
                        (actual - gap).abs() * dpi <= px(1.001),
                        "expected {gap:?}, got {actual:?}"
                    );
                };
                if enabled {
                    let back = w.find("history-back").bounds();
                    let forward = w.find("history-forward").bounds();
                    check(back.left() - edge);
                    check(field.left() - forward.right());
                    assert!((back.center().y - field.center().y).abs() * dpi <= px(1.001));
                } else {
                    check(field.left() - edge);
                }
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn update_title_requires_an_offer_and_install_requires_a_staged_file(cx: &mut TestAppContext) {
    use crate::settings::update::{State, Updates};
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("update-available").is_none());
        Updates::preview(
            drift_update::Changelog {
                latest: drift_core::v1::VersionNotes {
                    version: "1.10.0".into(),
                    notes: vec![drift_core::v1::ReleaseNotes {
                        language: "en".into(),
                        features: vec!["New folder".into()],
                        ..Default::default()
                    }],
                },
                earlier: vec![drift_core::v1::VersionNotes {
                    version: "1.9.0".into(),
                    notes: vec![drift_core::v1::ReleaseNotes {
                        language: "en".into(),
                        fixes: vec!["Earlier fix".into()],
                        ..Default::default()
                    }],
                }],
            },
            cx,
        );
        w.render_frame(cx);
        w.click("update-available", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            "drift://about"
        );
        assert!(
            w.find("update-version-1.10.0").bounds().top()
                < w.find("update-version-1.9.0").bounds().top()
        );
        w.click("install-update", cx);
        w.render_frame(cx);
        assert!(matches!(cx.global::<Updates>().state, State::Message(_)));
        assert!(w.try_find("update-available").is_none());
        assert!(w.find("check-update").visible());
    })
    .unwrap();
}
