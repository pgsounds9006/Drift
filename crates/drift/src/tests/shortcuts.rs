use super::*;

fn choose(
    app: &Fixture,
    message: crate::localization::Message,
    w: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    w.render_frame(cx);
    let origin = w.find("popup-menu").bounds().origin;
    let at = w
        .within("popup-menu")
        .find_by_label(app.view.read(cx).locale.text(message))
        .bounds()
        .center();
    w.click_at("popup-menu", at - origin, cx);
    w.render_frame(cx);
}

fn name_group(app: &Fixture, name: &str, cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.find("location-name");
        let input = app
            .view
            .read(cx)
            .tree
            .group_edit
            .as_ref()
            .unwrap()
            .input
            .clone();
        assert!(input.read(cx).focus_handle(cx).is_focused(w));
        w.input(name, cx);
        assert_eq!(input.read(cx).value().as_ref(), name);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("location-name").is_none());
    })
    .unwrap();
}

fn order(app: &Fixture, cx: &gpui_kit::App) -> Vec<(u64, u64)> {
    app.view
        .read(cx)
        .tree
        .shortcut_state()
        .entries
        .iter()
        .map(|s| (s.id, s.parent))
        .collect()
}

#[gpui_kit::test]
fn sections_keep_folder_geometry_and_groups_have_their_own_shortcut_level(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let before = cx
        .update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |view, cx| {
                for (i, path) in [r"C:\A", r"C:\B", r"C:\C", r"C:\D"].into_iter().enumerate() {
                    view.put_shortcut(path.as_ref(), i, cx);
                }
            });
            w.render_frame(cx);
            let before = ["place-2", "place-3", "place-4", "place-5"].map(|id| w.find(id).bounds());
            let ctrl = Modifiers {
                control: true,
                ..Default::default()
            };
            let shift = Modifiers {
                shift: true,
                ..Default::default()
            };
            w.click_with_options("place-2", ClickOptions::new().with_modifiers(ctrl), cx);
            w.click_with_options("place-4", ClickOptions::new().with_modifiers(shift), cx);
            assert_eq!(app.view.read(cx).tree.members_for(2), [1, 2, 3]);
            w.right_click("place-3", cx);
            choose(&app, text::WRAP_SECTION, w, cx);
            before
        })
        .unwrap();
    name_group(&app, "설계", cx);
    let bar = ("section-bar", 5_u64);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(app.menus.is_empty());
        assert_eq!(w.find(bar).label(), Some("설계"));
        assert_eq!(w.find(bar).expanded(), Some(true));
        assert!(w.try_find(("location-group", 5_u64)).is_none());
        assert_eq!(
            before,
            ["place-2", "place-3", "place-4", "place-5"].map(|id| w.find(id).bounds())
        );
        assert!(w.find(bar).bounds().bottom() <= before[3].top());
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        w.click(bar, cx);
        w.render_frame(cx);
        assert!(w.try_find("place-2").is_none());
        assert_eq!(w.find(("location-group", 5_u64)).label(), Some("설계"));
        w.click(("location-group", 5_u64), cx);
        w.render_frame(cx);
        assert!(w.try_find("place-2").is_some());
        w.right_click("place-3", cx);
        choose(&app, text::WRAP_GROUP, w, cx);
    })
    .unwrap();
    name_group(&app, "도면", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert!(w.find("place-3").bounds().left() > before[1].left());
        assert_eq!(
            w.find("place-3").bounds().size.height,
            before[1].size.height
        );
        w.click(("location-group", 6_u64), cx);
        w.render_frame(cx);
        assert!(w.try_find("place-3").is_none());
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        w.change_modifiers(alt, cx);
        assert_eq!(w.within(bar).find("location-key").label(), Some("1"));
        assert_eq!(w.within("toggle-5").find("location-key").label(), Some("2"));
        assert!(w.within("toggle-2").try_find("location-key").is_none());
        w.press("alt-1", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tree.number_parent, 5);
        assert_eq!(
            w.within(("location-group", 6_u64))
                .find("location-key")
                .label(),
            Some("2")
        );
        w.press("alt-2", cx);
        w.render_frame(cx);
        assert_eq!(w.within("toggle-3").find("location-key").label(), Some("1"));
        assert!(app.requests.is_empty());
        w.press("escape", cx);
        assert_eq!(app.view.read(cx).tree.number_parent, 0);
        w.render_frame(cx);
        assert!(w.try_find("location-key").is_none());
        w.change_modifiers(Default::default(), cx);
        w.change_modifiers(alt, cx);
        w.press("alt-1", cx);
        assert_eq!(app.view.read(cx).tree.number_parent, 5);
        w.change_modifiers(Default::default(), cx);
        assert_eq!(app.view.read(cx).tree.number_parent, 0);
        w.change_modifiers(alt, cx);
        for key in ["alt-1", "alt-2", "alt-1"] {
            w.press(key, cx);
        }
        w.change_modifiers(Default::default(), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\B"));
        assert!(app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn releasing_alt_before_the_next_frame_ends_location_navigation(cx: &mut TestAppContext) {
    use gpui_kit::{KeyDownEvent, Keystroke, ModifiersChangedEvent};
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(r"D:\Plans".as_ref(), 0, cx);
            view.create_group(0, false, vec![1], w, cx);
        });
        w.press("escape", cx);
        let keystroke = Keystroke::parse("alt-1").unwrap();
        // Send all three events against the same rendered frame.
        w.dispatch_event(
            ModifiersChangedEvent {
                modifiers: keystroke.modifiers,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        w.dispatch_event(
            KeyDownEvent {
                keystroke,
                is_held: false,
                prefer_character_input: false,
            }
            .to_platform_input(),
            cx,
        );
        assert_eq!(app.view.read(cx).tree.number_parent, 2);
        w.dispatch_event(ModifiersChangedEvent::default().to_platform_input(), cx);
        assert_eq!(app.view.read(cx).tree.number_parent, 0);
        w.press("alt-1", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_click_extends_the_current_row_and_wraps_only_siblings(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let ctrl = ClickOptions::new().with_modifiers(Modifiers {
        control: true,
        ..Default::default()
    });
    let group = ("location-group", 4_u64);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            for (i, path) in [r"D:\First", r"D:\Skip", r"D:\Last"]
                .into_iter()
                .enumerate()
            {
                view.put_shortcut(path.as_ref(), i, cx);
            }
        });
        w.render_frame(cx);
        w.click("place-2", cx);
        w.click_with_options("place-4", ctrl, cx);
        assert_eq!(app.view.read(cx).tree.members_for(3), [1, 3]);
        w.click_with_options("place-4", ctrl, cx);
        assert!(!app.view.read(cx).tree.marked(3));
        assert!(app.view.read(cx).tree.marked(1));
        w.click_with_options("place-4", ctrl, cx);
        w.right_click("place-2", cx);
        choose(&app, text::WRAP_GROUP, w, cx);
    })
    .unwrap();
    name_group(&app, "Projects", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(order(&app, cx), [(4, 0), (1, 4), (3, 4), (2, 0)]);
        w.click_with_options("place-2", ctrl, cx);
        w.click_with_options("place-3", ctrl, cx);
        assert_eq!(app.view.read(cx).tree.members_for(2), [2]);
        assert!(!app.view.read(cx).tree.marked(1));
        w.press("escape", cx);
        assert!(!app.view.read(cx).tree.has_marks());
        w.right_click(group, cx);
        choose(&app, text::WRAP_SECTION, w, cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert_eq!(order(&app, cx), [(5, 0), (4, 5), (1, 4), (3, 4), (2, 0)]);
        w.right_click(group, cx);
        choose(&app, text::REMOVE_GROUP, w, cx);
        assert_eq!(order(&app, cx), [(5, 0), (1, 5), (3, 5), (2, 0)]);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"D:\First"));
        assert!(app.menus.is_empty() && app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dismissing_a_location_menu_keeps_file_commands_off_the_listing(cx: &mut TestAppContext) {
    use gpui_kit::{Focusable, Modifiers};
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "drawing.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            for i in 0..2 {
                view.put_shortcut(r"D:\Shared".as_ref(), i, cx);
            }
        });
        w.render_frame(cx);
        w.click(("entry-name", 1_u64), cx);
        let ctrl = ClickOptions::new().with_modifiers(Modifiers {
            control: true,
            ..Default::default()
        });
        for row in ["place-2", "place-3"] {
            w.click_with_options(row, ctrl, cx);
        }
        w.right_click("place-2", cx);
        w.render_frame(cx);
        w.find("popup-menu");
        assert!(app.menus.is_empty());
        w.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert!(view.menu_session.is_none());
        assert_eq!(view.tree.members_for(1), [1, 2]);
        assert_eq!(view.active().selection.single(), Some(1));
        assert!(view.tree.state.read(cx).focus_handle(cx).is_focused(w));
        w.press("delete", cx);
        w.press("escape", cx);
        assert!(!app.view.read(cx).tree.has_marks());
        w.click_with_options(
            "place-2",
            ClickOptions::new().with_modifiers(Modifiers {
                control: true,
                ..Default::default()
            }),
            cx,
        );
        assert!(app.view.read(cx).tree.has_marks());
        w.press("ctrl-l", cx);
        w.render_frame(cx);
        assert!(!app.view.read(cx).tree.has_marks());
        w.right_click("place-3", cx);
        w.render_frame(cx);
        w.press("escape", cx);
    })
    .unwrap();
    keys(&app, cx, &["delete", "f2"]);
    assert!(app.transfers.is_empty());
    assert_eq!(selected(&app, cx), [1]);
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert!(view.rename.edit().is_none());
        assert_eq!(view.tree.state.read(cx).selected_item().unwrap().id, "3");
    });
}

#[gpui_kit::test]
fn section_number_tracks_the_viewport_and_groups_stay_accessible_when_scrolled(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{Modifiers, ScrollDelta, point};
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(660.), px(340.)));
    cx.simulate_window_scale_factor_change(app.window.into(), 1.25);
    let members: Vec<_> = (1..=22).collect();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            for i in 0..23 {
                view.put_shortcut(PathBuf::from(format!(r"D:\Plan{i}")).as_path(), i, cx);
            }
            view.create_group(0, true, members.clone(), w, cx);
        });
        w.press("escape", cx);
        app.view
            .update(cx, |view, cx| view.create_group(24, false, members, w, cx));
        w.press("escape", cx);
        w.render_frame(cx);
        let bar = ("section-bar", 24_u64);
        let header = ("location-group", 25_u64);
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        w.scroll("places", ScrollDelta::Pixels(point(px(0.), px(-430.))), cx);
        w.change_modifiers(alt, cx);
        w.render_frame(cx);
        let span = w.find(bar).bounds();
        let badge = w.within(bar).find("location-key");
        assert_eq!(badge.label(), Some("1"));
        assert!((badge.bounds().center().y - span.center().y).abs() <= px(1.));
        let viewport = app.view.read(cx).tree.layout.scroll.bounds();
        assert!((span.top() - viewport.top()).abs() <= px(1.));
        assert!((span.bottom() - viewport.bottom()).abs() <= px(1.));
        assert!(
            w.within("sticky-group-25")
                .try_find("location-key")
                .is_none()
        );
        w.press("alt-1", cx);
        w.render_frame(cx);
        let layout = &app.view.read(cx).tree.layout;
        assert!(
            w.try_find("sticky-group-25").is_none(),
            "top: {:?}, scroll: {:?}",
            layout.edge(1),
            layout.scroll.offset()
        );
        assert_eq!(w.within(header).find("location-key").label(), Some("1"));
        // A deferred keyboard reveal must reserve the sticky heading even
        // if the user scrolls away between two numbers.
        w.scroll("places", ScrollDelta::Pixels(point(px(0.), px(-430.))), cx);
        w.render_frame(cx);
        assert_eq!(
            w.within("sticky-group-25").find("location-key").label(),
            Some("1")
        );
        w.press("alt-1", cx);
        w.render_frame(cx);
        assert_eq!(w.within("toggle-2").find("location-key").label(), Some("1"));
        let first = w.find("toggle-2").bounds();
        let heading = w.find(header).bounds();
        assert!(
            first.top() >= heading.bottom() - px(0.5),
            "{first:?} under {heading:?}"
        );
        assert!(
            first.top() >= viewport.top() + heading.size.height - px(0.5),
            "{first:?} under {heading:?} in {viewport:?}"
        );
        w.change_modifiers(Default::default(), cx);
        w.scroll("places", ScrollDelta::Pixels(point(px(0.), px(-430.))), cx);
        w.render_frame(cx);
        w.click("sticky-group-25", cx);
        w.render_frame(cx);
        assert!(w.try_find("sticky-group-25").is_none());
        assert!(w.try_find("place-2").is_none());
        assert!(w.find(bar).bounds().bottom() < w.find("place-24").bounds().top());
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_full_pane_still_offers_new_groups_and_blur_commits_the_name(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(660.), px(360.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            for n in 0..15 {
                view.put_shortcut(r"D:\Same".as_ref(), n, cx);
            }
        });
        w.render_frame(cx);
        assert!(w.try_find("place-trash").is_none());
        let pane = w.find("places").bounds();
        let margin = gpui_kit::point(pane.center().x, pane.top() + px(2.));
        w.pointer_down(margin, MouseButton::Right, cx);
        w.pointer_up(margin, MouseButton::Right, cx);
        choose(&app, text::NEW_GROUP, w, cx);
        let name = w.find("location-name").bounds();
        assert!(pane.contains(&name.center()));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.input("  Shared  ", cx);
        w.click("path", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(app.view.read(cx).tree.group_edit.is_none());
        assert_eq!(w.find(("location-group", 16_u64)).label(), Some("Shared"));
        assert!(app.menus.is_empty() && app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn scrolling_an_editor_out_of_view_cannot_block_other_shortcuts(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, point};
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(660.), px(340.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        app.view.update(cx, |view, cx| {
            for n in 0..30 {
                view.put_shortcut(r"D:\Same".as_ref(), n, cx);
            }
            view.create_group(0, false, vec![], w, cx);
        });
        w.render_frame(cx);
        w.find("location-name");
        w.input("Offscreen", cx);
        w.scroll("places", ScrollDelta::Pixels(point(px(0.), px(1500.))), cx);
        w.render_frame(cx);
        assert!(w.try_find("location-name").is_none());
        w.click("path", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    keys(&app, cx, &["alt-1"]);
    cx.update(|cx| {
        let view = app.view.read(cx);
        assert!(view.tree.group_edit.is_none());
        let group = view.tree.shortcut_state().entry(31).unwrap();
        assert_eq!(group.group.as_ref().unwrap().name, "Offscreen");
        assert_eq!(view.path(), PathBuf::from(r"D:\Same"));
    });
}

#[gpui_kit::test]
fn deep_group_drop_uses_the_same_indent_limit_as_its_children(cx: &mut TestAppContext) {
    let app = open(cx, &[r"D:\Folder"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(640.), px(760.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| view.panes.tree = px(144.));
        for parent in 0..18 {
            app.view.update(cx, |view, cx| {
                view.create_group(parent, false, vec![], w, cx)
            });
            w.press("escape", cx);
        }
        w.render_frame(cx);
        let from = w.find(("tab", 1_u64)).bounds().center();
        let header = w.find(("location-group", 18_u64)).bounds();
        let to = header.center();
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(
            from + gpui_kit::point(px(12.), px(0.)),
            Some(MouseButton::Left),
            cx,
        );
        w.render_frame(cx);
        w.pointer_move(to, Some(MouseButton::Left), cx);
        w.render_frame(cx);
        let gap = w.find("shortcut-gap").bounds();
        assert!(gap.size.width > px(0.) && gap.right() <= w.find("places").bounds().right());
        w.pointer_up(to, MouseButton::Left, cx);
        w.render_frame(cx);
        let result = w.find("toggle-2").bounds();
        assert_eq!(result.left(), gap.left());
        assert_eq!(result.top(), header.bottom());
        assert_eq!(order(&app, cx).last(), Some(&(19, 18)));
        assert!(app.requests.is_empty() && app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn location_menus_share_visibility_without_hiding_section_colors(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        let locale = app.view.read(cx).locale;
        app.view.update(cx, |view, cx| {
            view.put_shortcut(r"C:\A".as_ref(), 0, cx);
            view.put_shortcut(r"C:\B".as_ref(), 1, cx);
            view.set_menu_visible(text::WRAP_GROUP.id(), false, cx);
            view.set_menu_visible(text::WRAP_SECTION.id(), false, cx);
            view.set_menu_visible(text::FILE_RENAME.id(), false, cx);
        });
        w.render_frame(cx);
        let ctrl = gpui_kit::Modifiers {
            control: true,
            ..Default::default()
        };
        for id in ["place-2", "place-3"] {
            w.click_with_options(id, ClickOptions::new().with_modifiers(ctrl), cx);
        }
        w.right_click("place-2", cx);
        w.render_frame(cx);
        let empty = w
            .within("popup-menu")
            .find_by_label(locale.text(text::MENU_UNAVAILABLE));
        assert_eq!(empty.disabled(), Some(true));
    })
    .unwrap();
    keys(&app, cx, &["escape"]);
    cx.update_window(app.window.into(), |_, w, cx| {
        let locale = app.view.read(cx).locale;
        app.view.update(cx, |view, cx| {
            view.set_menu_visible(text::WRAP_SECTION.id(), true, cx)
        });
        w.render_frame(cx);
        assert!(app.view.read(cx).menu_session.is_none());
        assert_eq!(app.view.read(cx).tree.members_for(1), [1, 2]);
        w.right_click("place-2", cx);
        w.render_frame(cx);
        let menu = w.within("popup-menu");
        assert!(
            menu.try_find_by_label(locale.text(text::WRAP_GROUP))
                .is_none()
        );
        choose(&app, text::WRAP_SECTION, w, cx);
    })
    .unwrap();
    name_group(&app, "Plans", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        let locale = app.view.read(cx).locale;
        w.right_click(("section-bar", 3_u64), cx);
        w.render_frame(cx);
        let menu = w.within("popup-menu");
        assert!(
            menu.try_find_by_label(locale.text(text::FILE_RENAME))
                .is_none()
        );
        menu.find_by_label(locale.text(text::SECTION_COLOR));
        assert!(app.menus.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn group_menus_respect_the_depth_of_collapsed_descendants(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.simulate_window_resize(app.window.into(), size(px(800.), px(1080.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        let locale = app.view.read(cx).locale;
        app.view.update(cx, |view, cx| {
            view.put_shortcut(r"D:\Plans".as_ref(), 0, cx);
        });
        let mut root = 1;
        for _ in 0..32 {
            app.view.update(cx, |view, cx| {
                view.create_group(0, false, vec![root], w, cx);
            });
            w.press("escape", cx);
            root += 1;
        }
        w.right_click("place-2", cx);
        w.render_frame(cx);
        assert!(
            w.within("popup-menu")
                .try_find_by_label(locale.text(text::WRAP_GROUP))
                .is_none()
        );
        w.press("escape", cx);
        w.right_click(("location-group", 2_u64), cx);
        w.render_frame(cx);
        assert!(
            w.within("popup-menu")
                .try_find_by_label(locale.text(text::NEW_GROUP))
                .is_none()
        );
        w.press("escape", cx);
        let header = ("location-group", root);
        w.click(header, cx);
        w.right_click(header, cx);
        w.render_frame(cx);
        let menu = w.within("popup-menu");
        for action in [text::WRAP_SECTION, text::WRAP_GROUP] {
            assert_eq!(
                menu.find_by_label(locale.text(action)).disabled(),
                Some(true)
            );
        }
        assert_ne!(
            menu.find_by_label(locale.text(text::NEW_GROUP)).disabled(),
            Some(true)
        );
        choose(&app, text::REMOVE_GROUP, w, cx);
        w.right_click(("location-group", root - 1), cx);
        w.render_frame(cx);
        assert_ne!(
            w.find_by_label(locale.text(text::WRAP_GROUP)).disabled(),
            Some(true)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn adjacent_sections_have_separate_handles_and_move_vertically_as_units(cx: &mut TestAppContext) {
    use gpui_kit::point;
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            for i in 0..4 {
                view.put_shortcut(r"D:\Shared".as_ref(), i, cx);
            }
            view.create_group(0, true, vec![1, 2], w, cx);
        });
        w.press("escape", cx);
        app.view.update(cx, |view, cx| {
            view.create_group(0, true, vec![3, 4], w, cx);
        });
        w.press("escape", cx);
        app.view
            .update(cx, |view, cx| view.update_group(6, |g| g.color = 0, cx));
        w.render_frame(cx);
        let first = ("section-bar", 5_u64);
        let second = ("section-bar", 6_u64);
        let a = w.find(first).bounds();
        let b = w.find(second).bounds();
        assert!(a.bottom() < b.top());
        // Keep the pointer on the outer part of the handle the whole way.
        let x = a.left() + px(1.);
        w.drag(point(x, a.center().y), point(x, b.bottom() - px(8.)), cx);
        w.render_frame(cx);
        assert_eq!(
            order(&app, cx),
            [(6, 0), (3, 6), (4, 6), (5, 0), (1, 5), (2, 5)]
        );
        assert_eq!(w.find(second).bounds(), a);
        assert_eq!(w.find(first).bounds(), b);
        assert!(app.requests.is_empty() && app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn empty_section_drop_boundary_move_conversion_and_ungroup(cx: &mut TestAppContext) {
    use gpui_kit::point;
    let app = open(cx, &[r"C:\A"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click("places", cx);
        choose(&app, text::NEW_SECTION, w, cx);
    })
    .unwrap();
    name_group(&app, "Projects", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        let bar = ("section-bar", 1_u64);
        let header = ("location-group", 1_u64);
        let tab = ("tab", 1_u64);
        assert_eq!(w.find(header).label(), Some("Projects"));
        w.drag(
            w.find(tab).bounds().center(),
            w.find(header).bounds().center(),
            cx,
        );
        w.render_frame(cx);
        assert!(w.try_find(header).is_none());
        let first = w.find("place-2").bounds();
        w.drag(
            w.find(tab).bounds().center(),
            point(first.center().x, first.bottom() - px(8.)),
            cx,
        );
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 1);
        let last = w.find("place-3").bounds();
        w.drag(
            w.find(tab).bounds().center(),
            point(last.center().x, last.bottom() - px(1.)),
            cx,
        );
        w.render_frame(cx);
        assert_eq!(order(&app, cx), [(1, 0), (2, 1), (3, 1), (4, 0)]);
        let blank = w.find("places").bounds().center();
        w.drag(w.find(bar).bounds().center(), blank, cx);
        w.render_frame(cx);
        assert_eq!(order(&app, cx), [(4, 0), (1, 0), (2, 1), (3, 1)]);
        w.right_click(bar, cx);
        choose(&app, text::CONVERT_GROUP, w, cx);
        assert!(w.try_find(bar).is_none());
        assert_eq!(w.find(header).label(), Some("Projects"));
        w.right_click(header, cx);
        choose(&app, text::CONVERT_SECTION, w, cx);
        for id in ["place-2", "place-3"] {
            w.drag(w.find(id).bounds().center(), blank, cx);
            w.render_frame(cx);
        }
        assert_eq!(w.find(header).label(), Some("Projects"));
        assert_eq!(order(&app, cx), [(4, 0), (1, 0), (2, 0), (3, 0)]);
        w.drag(
            w.find("place-4").bounds().center(),
            w.find(header).bounds().center(),
            cx,
        );
        w.render_frame(cx);
        assert_eq!(order(&app, cx), [(1, 0), (4, 1), (2, 0), (3, 0)]);
        w.right_click(bar, cx);
        choose(&app, text::REMOVE_SECTION, w, cx);
        assert_eq!(order(&app, cx), [(4, 0), (2, 0), (3, 0)]);
        assert!(w.try_find(bar).is_none());
        assert!(app.requests.is_empty() && app.menus.is_empty() && app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn nesting_moves_a_branch_and_ctrl_drag_copies_only_the_picked_registration(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{Modifiers, component::ActiveTheme, point};
    let folder = r"D:\Plans";
    let app = open(cx, &[folder]);
    let _initial = app.requests.try_recv().unwrap();
    for name in ["Plans", "Hull"] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.right_click("places", cx);
            choose(&app, text::NEW_GROUP, w, cx);
        })
        .unwrap();
        name_group(&app, name, cx);
    }
    let outer = ("location-group", 1_u64);
    let inner = ("location-group", 2_u64);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.drag_to(("tab", 1_u64), inner, cx);
        w.render_frame(cx);
        assert_eq!(order(&app, cx), [(1, 0), (2, 0), (3, 2)]);
        for mode in ["mode-light", "mode-dark"] {
            w.click("settings", cx);
            w.click("drift://settings/appearance", cx);
            w.click(mode, cx);
            w.press("escape", cx);
            w.render_frame(cx);
            assert_eq!(cx.theme().is_dark(), mode == "mode-dark");
            let from = w.find(inner).bounds().center();
            let to = w.find(outer).bounds().center();
            w.pointer_down(from, MouseButton::Left, cx);
            w.pointer_move(from + point(px(14.), px(0.)), Some(MouseButton::Left), cx);
            w.render_frame(cx);
            w.pointer_move(to, Some(MouseButton::Left), cx);
            w.render_frame(cx);
            let fill = crate::theme::StateLayers::new(cx.theme().is_dark()).drop_target;
            assert!(
                w.painted_quads()
                    .iter()
                    .any(|q| q.background.as_solid() == Some(fill)
                        && q.bounds.contains(&to.scale(w.scale_factor())))
            );
            assert!(w.find("shortcut-gap").bounds().left() > w.find(outer).bounds().left());
            if mode == "mode-light" {
                w.press("escape", cx);
            }
            w.pointer_up(to, MouseButton::Left, cx);
            w.render_frame(cx);
        }
        let nested = [(1, 0), (2, 1), (3, 2)];
        assert_eq!(order(&app, cx), nested);
        assert!(w.find(inner).bounds().left() > w.find(outer).bounds().left());
        w.drag_to(outer, inner, cx);
        assert_eq!(order(&app, cx), nested);
        w.change_modifiers(
            Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        w.drag_to("place-2", outer, cx);
        w.change_modifiers(Default::default(), cx);
        assert_eq!(order(&app, cx), [(1, 0), (2, 1), (3, 2), (4, 1)]);
        w.right_click("place-2", cx);
        choose(&app, text::MENU_UNPIN, w, cx);
        assert_eq!(order(&app, cx), [(1, 0), (2, 1), (4, 1)]);
        assert!(w.try_find("place-2").is_none());
        assert_eq!(w.find("place-3").label(), Some(folder));
        assert_eq!(w.find(inner).label(), Some("Hull"));
        w.right_click(inner, cx);
        choose(&app, text::REMOVE_GROUP, w, cx);
        assert_eq!(order(&app, cx), [(1, 0), (4, 1)]);
        assert_eq!(app.menus.len(), 1);
        assert!(app.requests.is_empty() && app.transfers.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn section_tooltip_color_and_name_edits_keep_the_original_folder(cx: &mut TestAppContext) {
    use crate::theme::tokens::{SECTION_COLORS, section_color};
    use gpui_kit::component::ActiveTheme;

    let app = open(cx, &[LOCAL]);
    let folder = r"D:\Design";
    let _initial = app.requests.try_recv().unwrap();
    let bar = ("section-bar", 2_u64);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(folder.as_ref(), 0, cx);
            view.create_group(0, true, vec![1], w, cx);
        });
    })
    .unwrap();
    name_group(&app, "Design", cx);
    cx.update_window(app.window.into(), |_, w, cx| w.hover(bar, cx))
        .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(550));
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("path-tooltip").label(), Some("Design"));
        w.right_click(bar, cx);
        w.render_frame(cx);
        let submenu = w
            .find_by_label(app.view.read(cx).locale.text(text::SECTION_COLOR))
            .bounds();
        w.simulate_mouse_move(submenu.center(), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let dark = cx.theme().is_dark();
        for (index, (label, ..)) in SECTION_COLORS.into_iter().enumerate() {
            let row = w
                .find_by_label(app.view.read(cx).locale.text(label))
                .bounds()
                .scale(w.scale_factor());
            let swatch = section_color(index as u32, dark).into();
            assert!(w.painted_quads().iter().any(|q| {
                q.background.as_solid() == Some(swatch) && row.contains(&q.bounds.center())
            }));
        }
        let color = w
            .find_by_label(app.view.read(cx).locale.text(text::SECTION_BLUE))
            .bounds();
        w.pointer_down(color.center(), MouseButton::Left, cx);
        w.pointer_up(color.center(), MouseButton::Left, cx);
        w.render_frame(cx);
        let handle = w.find(bar).bounds().scale(w.scale_factor());
        assert!(w.painted_quads().iter().any(|q| {
            q.background.as_solid() == Some(section_color(2, dark).into())
                && handle.contains(&q.bounds.center())
        }));
        assert_eq!(
            app.view.read(cx).tree.snapshot().layout[0]
                .group
                .as_ref()
                .unwrap()
                .color,
            2
        );
        w.right_click(bar, cx);
        choose(&app, text::FILE_RENAME, w, cx);
        w.input("Canceled", cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert_eq!(w.find(bar).label(), Some("Design"));
        w.right_click(bar, cx);
        choose(&app, text::FILE_RENAME, w, cx);
    })
    .unwrap();
    name_group(&app, "  ", cx);
    cx.update_window(app.window.into(), |_, w, cx| {
        assert_eq!(w.find(bar).label(), Some("Design"));
        w.right_click(bar, cx);
        choose(&app, text::FILE_RENAME, w, cx);
    })
    .unwrap();
    name_group(&app, "  설계 자료  ", cx);
    cx.update_window(app.window.into(), |_, w, _| {
        assert_eq!(w.find(bar).label(), Some("설계 자료"));
        assert_eq!(w.find("place-2").label(), Some(folder));
        assert!(app.menus.is_empty() && app.transfers.is_empty() && app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn escape_cancels_the_insertion_line_and_menu_can_pin_without_a_drag(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\출발"]);
    let (request, _pending) = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let from = w.find(("tab", 1_u64)).bounds().center();
        let to = w.find("places").bounds().center();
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
        w.find("shortcut-gap");
        w.press("escape", cx);
        assert!(!cx.has_active_drag());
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
        assert!(w.try_find("shortcut-gap").is_none());
        assert!(app.view.read(cx).tree.snapshot().folders.is_empty());
        w.right_click(("contents", request.request_id), cx);
        w.render_frame(cx);
        let popup = w.find("popup-menu").bounds();
        let add = w
            .find_by_label(app.view.read(cx).locale.text(text::MENU_PIN))
            .bounds()
            .center();
        w.click_at("popup-menu", add - popup.origin, cx);
        let tree = &app.view.read(cx).tree;
        assert!(tree.pinned(std::path::Path::new(r"c:\출발\")));
        assert!(!tree.can_pin(std::path::Path::new(LOCAL)));
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn windows_edits_preserve_unavailable_paths_in_the_saved_file(cx: &mut TestAppContext) {
    use crate::{platform, shortcuts::Store};
    use drift_core::v1::{Shortcuts, path_value::Representation};
    use prost::Message;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let foreign = drift_core::v1::PathValue::from(Representation::Octets(vec![b'/', 0xff]));
    let a = platform::encode(r"C:\Alpha".as_ref());
    let b = platform::encode(r"\\server\share".as_ref());
    let saved = Shortcuts {
        folders: vec![a.clone(), foreign.clone(), b.clone()],
        ..Default::default()
    };
    std::fs::write(&file, saved.encode_to_vec()).unwrap();
    let app = open_with_store(cx, &[LOCAL], Some(Store::new(file.clone())));
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            assert_eq!(view.tree.shortcut_count(), 2);
            assert_eq!(view.tree.snapshot(), saved);
            view.put_shortcut(r"c:\ALPHA\".as_ref(), 2, cx);
            assert_eq!(view.tree.shortcut_count(), 3);
            // Closing the writer waits for the final save.
            drop(view.host.shortcuts.take());
        });
    });
    assert_eq!(
        Store::new(file).load().unwrap().folders,
        [a, foreign, b, platform::encode(r"c:\ALPHA\".as_ref())]
    );
}

#[gpui_kit::test]
fn drag_tabs_folders_and_branches_into_one_ordered_list(cx: &mut TestAppContext) {
    let app = open(cx, &[r"\\fileserver\공유", r"C:\other"]);
    let (_remote, _blocked) = app.requests.try_recv().unwrap();
    let (req, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: req.request_id,
            entries: vec![
                entry(8, "문서.txt"),
                DirectoryEntry {
                    directory: true,
                    ..entry(9, "작업")
                },
            ],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let pins = |cx: &gpui_kit::App| {
        app.view
            .read(cx)
            .tree
            .snapshot()
            .folders
            .into_iter()
            .map(|v| PathBuf::from(crate::platform::decode(&v).unwrap()))
            .collect::<Vec<_>>()
    };
    let share = PathBuf::from(r"\\fileserver\공유");
    let work = PathBuf::from(r"C:\other\작업");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let blank = window.find("places").bounds().center();
        window.drag(window.find(("tab", 1_u64)).bounds().center(), blank, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), std::slice::from_ref(&share));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        assert_eq!(app.view.read(cx).tabs.ordered().len(), 2);
        window.drag(
            window.find(("entry-name", 9_u64)).bounds().center(),
            blank,
            cx,
        );
        window.render_frame(cx);
        assert_eq!(pins(cx), [share.clone(), work.clone()]);
        window.drag(
            window.find(("entry-name", 8_u64)).bounds().center(),
            blank,
            cx,
        );
        assert_eq!(pins(cx).len(), 2);
        window.drag(window.find("place-2").bounds().center(), blank, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), [work.clone(), share.clone()]);
        // A fresh drag from the listing adds another occurrence. It must
        // not pick up the matching registration above the share.
        window.drag(
            window.find(("entry-name", 9_u64)).bounds().center(),
            blank,
            cx,
        );
        window.render_frame(cx);
        assert_eq!(pins(cx), [work.clone(), share.clone(), work.clone()]);
        window.drag(
            window.find("place-2").bounds().center(),
            window.find(("entry", 8_u64)).bounds().center(),
            cx,
        );
        assert_eq!(pins(cx), [work.clone(), share.clone(), work.clone()]);
        assert!(app.requests.is_empty());
        window.click("toggle-3", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (req, branch) = app.requests.try_recv().unwrap();
    branch
        .try_send(Ok(DirectoryBatch {
            request_id: req.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(0, "세부")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let first = window.find("place-2").bounds();
        let before = gpui_kit::point(first.center().x, first.top() + px(3.));
        window.drag(window.find("place-6").bounds().center(), before, cx);
        window.render_frame(cx);
        assert_eq!(
            pins(cx),
            [work.clone(), work.join("세부"), share.clone(), work.clone()]
        );
        assert!(window.try_find("place-6").is_some());
        assert_eq!(window.find("toggle-3").expanded(), Some(true));
        assert_eq!(window.find("toggle-4").expanded(), Some(false));
        assert_eq!(window.find("toggle-7").expanded(), Some(false));
        let end = window.find("places").bounds().center();
        window.drag(window.find("place-3").bounds().center(), end, cx);
        window.render_frame(cx);
        assert_eq!(
            pins(cx),
            [work.join("세부"), share.clone(), work.clone(), work.clone()]
        );
        assert_eq!(window.find("toggle-3").expanded(), Some(true));
        assert_eq!(window.find("toggle-4").expanded(), Some(false));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        window.right_click("place-3", cx);
        window.render_frame(cx);
        let menu = window.find("popup-menu").bounds();
        let remove = window
            .find_by_label(app.view.read(cx).locale.text(text::MENU_UNPIN))
            .bounds()
            .center();
        window.click_at("popup-menu", remove - menu.origin, cx);
        assert_eq!(pins(cx), [work.join("세부"), share.clone(), work.clone()]);
        window.render_frame(cx);
        assert!(window.try_find("place-3").is_none());
        assert!(window.try_find("place-4").is_some());
        assert!(app.opened.is_empty());
    })
    .unwrap();
}
