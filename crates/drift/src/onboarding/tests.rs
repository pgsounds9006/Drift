use super::{Entry, Explorer, Host, Store, Workspace, attach, platform, shortcut, startup};
use drift_core::v1::{DirectoryBatch, DirectoryEntry, Shortcuts};
use gpui_kit::{
    App, AppContext, Entity, TestAppContext, Window, WindowHandle,
    base::Root,
    px, size,
    test::{TestQueryExt, TestWindowExt},
};
use prost::Message;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const HOME: &str = r"C:\Users\guest";
const DOWNLOADS: &str = r"C:\Users\guest\Downloads";
const WORK: &str = r"C:\";

#[test]
fn only_a_new_profile_without_a_launch_path_gets_default_folders() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("shortcuts.pb");
    let mut folders = vec![];
    assert!(matches!(
        startup(&mut folders, Some(&file)),
        Some(Entry::First(_))
    ));
    assert_eq!(folders, [dirs::home_dir().unwrap()]);
    assert!(startup(&mut vec![WORK.into()], Some(&file)).is_none());
    assert!(startup(&mut vec![], None).is_none());
    let mut folders = vec![];
    fs::write(&file, Shortcuts::default().encode_to_vec()).unwrap();
    assert!(matches!(
        startup(&mut folders, Some(&file)),
        Some(Entry::Upgrade)
    ));
    assert!(folders.is_empty());
    assert!(startup(&mut vec![WORK.into()], Some(&file)).is_none());
}

fn open(
    cx: &mut TestAppContext,
    file: &Path,
    folders: &[&str],
) -> (WindowHandle<Root>, Entity<Workspace>) {
    cx.update(crate::init);
    let mut result = None;
    let window = cx.open_window(size(px(960.), px(540.)), |w, cx| {
        let host = Host {
            analyze: Box::new(|_| panic!("unexpected folder analysis")),
            analysis_files: Box::new(|_| panic!("unexpected analysis detail read")),
            size_cache: None,
            watches: None,
            icons: None,
            search: None,
            places: crate::places::Places::new(vec![WORK.into()]),
            shortcuts: Some(Store::new(file.to_owned())),
            favorites: || Box::pin(std::future::pending()),
            pin_favorite: Box::new(|_| panic!("unexpected system pin")),
            trash: || panic!("unexpected trash query"),
            open: Box::new(|_| panic!("unexpected launch")),
            terminal: Box::new(|_| panic!("unexpected terminal")),
            menu: Box::new(|_, _| panic!("unexpected native menu")),
            copy: Box::new(|_| panic!("unexpected clipboard access")),
            can_paste: || false,
            transfer: Box::new(|_| panic!("unexpected file transfer")),
            item_command: Box::new(|_| panic!("unexpected item command")),
            child_probe: crate::filesystem::populated_folders(),
            address_file: std::rc::Rc::new(|_| panic!("unexpected address probe")),
            server_hints: |_| None,
            scan: std::rc::Rc::new(|request, _| {
                let (tx, rx) = async_channel::bounded(1);
                let parent = request
                    .location
                    .as_ref()
                    .and_then(crate::filesystem::path)
                    .unwrap();
                let name = if parent == Path::new(r"D:\") {
                    "자료"
                } else if parent == Path::new(r"C:\Users\guest\Projects") {
                    "부품"
                } else if parent == Path::new(WORK) {
                    "Users"
                } else if parent == Path::new(r"C:\Users") {
                    "guest"
                } else {
                    "Downloads"
                };
                let mut entries = vec![DirectoryEntry {
                    ordinal: 1,
                    directory: true,
                    name: Some(platform::encode(name.as_ref())),
                    ..Default::default()
                }];
                if parent == Path::new(HOME) {
                    for (n, folder) in ["Projects", "Documents"].into_iter().enumerate() {
                        entries.push(DirectoryEntry {
                            ordinal: n as u64 + 2,
                            directory: true,
                            name: Some(platform::encode(folder.as_ref())),
                            ..Default::default()
                        });
                    }
                }
                if parent == Path::new(r"\\server\공유") {
                    entries.extend((0..16).map(|i| DirectoryEntry {
                        ordinal: 2 + i,
                        directory: true,
                        name: Some(platform::encode(format!("자료{i}").as_ref())),
                        ..Default::default()
                    }));
                } else if parent == Path::new(WORK) || parent == Path::new(r"C:\Users") {
                    entries.extend((2..82).map(|ordinal| DirectoryEntry {
                        ordinal,
                        directory: true,
                        name: Some(platform::encode(format!("a{ordinal}").as_ref())),
                        ..Default::default()
                    }));
                }
                tx.try_send(Ok(DirectoryBatch {
                    request_id: request.request_id,
                    complete: true,
                    entries,
                }))
                .unwrap();
                Ok(rx)
            }),
        };
        let live = cx.new(|cx| {
            Explorer::new(
                folders.iter().map(PathBuf::from).collect(),
                host,
                Default::default(),
                w,
                cx,
            )
        });
        let shell = attach(live, None, w, cx);
        result = Some(shell.clone());
        Root::new(shell, w, cx)
    });
    cx.run_until_parked();
    (window, result.unwrap())
}

fn start(shell: &Entity<Workspace>, w: &mut Window, cx: &mut App) {
    w.render_frame(cx);
    shell.update(cx, |this, cx| {
        use super::lesson::{Script, Step, step::Gesture};
        this.preview(true, w, cx);
        this.animate(
            Script {
                steps: [
                    Gesture::FromTab(shortcut(HOME.as_ref())),
                    Gesture::FromList(shortcut(DOWNLOADS.as_ref())),
                ]
                .map(|gesture| Step {
                    gesture: Some(gesture),
                })
                .into(),
            },
            w,
            cx,
        );
        // Drive the same player explicitly so no test depends on wall-clock timing.
        this.animation = None;
    });
    w.render_frame(cx);
}

fn step(shell: &Entity<Workspace>, w: &mut Window, cx: &mut App) -> bool {
    let active = shell.update(cx, |this, cx| this.tick(Duration::from_millis(50), w, cx));
    w.render_frame(cx);
    active
}

#[gpui_kit::test]
fn demo_finds_real_rows_and_keeps_a_parent_tab_for_another_branch(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (handle, shell) = open(cx, &dir.path().join("shortcuts.pb"), &[HOME, HOME]);
    let live = cx.update(|cx| shell.read(cx).live.clone());
    let original = cx.update(|cx| live.read(cx).tabs.state().clone());
    let projects = r"C:\Users\guest\Projects";
    let copy = cx
        .update_window(handle.into(), |_, w, cx| {
            show_picker(
                &shell,
                true,
                [
                    HOME,
                    DOWNLOADS,
                    r"C:\Users\guest\Projects\부품",
                    r"C:\Users\guest\Documents",
                ]
                .map(PathBuf::from)
                .into(),
                w,
                cx,
            );
            assert!(w.try_find(("favorite", 2_usize)).is_none());
            w.click("import-confirm", cx);
            shell.update(cx, |s, _| s.animation = None);
            live.update(cx, |v, _| {
                drop(v.host.shortcuts.take());
                v.tabs.disable_save();
                v.settings = Default::default();
            });
            shell.read(cx).copy.clone().unwrap()
        })
        .unwrap();
    let mut route = Vec::new();
    let mut origins = Vec::new();
    let mut selected = Vec::new();
    let mut parent = None;
    let mut switched = false;
    let mut closed = false;
    for _ in 0..550 {
        cx.run_until_parked();
        let running = cx
            .update_window(handle.into(), |_, w, cx| {
                let running = step(&shell, w, cx);
                let view = copy.read(cx);
                let active = view.tabs.active_id();
                let path = view.path();
                assert!(w.try_find("import-source").is_none());
                if view.tabs.ordered().len() > 2 {
                    if route.last() != Some(&path) {
                        route.push(path.clone());
                    }
                    if path == Path::new(HOME) && view.tree.shortcut_count() == 1 {
                        parent = Some(active);
                    }
                    if path == Path::new(projects) && view.tree.shortcut_count() < 4 {
                        assert_eq!(view.tabs.ordered().len(), 4);
                        assert_ne!(Some(active), parent);
                    }
                    if view.tree.shortcut_count() == 3 && path == Path::new(HOME) {
                        switched = Some(active) == parent;
                    }
                    if (path == Path::new(WORK) || path == Path::new(r"C:\Users"))
                        && view.active().selection.single() == Some(1)
                        && selected.last() != Some(&path)
                    {
                        assert!(view.active().scroll.0.borrow().base_handle.offset().y < px(0.));
                        selected.push(path.clone());
                    }
                    if let Some(at) = view.pointer {
                        if view.drag.shortcut().is_some()
                            && view.tree.shortcut_count() == origins.len()
                        {
                            let hit = match origins.len() {
                                0 => w.find(("tab", active)).bounds(),
                                1 | 2 => w.find(("entry", 1_u64)).bounds(),
                                _ => w.find(("entry", 3_u64)).bounds(),
                            };
                            assert!(
                                hit.contains(&at),
                                "pickup {} outside its real row",
                                origins.len()
                            );
                            origins.push(path);
                        }
                        if view.tree.shortcut_count() == 4
                            && w.find(("close", active)).bounds().contains(&at)
                        {
                            closed = true;
                        }
                    }
                }
                running
            })
            .unwrap();
        if !running {
            break;
        }
    }
    assert_eq!(
        route,
        [HOME, WORK, r"C:\Users", HOME, projects, HOME, projects].map(PathBuf::from)
    );
    assert_eq!(selected, [WORK, r"C:\Users"].map(PathBuf::from));
    assert_eq!(origins, [HOME, HOME, projects, HOME].map(PathBuf::from));
    assert!(closed && switched);
    cx.update(|cx| {
        assert!(shell.read(cx).player.is_none());
        assert_eq!(copy.read(cx).tabs.ordered().len(), 2);
        assert_eq!(live.read(cx).tabs.state(), &original);
        assert_eq!(live.read(cx).tree.snapshot(), copy.read(cx).tree.snapshot());
    });
}

#[gpui_kit::test]
fn clicks_hurry_only_briefly_and_cannot_activate_underlying_controls(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let (handle, shell) = open(cx, &file, &[HOME]);
    cx.update_window(handle.into(), |_, w, cx| {
        start(&shell, w, cx);
        for i in 0..16 {
            w.simulate_mouse_move(gpui_kit::point(px(125. + i as f32 * 12.), px(95.)), cx);
            assert!(step(&shell, w, cx));
            if i == 7 {
                assert!(
                    w.try_find("lesson-preview").is_none(),
                    "pointer motion sped up the pickup"
                );
            }
        }
        let live = shell.read(cx).live.clone();
        let before = w.find("lesson-pointer").bounds();
        w.click("place-1", cx);
        assert_eq!(live.read(cx).path(), Path::new(HOME));
        assert!(!w.within("toggle-1").find("place-arrow").visible());
        assert!(step(&shell, w, cx));
        assert!(w.find("lesson-pointer").bounds().left() > before.left());
        w.right_click("place-1", cx);
        assert!(live.read(cx).menu_session.is_none());
        w.click("new", cx);
        for _ in 0..4 {
            assert!(step(&shell, w, cx));
        }
        let mut saw_gap = false;
        for _ in 0..24 {
            assert!(step(&shell, w, cx), "a single click kept accelerating");
            saw_gap |= w.try_find("shortcut-gap").is_some();
        }
        for _ in 0..140 {
            if !step(&shell, w, cx) {
                break;
            }
            saw_gap |= w.try_find("shortcut-gap").is_some();
        }
        assert!(saw_gap && shell.read(cx).player.is_none());
        assert!(live.read(cx).pointer.is_none() && live.read(cx).drag.shortcut().is_none());
        assert_eq!(live.read(cx).path(), Path::new(HOME));
        assert_eq!(live.read(cx).tabs.ordered().len(), 1);
        w.hover("place-1", cx);
        assert!(w.within("toggle-1").find("place-arrow").visible());
        w.click("place-1", cx);
        assert_eq!(live.read(cx).path(), Path::new(WORK));
        live.update(cx, |live, _| drop(live.host.shortcuts.take()));
    })
    .unwrap();
    assert!(!file.exists());
}

#[gpui_kit::test]
fn only_the_first_drag_starts_above_the_available_shortcut_slots(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (handle, shell) = open(cx, &dir.path().join("shortcuts.pb"), &[HOME]);
    cx.update_window(handle.into(), |_, w, cx| {
        // This layout test does not need a filesystem worker waking the scheduler.
        let live = shell.read(cx).live.clone();
        live.update(cx, |live, _| drop(live.host.shortcuts.take()));
        start(&shell, w, cx);
        let mut gaps = Vec::new();
        let mut previous = None;
        let mut hold = 0;
        for _ in 0..155 {
            if !step(&shell, w, cx) {
                break;
            }
            let live = shell.read(cx).visible().read(cx);
            let Some(gap) = live.drag.shortcut().and_then(|drag| drag.gap) else {
                previous = None;
                continue;
            };
            let at = live.pointer.unwrap();
            if let Some(y) = previous {
                assert!(at.y >= y);
            } else if live.tree.shortcut_count() == 0 {
                assert!(w.find("place-1").bounds().top() <= at.y);
                assert!(at.y <= w.find("place-1").bounds().bottom());
            } else {
                assert!(w.find("place-1").bounds().bottom() <= at.y);
                assert!(w.find("shortcut-slot").bounds().contains(&at));
            }
            previous = Some(at.y);
            let slot = w.find("shortcut-slot").bounds();
            let entry = (live.tree.shortcut_count(), gap);
            if gaps.last() != Some(&entry) {
                gaps.push(entry);
            }
            if entry == (1, 0) {
                assert!(slot.bottom() <= w.find("place-2").bounds().top() + px(1.));
                if slot.contains(&at) {
                    hold += 1;
                }
            }
        }
        assert_eq!(gaps, [(0, 0), (1, 0), (1, 1)]);
        assert!(
            hold >= 5,
            "the insertion slot should be visible before moving on"
        );
        assert!(w.try_find("shortcut-slot").is_none());
        assert!(shell.read(cx).player.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn redirected_downloads_are_set_even_when_shell_lookup_fails_and_demo_is_skipped(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let (handle, shell) = open(cx, &file, &[HOME]);
    let redirected = r"D:\자료\Downloads";
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.choose(
                Entry::First(super::defaults(HOME.as_ref(), Some(redirected.into()))),
                w,
                cx,
            );
            s.loaded(Err(drift_core::v1::ActionError::Unavailable), w, cx);
            s.animation = None;
        });
        w.render_frame(cx);
        let live = shell.read(cx).live.clone();
        assert!(live.read(cx).tree.pinned(Path::new(redirected)));
        assert!(!live.read(cx).tree.pinned(Path::new(DOWNLOADS)));
        assert!(shell.read(cx).player.is_some());
        w.press("escape", cx);
        assert!(shell.read(cx).copy.is_none() && shell.read(cx).player.is_none());
        live.update(cx, |v, _| drop(v.host.shortcuts.take()));
    })
    .unwrap();
    assert_eq!(
        Store::new(file).load().unwrap().folders,
        [HOME, redirected].map(|p| platform::encode(p.as_ref()))
    );
}

fn show_picker(
    shell: &Entity<Workspace>,
    first: bool,
    paths: Vec<PathBuf>,
    w: &mut Window,
    cx: &mut App,
) {
    w.render_frame(cx);
    shell.update(cx, |this, cx| {
        let entry = if first {
            Entry::First(super::defaults(HOME.as_ref(), None))
        } else {
            Entry::Settings
        };
        this.choose(entry, w, cx);
        this.loaded(Ok(paths), w, cx);
    });
    w.render_frame(cx);
}

#[gpui_kit::test]
fn first_import_commits_before_the_demo_and_speeds_up_without_input(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let (handle, shell) = open(cx, &file, &[HOME]);
    cx.simulate_window_resize(handle.into(), size(px(540.), px(320.)));
    let paths: Vec<PathBuf> = (0..16)
        .map(|i| format!(r"\\server\공유\자료{i}").into())
        .collect();
    let expected = Shortcuts {
        folders: [PathBuf::from(HOME), PathBuf::from(DOWNLOADS)]
            .iter()
            .chain(paths.iter())
            .map(|p| platform::encode(p.as_os_str()))
            .collect(),
        ..Default::default()
    };
    let live = cx.update(|cx| shell.read(cx).live.clone());
    let original = cx.update(|cx| live.read(cx).tabs.state().clone());
    let copy = cx
        .update_window(handle.into(), |_, w, cx| {
            show_picker(&shell, true, paths, w, cx);
            let welcome = w.find("onboarding-welcome").bounds();
            assert!(welcome.top() >= px(0.));
            assert!(welcome.bottom() <= w.find("favorites-all").bounds().top());
            assert!(w.try_find("import-demo").is_none());
            assert!(w.find(("favorite", 0_usize)).visible());
            assert!(w.find("import-confirm").bounds().bottom() <= w.viewport_size().height);
            w.click("import-confirm", cx);
            shell.update(cx, |shell, _| shell.animation = None);
            assert_eq!(live.read(cx).tree.snapshot(), expected);
            live.update(cx, |v, _| {
                drop(v.host.shortcuts.take());
                v.tabs.disable_save();
                assert_eq!(v.settings.profile.favorites_import_accepted, Some(true));
                v.settings = Default::default();
            });
            shell.read(cx).copy.clone().unwrap()
        })
        .unwrap();
    let mut times = Vec::new();
    let mut last_offset = px(0.);
    let mut entered = Vec::new();
    for tick in 1..610 {
        cx.run_until_parked();
        let running = cx
            .update_window(handle.into(), |_, w, cx| {
                let running = step(&shell, w, cx);
                let view = copy.read(cx);
                let offset = view.tree.layout.scroll.offset().y;
                assert!(offset <= last_offset, "tree scrolled back during import");
                last_offset = offset;
                let gap = view.drag.shortcut().and_then(|drag| drag.gap);
                if let Some(gap) = gap
                    && view.tree.shortcut_count() >= 2
                {
                    assert_eq!(
                        gap as usize,
                        view.tree.shortcut_count(),
                        "intermediate slot after the second drop"
                    );
                }
                if gap.is_some() && entered.len() == view.tree.shortcut_count() {
                    let at = view.pointer.unwrap();
                    if entered.is_empty() {
                        let drive = w.find("place-1").bounds();
                        assert!(
                            (drive.top()..drive.bottom()).contains(&at.y),
                            "{at:?} vs {drive:?}"
                        );
                    } else if entered.len() == 1 {
                        let slot = w.find("shortcut-slot").bounds();
                        assert!(
                            (slot.top()..slot.bottom()).contains(&at.y),
                            "{at:?} vs {slot:?}"
                        );
                    }
                    entered.push(at);
                }
                if copy.read(cx).tree.shortcut_count() > times.len() {
                    times.push(tick);
                }
                running
            })
            .unwrap();
        if !running {
            break;
        }
    }
    cx.update(|cx| {
        assert_eq!(copy.read(cx).tree.snapshot(), expected);
        assert_eq!(entered.len(), 18);
        assert!(times[0] > times[1] - times[0]);
        assert!(times[1] - times[0] > times[2] - times[1]);
        assert!(shell.read(cx).player.is_none());
        assert_eq!(live.read(cx).tabs.state(), &original);
    });
    assert_eq!(Store::new(file).load().unwrap(), expected);
}

#[gpui_kit::test]
fn settings_import_keeps_existing_but_filters_fixed_and_duplicate_paths(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let mut expected = Shortcuts {
        folders: [DOWNLOADS, HOME]
            .map(|p| platform::encode(p.as_ref()))
            .into(),
        ..Default::default()
    };
    fs::write(&file, expected.encode_to_vec()).unwrap();
    let (handle, shell) = open(cx, &file, &[HOME]);
    cx.update_window(handle.into(), |_, w, cx| {
        let live = shell.read(cx).live.clone();
        live.update(cx, |view, cx| {
            view.replace_drives(
                crate::places::Drives {
                    visible: vec![WORK.into()],
                    reserved: vec![platform::path_key(Path::new(r"R:\"))],
                },
                cx,
            );
            view.host.favorites = || {
                Box::pin(async {
                    Ok(Shortcuts {
                        folders: [WORK, HOME, r"r:\", r"D:\A", r"d:\a\", r"D:\B", DOWNLOADS]
                            .map(|folder| platform::encode(folder.as_ref()))
                            .into(),
                        ..Default::default()
                    })
                })
            };
        });
        w.render_frame(cx);
        w.click("settings", cx);
        w.render_frame(cx);
        assert!(!live.read(cx).settings.values.pin_in_system_favorites);
        w.click("pin-in-explorer", cx);
        // Flush the real writer before the GPUI test scheduler polls the picker.
        // Reload also checks that the import starts from the persisted choice.
        live.update(cx, |view, cx| view.reload_config(w, cx));
        w.render_frame(cx);
        assert!(live.read(cx).settings.values.pin_in_system_favorites);
        w.click("import-favorites", cx);
    })
    .unwrap();
    // Deliver the host response through the same task as a system query.
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        let live = shell.read(cx).live.clone();
        assert!(shell.read(cx).picker.is_some());
        w.render_frame(cx);
        assert!(w.find(("favorite", 3_usize)).visible());
        assert!(w.try_find(("favorite", 4_usize)).is_none());
        assert!(w.try_find("onboarding-welcome").is_none());
        assert!(w.find("import-demo").visible());
        w.click("favorites-all", cx);
        w.render_frame(cx);
        w.click(("favorite", 2_usize), cx);
        w.render_frame(cx);
        w.click("import-demo", cx);
        w.render_frame(cx);
        w.click("import-confirm", cx);
        w.render_frame(cx);
        expected.folders.push(platform::encode(r"D:\B".as_ref()));
        assert_eq!(live.read(cx).tree.snapshot(), expected);
        assert!(shell.read(cx).player.is_none());
        assert!(live.read(cx).settings.values.skip_import_demo);
        assert_eq!(live.read(cx).page, Some(drift_core::InternalPage::Settings));
        w.press("f1", cx);
        w.render_frame(cx);
        assert!(shell.read(cx).picker.is_none());
        assert_eq!(
            live.read(cx).page,
            Some(drift_core::InternalPage::Shortcuts)
        );
        w.press("escape", cx);
        assert!(live.read(cx).page.is_none());
        assert_eq!(live.read(cx).tree.snapshot(), expected);
        live.update(cx, |live, _| {
            live.settings = Default::default();
            drop(live.host.shortcuts.take());
        });
    })
    .unwrap();
    let mut store = Store::new(file);
    let settings = crate::settings::Settings::load(Some(&store));
    assert!(settings.values.skip_import_demo && settings.values.pin_in_system_favorites);
    assert_eq!(settings.profile.favorites_import_accepted, Some(true));
    assert_eq!(store.load().unwrap(), expected);
}

#[gpui_kit::test]
fn only_new_manual_shortcuts_still_present_after_save_are_pinned(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let (_, shell) = open(cx, &file, &[HOME]);
    let (send, pins) = async_channel::unbounded();
    cx.update(|cx| {
        let live = shell.read(cx).live.clone();
        live.update(cx, |view, cx| {
            view.host.pin_favorite = Box::new(move |path| {
                send.try_send(path).unwrap();
                Box::pin(async { Ok(()) })
            });
            view.put_shortcut(HOME.as_ref(), 0, cx);
            view.settings.values.pin_in_system_favorites = true;
            view.put_shortcut(DOWNLOADS.as_ref(), 1, cx);
            view.put_shortcut(r"D:\자료".as_ref(), 2, cx);
            view.put_shortcut(HOME.as_ref(), 3, cx);
            view.put_shortcut(r"D:\취소".as_ref(), 3, cx);
            let id = view.tree.shortcut_state().last_id;
            view.unpin(id, cx);
            // Flush every write before the scheduler processes the acknowledgements.
            drop(view.host.shortcuts.take());
        });
    });
    cx.run_until_parked();
    let mut paths: Vec<_> = std::iter::from_fn(|| pins.try_recv().ok())
        .map(|value| platform::decode(&value).unwrap())
        .collect();
    paths.sort();
    assert_eq!(paths, [DOWNLOADS, r"D:\자료"]);
    assert_eq!(
        Store::new(file).load().unwrap().folders,
        [HOME, DOWNLOADS, r"D:\자료", HOME].map(|p| platform::encode(p.as_ref()))
    );
}

#[gpui_kit::test]
fn replay_unpins_only_on_the_copy_and_returns_to_the_original_slots(cx: &mut TestAppContext) {
    use drift_core::v1::{LocationGroup, ShortcutNode};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    // Downloads precedes a single section spanning four visible roots. The
    // next slot after the section must still refer to Home.
    let saved = Shortcuts {
        folders: [DOWNLOADS, r"D:\A", r"D:\B", r"D:\C", r"D:\D", HOME, r"D:\E"]
            .map(|p| platform::encode(p.as_ref()))
            .into(),
        layout: (1..=8)
            .map(|id| ShortcutNode {
                id,
                parent: if (3..=6).contains(&id) { 2 } else { 0 },
                group: (id == 2).then(|| LocationGroup {
                    name: "Projects".into(),
                    section: true,
                    ..Default::default()
                }),
            })
            .collect(),
    };
    fs::write(&file, saved.encode_to_vec()).unwrap();
    let (handle, shell) = open(cx, &file, &[HOME]);
    cx.simulate_window_resize(handle.into(), size(px(540.), px(320.)));
    let live = cx.update(|cx| shell.read(cx).live.clone());
    let copy = cx
        .update_window(handle.into(), |_, w, cx| {
            show_picker(&shell, false, vec![HOME.into(), DOWNLOADS.into()], w, cx);
            assert!(w.try_find("onboarding-welcome").is_none());
            assert!(w.find("import-demo").visible());
            w.click("import-confirm", cx);
            shell.update(cx, |s, _| s.animation = None);
            shell.read(cx).copy.clone().unwrap()
        })
        .unwrap();
    let mut removals = Vec::new();
    let mut hit = false;
    for _ in 0..440 {
        cx.run_until_parked();
        let running = cx
            .update_window(handle.into(), |_, w, cx| {
                let running = step(&shell, w, cx);
                assert_eq!(live.read(cx).tree.snapshot(), saved);
                let tree = &copy.read(cx).tree;
                assert_eq!(tree.shortcut_state().children(2).count(), 4);
                if tree.shortcut_count() < 4 {
                    let removed = if tree.pinned(HOME.as_ref()) {
                        DOWNLOADS
                    } else {
                        HOME
                    };
                    if removals.last() != Some(&removed) {
                        removals.push(removed);
                    }
                }
                if w.try_find("lesson-removal").is_some() {
                    let button = w
                        .find_by_label(
                            copy.read(cx)
                                .locale
                                .text(crate::localization::text::MENU_UNPIN),
                        )
                        .bounds();
                    let frame = &shell.read(cx).player.as_ref().unwrap().frame;
                    hit |= frame.pressed && button.contains(&frame.pointer.unwrap());
                }
                running
            })
            .unwrap();
        if !running {
            break;
        }
    }
    assert!(hit);
    assert_eq!(removals, [HOME, DOWNLOADS]);
    cx.update(|cx| {
        assert!(shell.read(cx).player.is_none());
        assert_eq!(copy.read(cx).tree.snapshot().folders, saved.folders);
    });
    assert_eq!(fs::read(file).unwrap(), saved.encode_to_vec());
}

#[gpui_kit::test]
fn upgrade_offers_only_missing_folders_once_and_preserves_the_workspace(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let saved = Shortcuts {
        folders: vec![platform::encode(r"D:\A".as_ref())],
        ..Default::default()
    };
    fs::write(&file, saved.encode_to_vec()).unwrap();
    let (handle, shell) = open(cx, &file, &[HOME, WORK]);
    cx.update_window(handle.into(), |_, w, cx| {
        let live = shell.read(cx).live.clone();
        let before = live.read(cx).tabs.state().clone();
        shell.update(cx, |s, cx| {
            s.choose(startup(&mut vec![], Some(&file)).unwrap(), w, cx);
            s.loaded(Ok(vec![r"D:\A".into(), r"D:\B".into()]), w, cx);
        });
        w.render_frame(cx);
        assert!(w.find("onboarding-welcome").visible());
        assert!(w.try_find("import-demo").is_none());
        assert!(w.find(("favorite", 0_usize)).visible());
        assert!(w.try_find(("favorite", 1_usize)).is_none());
        w.press("escape", cx);
        assert_eq!(live.read(cx).tabs.state(), &before);
        assert_eq!(live.read(cx).tree.snapshot(), saved);
        live.update(cx, |v, _| {
            v.settings = Default::default();
            v.settings = crate::settings::Settings::load(v.host.shortcuts.as_ref());
            assert_eq!(v.settings.profile.favorites_import_accepted, Some(false));
        });
        shell.update(cx, |s, cx| s.choose(Entry::Upgrade, w, cx));
        assert!(shell.read(cx).picker.is_none());
        show_picker(&shell, false, vec![r"D:\A".into(), r"D:\B".into()], w, cx);
        assert!(w.find(("favorite", 1_usize)).visible());
        assert!(w.find("import-demo").visible());
        w.click("import-cancel", cx);
    })
    .unwrap();
    assert_eq!(fs::read(file).unwrap(), saved.encode_to_vec());
}

#[gpui_kit::test]
fn upgrade_import_appends_to_existing_shortcuts_and_remembers_acceptance(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let mut saved = Shortcuts {
        folders: vec![platform::encode(r"D:\A".as_ref())],
        ..Default::default()
    };
    fs::write(&file, saved.encode_to_vec()).unwrap();
    let (handle, shell) = open(cx, &file, &[HOME, WORK]);
    cx.update_window(handle.into(), |_, w, cx| {
        let live = shell.read(cx).live.clone();
        let before = live.read(cx).tabs.state().clone();
        shell.update(cx, |s, cx| {
            s.choose(Entry::Upgrade, w, cx);
            s.loaded(Ok(vec![r"D:\A".into(), r"D:\B".into()]), w, cx);
        });
        w.render_frame(cx);
        w.click("import-confirm", cx);
        assert!(shell.read(cx).player.is_some());
        w.render_frame(cx);
        w.press("escape", cx);
        saved.folders.push(platform::encode(r"D:\B".as_ref()));
        assert_eq!(live.read(cx).tabs.state(), &before);
        assert_eq!(live.read(cx).tree.snapshot(), saved);
        live.update(cx, |v, _| {
            v.settings = Default::default();
            v.settings = crate::settings::Settings::load(v.host.shortcuts.as_ref());
            assert_eq!(v.settings.profile.favorites_import_accepted, Some(true));
        });
        shell.update(cx, |s, cx| s.choose(Entry::Upgrade, w, cx));
        assert!(shell.read(cx).picker.is_none());
        live.update(cx, |v, _| drop(v.host.shortcuts.take()));
    })
    .unwrap();
    assert_eq!(Store::new(file).load().unwrap(), saved);
}

#[gpui_kit::test]
fn unreadable_shortcuts_suppress_the_upgrade_offer(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    fs::write(&file, [0xff]).unwrap();
    let (handle, shell) = open(cx, &file, &[HOME]);
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| s.choose(Entry::Upgrade, w, cx));
        assert!(shell.read(cx).picker.is_none());
    })
    .unwrap();
    assert_eq!(fs::read(file).unwrap(), [0xff]);
}

#[gpui_kit::test]
fn skipping_first_import_keeps_only_the_two_defaults_on_restart(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shortcuts.pb");
    let (handle, shell) = open(cx, &file, &[HOME]);
    cx.update_window(handle.into(), |_, w, cx| {
        show_picker(&shell, true, vec![r"D:\Skip".into()], w, cx);
        w.click("import-cancel", cx);
        assert!(shell.read(cx).player.is_none() && shell.read(cx).picker.is_none());
        let live = shell.read(cx).live.clone();
        live.update(cx, |live, _| {
            drop(live.host.shortcuts.take());
            live.settings = Default::default();
        });
    })
    .unwrap();
    let settings = crate::settings::Settings::load(Some(&Store::new(file.clone())));
    assert_eq!(settings.profile.favorites_import_accepted, Some(false));
    assert_eq!(
        Store::new(file).load().unwrap().folders,
        [HOME, DOWNLOADS].map(|p| platform::encode(p.as_ref()))
    );
}

#[gpui_kit::test]
#[ignore = "reads the actual local Windows profile and Downloads path"]
fn native_profile_demo_uses_drive_user_tab_and_downloads_row(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let home = dirs::home_dir().unwrap();
    let downloads = dirs::download_dir().unwrap();
    let (handle, shell) = open(
        cx,
        &dir.path().join("shortcuts.pb"),
        &[home.to_str().unwrap()],
    );
    let live = cx.update(|cx| shell.read(cx).live.clone());
    let copy = cx
        .update_window(handle.into(), |_, w, cx| {
            live.update(cx, |view, _| {
                drop(view.host.shortcuts.take());
                view.tabs.disable_save();
                view.settings = Default::default();
                // Drain each real directory scan before passing its batches to
                // the deterministic test scheduler.
                view.host.scan = std::rc::Rc::new(|request, ready| {
                    let batches = crate::filesystem::scan(request, ready)?;
                    let (tx, rx) = async_channel::unbounded();
                    while let Ok(batch) = batches.recv_blocking() {
                        tx.try_send(batch).unwrap();
                    }
                    Ok(rx)
                });
            });
            shell.update(cx, |s, cx| {
                s.choose(
                    Entry::First(super::defaults(&home, Some(downloads.clone()))),
                    w,
                    cx,
                );
                s.loaded(Ok(Vec::new()), w, cx);
                s.animation = None;
            });
            w.render_frame(cx);
            shell.read(cx).copy.clone().unwrap()
        })
        .unwrap();
    let mut visited = Vec::new();
    let mut pickups = Vec::new();
    for _ in 0..500 {
        cx.run_until_parked();
        let running = cx
            .update_window(handle.into(), |_, w, cx| {
                let running = step(&shell, w, cx);
                let view = copy.read(cx);
                let path = view.path();
                if visited.last() != Some(&path) {
                    visited.push(path);
                }
                if view.drag.shortcut().is_some() && pickups.len() == view.tree.shortcut_count() {
                    let at = view.pointer.unwrap();
                    if pickups.is_empty() {
                        assert!(
                            w.find(("tab", view.tabs.active_id()))
                                .bounds()
                                .contains(&at)
                        );
                    } else {
                        let ordinal = view
                            .active()
                            .rows
                            .iter()
                            .find(|r| r.directory && r.name == platform::folder_name(&downloads))
                            .unwrap()
                            .ordinal;
                        assert!(w.find(("entry", ordinal)).bounds().contains(&at));
                    }
                    pickups.push(view.path());
                }
                running
            })
            .unwrap();
        if !running {
            break;
        }
    }
    assert!(
        home.ancestors()
            .all(|path| visited.iter().any(|p| p == path))
    );
    assert_eq!(pickups, [home, platform::parent(&downloads).unwrap()]);
    eprintln!(
        "visited {} locations, picked up both defaults",
        visited.len()
    );
}

#[gpui_kit::test]
fn disk_offer_waits_for_consent_and_only_publishes_uncovered_choices(cx: &mut TestAppContext) {
    use crate::index::manager::{Command, Service};
    let tmp = tempfile::tempdir().unwrap();
    let commands = cx.update(|cx| Service::fixture(cx, PathBuf::from(HOME)));
    let (window, shell) = open(cx, &tmp.path().join("shortcuts.pb"), &[HOME]);
    cx.update(|cx| Service::offer_fixture(cx, |_| {}));
    cx.simulate_window_resize(window.into(), size(px(540.), px(320.)));
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("index-welcome").visible());
        assert!(w.find("index-start").bounds().bottom() <= px(320.));
        w.click("index-start", cx);
        assert!(commands.try_recv().is_err());
        w.click(("index-disk", 0usize), cx);
        w.click(("index-disk", 1usize), cx);
        w.render_frame(cx);
        w.click("index-start", cx);
        let Command::At(0, command) = commands.try_recv().unwrap() else {
            panic!("missing revision")
        };
        assert!(matches!(*command,Command::Introduce(paths) if paths==[PathBuf::from(r"D:\")]));
        assert!(shell.read(cx).disks.is_some());
    })
    .unwrap();
    cx.update(|cx| Service::offer_fixture(cx, |s| s.configuration.introduction_seen = true));
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(shell.read(cx).disks.is_none());
        assert!(w.try_find("index-welcome").is_none());
        assert!(commands.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn disk_offer_closes_on_escape_without_adding_the_checked_drive(cx: &mut TestAppContext) {
    use crate::index::manager::{Command, Service};
    use gpui_kit::{WindowAppearance, component::ActiveTheme};
    let tmp = tempfile::tempdir().unwrap();
    let commands = cx.update(|cx| Service::fixture(cx, PathBuf::from(HOME)));
    let (window, shell) = open(cx, &tmp.path().join("shortcuts.pb"), &[HOME]);
    cx.update(|cx| Service::offer_fixture(cx, |_| {}));
    cx.simulate_window_resize(window.into(), size(px(410.), px(340.)));
    cx.update_window(window.into(), |_, w, cx| {
        for mode in [WindowAppearance::Light, WindowAppearance::Dark] {
            crate::theme::apply(mode, None, cx);
            w.render_frame(cx);
            assert_eq!(cx.theme().is_dark(), mode == WindowAppearance::Dark);
            let title = w.find("index-welcome").bounds();
            assert!(title.left() >= px(16.) && title.right() <= px(394.));
            let start = w.find("index-start").bounds();
            assert!(start.right() <= px(394.) && start.bottom() <= px(324.));
            assert!(w.find("index-later").visible());
        }
        w.click(("index-disk", 1usize), cx);
        w.render_frame(cx);
        w.press("escape", cx);
        let Command::At(0, command) = commands.try_recv().unwrap() else {
            panic!("missing revision")
        };
        assert!(matches!(*command, Command::Introduce(paths) if paths.is_empty()));
        w.press("escape", cx);
        assert!(commands.try_recv().is_err());
    })
    .unwrap();
    cx.update(|cx| Service::offer_fixture(cx, |s| s.configuration.introduction_seen = true));
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(shell.read(cx).disks.is_none());
        assert!(w.try_find("index-welcome").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_rejected_drive_can_still_be_deferred_once(cx: &mut TestAppContext) {
    use crate::index::manager::{Command, Problem, Service};
    let tmp = tempfile::tempdir().unwrap();
    let commands = cx.update(|cx| Service::fixture(cx, PathBuf::from(HOME)));
    let (window, shell) = open(cx, &tmp.path().join("shortcuts.pb"), &[HOME]);
    cx.update(|cx| Service::offer_fixture(cx, |_| {}));
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("index-disk", 1usize), cx);
        w.render_frame(cx);
        w.click("index-start", cx);
        let Command::At(_, choice) = commands.try_recv().unwrap() else {
            panic!()
        };
        assert!(matches!(*choice, Command::Introduce(paths) if paths.len() == 1));
    })
    .unwrap();
    cx.update(|cx| Service::offer_fixture(cx, |s| s.problem = Some(Problem::Changed)));
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("index-later", cx);
        let Command::At(_, choice) = commands.try_recv().unwrap() else {
            panic!()
        };
        assert!(matches!(*choice, Command::Introduce(paths) if paths.is_empty()));
    })
    .unwrap();
    // The profile cannot record Later. An unrelated update must not present
    // the dialog again in the same run or accidentally submit a drive.
    cx.update(|cx| Service::offer_fixture(cx, |s| s.problem = Some(Problem::Storage)));
    cx.update(|cx| Service::offer_fixture(cx, |s| s.problem = None));
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(shell.read(cx).disks.is_none());
        assert!(commands.try_recv().is_err());
    })
    .unwrap();
}
