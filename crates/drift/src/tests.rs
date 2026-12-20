mod changes;
mod context;
mod density;
mod design;
mod drives;
mod history;
mod localization;
mod restore;
mod search;

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use drift_core::v1::{
    ActionError, ActionResult, DirectoryBatch, DirectoryEntry, ItemCommand, ItemKind,
    ListDirectory, MenuChoice, MenuItem, MenuKind, MenuPage, MenuRequest, item_command::Operation,
    tab::Load,
};
use gpui_kit::{
    AppContext, Entity, InputEvent, MouseButton, MouseDownEvent, MouseUpEvent, NavigationDirection,
    TestAppContext, WindowHandle,
    base::Root,
    px, size,
    test::{ClickOptions, TestEventExt, TestQueryExt, TestWindowExt},
};

use crate::{
    explorer::Explorer,
    filesystem::{self, Batch, Host, Transfer},
    localization::text,
    menu::{MenuActions, MenuContent, Section},
};

const LOCAL: &str = r"C:\work";

fn scan(app: &Fixture, entries: Vec<DirectoryEntry>) {
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries,
            complete: true,
        }))
        .unwrap();
}

fn paste_request(folder: impl AsRef<std::path::Path>, expected_revision: Option<u64>) -> Transfer {
    Transfer::PasteInto(drift_core::v1::PasteInto {
        destination: Some(crate::platform::encode(folder.as_ref().as_os_str())),
        expected_revision,
    })
}

// GPUI's test platform keeps the native handoff private. Record exactly what
// the viewport-exit resolver returned, without a native pointer or clipboard.
pub(crate) struct OfferedFiles(pub gpui_kit::FileDragPaths);
impl gpui_kit::Global for OfferedFiles {}

type OpenRequest = (PathBuf, async_channel::Sender<ActionResult>);

type MenuCall = (MenuRequest, async_channel::Sender<MenuPage>);

// Geometry tests must also exercise long labels on Windows images without Korean fonts.
const CHILD_LABEL: &str = "Restore the previous version in another folder";

struct TestActions(async_channel::Sender<MenuChoice>);
impl MenuActions for TestActions {
    fn icon(&self, choice: MenuChoice) -> Option<drift_core::v1::MenuBitmap> {
        assert_eq!(choice.token, 1);
        Some(drift_core::v1::MenuBitmap {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        })
    }

    fn invoke(&self, choice: MenuChoice) -> Result<filesystem::OpenReply, ActionError> {
        self.0.try_send(choice).unwrap();
        let (tx, rx) = async_channel::bounded(1);
        tx.try_send(ActionResult::completed()).unwrap();
        Ok(rx)
    }
    fn expand(self: std::sync::Arc<Self>, choice: MenuChoice) -> async_channel::Receiver<MenuPage> {
        let (tx, rx) = async_channel::bounded(1);
        let mut child = page(choice.request_id, CHILD_LABEL, true);
        child.items[0].icon = Some(drift_core::v1::menu_item::Icon::Bitmap(
            self.icon(choice).unwrap(),
        ));
        child.items[0].choice.as_mut().unwrap().token = 2;
        tx.try_send(child).unwrap();
        rx
    }
}

fn page(request_id: u64, label: &str, enabled: bool) -> MenuPage {
    let choice = MenuChoice {
        request_id,
        token: 1,
    };
    MenuPage {
        request_id,
        items: vec![MenuItem {
            choice: Some(choice),
            label: label.into(),
            enabled,
            ..Default::default()
        }],
        failure: None,
        pending: false,
    }
}
fn menu_path(request: &MenuRequest) -> PathBuf {
    crate::platform::decode(request.path.as_ref().unwrap())
        .unwrap()
        .into()
}

struct Fixture {
    commands: async_channel::Receiver<ItemCommand>,
    transfers: async_channel::Receiver<(
        Transfer,
        async_channel::Sender<drift_core::v1::TransferResult>,
    )>,
    searches: async_channel::Receiver<crate::search::Job>,
    invoked: async_channel::Receiver<MenuChoice>,
    window: WindowHandle<Root>,
    view: Entity<Explorer>,
    requests: async_channel::Receiver<(ListDirectory, async_channel::Sender<Batch>)>,
    copied: Rc<RefCell<Vec<PathBuf>>>,
    text: Rc<RefCell<String>>,
    opened: async_channel::Receiver<OpenRequest>,
    terminals: async_channel::Receiver<drift_core::v1::OpenTerminal>,
    menus: async_channel::Receiver<MenuCall>,
}

impl Fixture {
    fn busy_after_ms(&self, cx: &mut TestAppContext, ms: u64) -> bool {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(ms));
        cx.run_until_parked();
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            self.view.read(cx).progress.visible
        })
        .unwrap()
    }
}

fn open(cx: &mut TestAppContext, paths: &[impl AsRef<std::path::Path>]) -> Fixture {
    open_with_store(cx, paths, None)
}

fn open_with_store(
    cx: &mut TestAppContext,
    paths: &[impl AsRef<std::path::Path>],
    shortcuts: Option<crate::shortcuts::Store>,
) -> Fixture {
    cx.update(crate::init);
    let (tx, requests) = async_channel::unbounded();
    let (search, searches) = async_channel::bounded(1);
    let (launch, opened) = async_channel::unbounded();
    let (terminal, terminals) = async_channel::unbounded();
    let (execute, commands) = async_channel::unbounded();
    let (transfer, transfers) = async_channel::unbounded();
    let (invoke, invoked) = async_channel::unbounded();
    let (show, menus) = async_channel::unbounded();
    let copied = Rc::new(RefCell::new(Vec::new()));
    let output = copied.clone();
    let text = Rc::new(RefCell::new(String::new()));
    let clipboard_text = text.clone();
    let host = Host {
        watches: None,
        icons: None,
        search: Some(crate::search::Provider::new(
            "test-index",
            move || Some(search.clone()),
            None,
        )),
        places: crate::places::Places::new(vec![PathBuf::from(LOCAL)]),
        shortcuts,
        #[cfg(feature = "onboarding")]
        favorites: || panic!("unexpected system favorites query"),
        pin_favorite: Box::new(|_| panic!("unexpected system pin")),
        child_probe: filesystem::populated_folders(),
        scan: Rc::new(move |request, _| {
            let (send, receive) = async_channel::bounded(2);
            tx.try_send((request, send)).unwrap();
            Ok(receive)
        }),
        can_paste: || true,
        transfer: Box::new(move |request| {
            let (send, receive) = async_channel::bounded(1);
            transfer.try_send((request, send)).unwrap();
            Ok(receive)
        }),
        item_command: Box::new(move |command| {
            execute.try_send(command).unwrap();
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(drift_core::v1::ClipboardWrite {
                result: Some(ActionResult::completed()),
                revision: Some(1),
            })
            .unwrap();
            Ok(rx)
        }),
        copy: Box::new(move |request| {
            match request {
                filesystem::ClipboardText::Text(value) => {
                    *clipboard_text.borrow_mut() = value.to_owned()
                }
                filesystem::ClipboardText::Paths(request) => {
                    *output.borrow_mut() = request
                        .paths
                        .iter()
                        .map(|path| PathBuf::from(crate::platform::decode(path).unwrap()))
                        .collect()
                }
            }
            ActionResult::completed()
        }),
        menu: Box::new(move |request, _| {
            let (send, receive) = async_channel::bounded(1);
            show.try_send((request, send)).unwrap();
            Ok(MenuContent {
                actions: std::sync::Arc::new(TestActions(invoke.clone())),
                immediate: MenuPage::default(),
                sections: vec![Section {
                    preview: MenuPage {
                        pending: true,
                        ..Default::default()
                    },
                    additional: receive,
                }],
            })
        }),
        terminal: Box::new(move |request| {
            terminal.try_send(request).unwrap();
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(ActionResult::completed()).unwrap();
            Ok(rx)
        }),
        open: Box::new(move |path| {
            let (send, receive) = async_channel::bounded(1);
            launch
                .try_send((crate::platform::decode(&path).unwrap().into(), send))
                .unwrap();
            Ok(receive)
        }),
    };
    let folders = paths.iter().map(|p| p.as_ref().to_owned()).collect();
    let mut view = None;
    let window = cx.open_window(size(px(1080.), px(680.)), |window, cx| {
        crate::theme::prepare_window(window, cx);
        let explorer = cx.new(|cx| Explorer::new(folders, host, Default::default(), window, cx));
        view = Some(explorer.clone());
        Root::new(explorer, window, cx)
    });
    cx.run_until_parked();
    Fixture {
        transfers,
        commands,
        searches,
        window,
        view: view.unwrap(),
        requests,
        copied,
        text,
        opened,
        terminals,
        menus,
        invoked,
    }
}

#[gpui_kit::test]
fn file_launch_uses_native_name_and_does_not_steal_address_enter(cx: &mut TestAppContext) {
    use std::os::windows::ffi::OsStringExt;
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    let name = std::ffi::OsString::from_wide(&[0xac00, 0x20, 0xd800, 0x2e, 0x61]);
    let original = PathBuf::from(LOCAL).join(&name);
    let mut file = entry(10, "placeholder");
    file.name = Some(crate::platform::encode(&name));
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![file],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("entry", 10_u64), cx);
        assert!(app.opened.is_empty());
        assert!(!app.view.read(cx).progress.visible);
        window.double_click(("entry", 10_u64), cx);
        let (path, done) = app.opened.try_recv().unwrap();
        assert_eq!(path, original);
        assert!(app.view.read(cx).progress.visible);
        done.try_send(ActionResult::completed()).unwrap();
    })
    .unwrap();
    assert!(
        app.busy_after_ms(cx, 100),
        "a fast handoff must still be visible"
    );
    assert!(!app.busy_after_ms(cx, 500));

    cx.update_window(app.window.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    let (path, delayed) = app.opened.try_recv().unwrap();
    assert_eq!(path, original);
    assert!(app.busy_after_ms(cx, 0));
    assert!(app.busy_after_ms(cx, 1000), "the shell is still responding");
    delayed.try_send(ActionResult::completed()).unwrap();
    assert!(
        !app.busy_after_ms(cx, 0),
        "no extra delay after a slow handoff"
    );
    cx.update_window(app.window.into(), |_, window, cx| window.press("enter", cx))
        .unwrap();
    let (_, failed) = app.opened.try_recv().unwrap();
    failed
        .try_send(ActionResult::failed(ActionError::NotFound))
        .unwrap();
    assert!(
        !app.busy_after_ms(cx, 0),
        "do not hide a failure behind the launch timer"
    );
    cx.update(|cx| {
        assert!(matches!(
            app.view.read(cx).notice,
            Some(crate::explorer::Notice::Error(_))
        ))
    });
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("ctrl-l", cx);
        window.press("enter", cx);
        assert!(app.opened.is_empty());
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
    assert!(app.requests.try_recv().is_ok());
}

#[gpui_kit::test]
fn keyboard_and_context_menu_share_the_selection_in_display_order(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            complete: true,
            entries: vec![
                entry(1, "A.txt"),
                entry(2, "B.txt"),
                DirectoryEntry {
                    directory: true,
                    ..entry(0, "Z")
                },
            ],
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry", 0_u64), cx);
        w.click_with_options(
            ("entry", 1_u64),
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
        assert_eq!(copy.items, cut.items);
        assert!(app.copied.borrow().is_empty() && app.menus.is_empty());
        w.right_click(("entry", 1_u64), cx);
        w.render_frame(cx);
        let (query, _reply) = app.menus.try_recv().unwrap();
        assert_eq!(query.kind(), MenuKind::Selection);
        assert_eq!(query.items, cut.items);
        assert!(query.path.is_none());
        assert_eq!(
            query
                .items
                .iter()
                .map(|item| item.kind())
                .collect::<Vec<_>>(),
            [ItemKind::File, ItemKind::Folder]
        );
        assert_eq!(app.view.read(cx).active().selection.ordinals, [0, 1]);
        let popup = w.find("popup-menu").bounds();
        let rename_button = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_RENAME))
            .bounds();
        w.click_at("popup-menu", rename_button.center() - popup.origin, cx);
        assert!(app.view.read(cx).menu_session.is_some());
        assert!(app.view.read(cx).rename.is_none());
        let cut_row = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_CUT))
            .bounds();
        w.click_at("popup-menu", cut_row.center() - popup.origin, cx);
        assert_eq!(app.commands.try_recv().unwrap(), cut);
        w.render_frame(cx);
        w.press("ctrl-insert", cx);
        assert_eq!(app.commands.try_recv().unwrap(), copy);
        w.press("ctrl-shift-c", cx);
        let keyboard = app.copied.take();
        w.right_click(("entry", 1_u64), cx);
        w.render_frame(cx);
        let _ = app.menus.try_recv().unwrap();
        let popup = w.find("popup-menu").bounds();
        let copy = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_COPY_PATH))
            .bounds();
        w.click_at("popup-menu", copy.center() - popup.origin, cx);
        w.render_frame(cx);
        assert_eq!(*app.copied.borrow(), keyboard);
        assert_eq!(
            *app.copied.borrow(),
            [
                PathBuf::from(LOCAL).join("A.txt"),
                PathBuf::from(LOCAL).join("Z")
            ]
        );
        w.right_click(("entry", 2_u64), cx);
        assert_eq!(app.view.read(cx).active().selection.ordinals, [2]);
        let (single, _) = app.menus.try_recv().unwrap();
        assert_eq!(single.kind(), MenuKind::File);
        assert!(single.items.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn context_menu_targets_the_clicked_item_and_distinguishes_background(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![
                entry(1, "검토 & 승인.txt"),
                DirectoryEntry {
                    directory: true,
                    ..entry(2, "자료")
                },
            ],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let right_click = |cx: &mut TestAppContext, target: gpui_kit::ElementId| {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click(target, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let call = app.menus.try_recv().unwrap();
        assert!(app.menus.is_empty(), "one popup per click");
        assert!(app.opened.is_empty());
        call
    };
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("entry", 2_u64), cx);
    })
    .unwrap();
    let (file, obsolete) = right_click(cx, ("entry", 1_u64).into());
    assert_eq!(file.kind(), MenuKind::File);
    assert_eq!(
        menu_path(&file),
        PathBuf::from(LOCAL).join("검토 & 승인.txt")
    );
    cx.update(|cx| assert_eq!(app.view.read(cx).active().selection.single(), Some(1)));
    let locale = cx.update(|cx| app.view.read(cx).locale);
    let copy_label = locale.text(text::FILE_COPY_PATH);
    let open_tab_label = locale.text(text::MENU_OPEN_TAB);
    let choose = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            let menu = window.find("popup-menu").bounds();
            let command = window.find_by_label(label).bounds();
            window.click_at("popup-menu", command.center() - menu.origin, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let open = window.find_by_label(locale.text(text::MENU_OPEN)).bounds();
        let actions = [
            text::FILE_CUT,
            text::FILE_COPY,
            text::FILE_COPY_PATH,
            text::FILE_RENAME,
            text::FILE_DELETE,
        ]
        .map(|action| window.find_by_label(locale.text(action)).bounds());
        assert!(
            actions
                .iter()
                .all(|button| button.bottom() <= open.origin.y)
        );
        assert!(
            actions
                .windows(2)
                .all(|pair| pair[0].right() <= pair[1].origin.x)
        );
    })
    .unwrap();
    let (background, copy) = right_click(cx, ("contents", request.request_id).into());
    assert!(obsolete.is_closed());
    assert!(
        obsolete
            .try_send(page(file.request_id, "오래된 명령", true))
            .is_err()
    );
    assert_eq!(background.kind(), MenuKind::Background);
    assert_eq!(menu_path(&background), PathBuf::from(LOCAL));
    cx.update(|cx| assert!(app.view.read(cx).active().selection.ordinals.is_empty()));
    let mut extension = page(background.request_id, "설치된 확장", true);
    extension.items[0].icon = Some(drift_core::v1::menu_item::Icon::Deferred(Default::default()));
    extension.items[0].checked = true;
    copy.try_send(extension).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let command = window.find_by_label("설치된 확장");
        let bitmap = window.find("menu-bitmap").bounds();
        assert_eq!(bitmap.size, size(px(16.), px(16.)));
        assert!(command.bounds().contains(&bitmap.center()));
        assert_eq!(command.checked(), Some(true));
        let menu = window.find("popup-menu").bounds();
        window.click_at("popup-menu", bitmap.center() - menu.origin, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(app.invoked.len(), 1);
    cx.update(|cx| assert!(app.view.read(cx).progress.visible));
    assert_eq!(
        app.invoked.try_recv().unwrap(),
        MenuChoice {
            request_id: background.request_id,
            token: 1
        }
    );
    let (_, delayed) = right_click(cx, ("contents", request.request_id).into());
    choose(cx, copy_label);
    assert!(delayed.is_closed());
    assert_eq!(*app.copied.borrow(), [menu_path(&background)]);

    let (_, loading) = right_click(cx, ("contents", request.request_id).into());
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("tab", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(loading.is_closed());
    let (Transfer::CreateFolder(create), finish) = app.transfers.try_recv().unwrap() else {
        panic!("expected a folder creation request");
    };
    assert_eq!(create.destination, background.path);
    assert_eq!(create.name, locale.text(text::MENU_NEW_FOLDER));
    finish
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            source_folders: vec![],
        })
        .unwrap();
    cx.run_until_parked();
    let (refresh, batch) = app.requests.try_recv().unwrap();
    assert_eq!(refresh.location, request.location);
    batch
        .try_send(Ok(DirectoryBatch {
            request_id: refresh.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(2, "자료")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let (folder, new_tab) = right_click(cx, ("entry", 2_u64).into());
    assert_eq!(folder.kind(), MenuKind::Folder);
    assert_eq!(menu_path(&folder), PathBuf::from(LOCAL).join("자료"));
    choose(cx, open_tab_label);
    assert!(new_tab.is_closed());
    cx.update(|cx| {
        assert_eq!(app.view.read(cx).path(), menu_path(&folder));
        assert_eq!(app.view.read(cx).session.tabs.len(), 2);
    });
    let (place, delayed) = right_click(cx, "place-1".into());
    assert_eq!(place.kind(), MenuKind::Folder);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("escape", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(delayed.is_closed());
    assert!(app.opened.is_empty());
}

fn entry(ordinal: u64, name: &str) -> DirectoryEntry {
    DirectoryEntry {
        ordinal,
        name: Some(crate::platform::encode(name.as_ref())),
        size_bytes: Some(2048),
        modified_unix_ms: Some(1700000000000),
        ..Default::default()
    }
}

#[gpui_kit::test]
fn vertical_tabs_reveal_the_active_row_and_keep_new_in_the_title_bar(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let first = app.view.read(cx).session.active_tab_id;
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
            let session = &app.view.read(cx).session;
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
        let last = app.view.read(cx).session.active_tab_id;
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
        assert_eq!(app.view.read(cx).session.active_tab_id, last);
        window.press("ctrl-1", cx);
        window.render_frame(cx);
        let second = app.view.read(cx).session.tabs[1].id;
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
        assert_eq!(app.view.read(cx).session.active_tab_id, first);
        window.click(("close", first), cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 22);
        window.press("ctrl-9", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let active = app.view.read(cx).session.active_tab_id;
        let list = window.find("tabs").bounds();
        let row = window.find(("tab", active)).bounds();
        assert!(
            row.top() >= list.top() && row.bottom() <= list.bottom(),
            "{row:?} in {list:?}"
        );
        assert!(window.find(("tab-title", active)).bounds().size.width > px(0.));
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 23);
        window.press("ctrl-w", cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 22);
    })
    .unwrap();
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
                .session
                .tabs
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
        assert_eq!(app.view.read(cx).session.active_tab_id, c);
        let top = w.find(("tab", b)).bounds().center();
        drag(w, cx, c, top, false, "tab-gap");
        assert_eq!(ids(cx), [c, b, a]);
        assert_eq!(app.view.read(cx).session.active_tab_id, c);
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
        let tree = w.find("places").bounds().center();
        drag(w, cx, b, tree, false, "shortcut-gap");
        assert_eq!(ids(cx), [c, b, a]);
        assert!(app.view.read(cx).tree.pinned(r"D:\other".as_ref()));
        w.press("ctrl-2", cx);
        assert_eq!(app.view.read(cx).session.active_tab_id, b);
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn edited_keys_replace_dispatch_and_hints_without_reopening_the_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let keys = dir.path().join("keybindings.toml");
    std::fs::write(&keys, "new_tab = [\"Ctrl+K\"]\ncopy = [\"Ctrl+Shift+J\"]").unwrap();
    let store = crate::shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let app = open_with_store(cx, &[LOCAL], Some(store));
    scan(&app, vec![entry(1, "notes.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("entry", 1_u64), cx);
        w.press("ctrl-c", cx);
        assert!(app.commands.is_empty());
        w.press("ctrl-shift-j", cx);
        assert_eq!(
            app.commands.try_recv().unwrap().operation(),
            Operation::Copy
        );
        w.press("ctrl-t", cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 1);
        w.press("ctrl-k", cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 2);
        w.press("f1", cx);
        w.render_frame(cx);
        let config = dir.path().join("config.toml");
        assert!(
            std::fs::read_to_string(&config)
                .unwrap()
                .contains("Ctrl+Shift+J")
        );
        std::fs::write(&config, "[keybindings]\nnew_tab = [\"Ctrl+J\"]").unwrap();
        w.click("reload-keybindings", cx);
        w.press("escape", cx);
        w.render_frame(cx);
        w.change_modifiers(
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(w.find("new-key").label(), Some("J"));
        w.key_down("k", false, cx);
        w.key_up("k", cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 2);
        w.key_down("j", false, cx);
        w.key_up("j", cx);
        assert_eq!(app.view.read(cx).session.tabs.len(), 3);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_hints_use_the_same_slots_and_targets_as_the_first_nine_tabs(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL; 10]);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let tabs = &app.view.read(cx).session.tabs;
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
        assert_eq!(app.view.read(cx).session.active_tab_id, ninth);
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
        let first = app.view.read(cx).session.active_tab_id;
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
            assert_eq!(view.session.tabs.len(), 2);
            assert_eq!(view.active().search.is_some(), search);
            let id = view.session.active_tab_id;
            assert_eq!(w.try_find(("tab-terminal", id)).is_some(), !search);
            assert!(w.try_find(("close-key", first)).is_none());
            let at = w.find(("close-key", id)).bounds().center();
            w.pointer_down(at, MouseButton::Left, cx);
            w.pointer_up(at, MouseButton::Left, cx);
            w.render_frame(cx);
            assert_eq!(app.view.read(cx).session.active_tab_id, first);
            assert_eq!(app.view.read(cx).session.tabs.len(), 1);
        }
        assert!(app.terminals.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_key_and_click_capture_the_committed_folder_once(cx: &mut TestAppContext) {
    let share = r"\\server\share\[팀] & test";
    let app = open(cx, &[LOCAL, share]);
    cx.update_window(app.window.into(), |_, w, cx| {
        let active = app.view.read(cx).session.active_tab_id;
        let control = gpui_kit::Modifiers {
            control: true,
            ..Default::default()
        };
        w.render_frame(cx);
        w.change_modifiers(control, cx);
        let target = w.find(("tab-terminal", active)).bounds().center();
        w.pointer_down(target, MouseButton::Left, cx);
        w.pointer_up(target, MouseButton::Left, cx);
        let expected = drift_core::v1::OpenTerminal {
            folder: Some(crate::platform::encode(share.as_ref())),
        };
        assert_eq!(app.terminals.try_recv().unwrap(), expected);
        w.change_modifiers(Default::default(), cx);
        w.press("ctrl-l", cx);
        w.input("draft", cx);
        w.change_modifiers(control, cx);
        w.key_down("`", false, cx);
        w.key_down("`", true, cx);
        w.key_up("`", cx);
        assert_eq!(app.terminals.try_recv().unwrap(), expected);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), "draft");
        w.change_modifiers(Default::default(), cx);
        w.press("ctrl-p", cx);
        w.render_frame(cx);
        w.press("ctrl-`", cx);
        assert!(app.view.read(cx).active().search.is_some());
        w.press("ctrl-,", cx);
        w.render_frame(cx);
        w.press("ctrl-`", cx);
        assert!(app.terminals.is_empty() && app.opened.is_empty());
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
            .session
            .tabs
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

#[gpui_kit::test]
fn title_bar_allows_path_selection_without_navigation(cx: &mut TestAppContext) {
    let folder = r"C:\업무\설계\도면";
    let app = open(cx, &[folder]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let input = app.view.read(cx).address.clone();
        let range = r"C:\".len()..r"C:\업무\설계".len();
        let bounds = input.read(cx).range_to_bounds(&range).unwrap();
        let from = gpui_kit::point(bounds.left() + px(1.), bounds.center().y);
        let to = gpui_kit::point(bounds.right() - px(1.), bounds.center().y);
        w.pointer_move(from, None, cx);
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(bounds.center(), Some(MouseButton::Left), cx);
        w.pointer_move(to, Some(MouseButton::Left), cx);
        w.pointer_up(to, MouseButton::Left, cx);
        assert_eq!(&folder[input.read(cx).selected_range()], r"업무\설계");
        assert_eq!(app.view.read(cx).path(), PathBuf::from(folder));
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_double_click_navigates_once_and_toggles_the_branch(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.double_click("place-1", cx);
        window.render_frame(cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    let (_list, list) = app.requests.try_recv().unwrap();
    let (_branch, branch) = app.requests.try_recv().unwrap();
    assert!(app.requests.is_empty());
    assert!(!list.is_closed() && !branch.is_closed());
    cx.update_window(app.window.into(), |_, window, cx| {
        window.double_click("place-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(false));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
    cx.run_until_parked();
    assert!(branch.is_closed());
    cx.update_window(app.window.into(), |_, window, cx| {
        window.double_click("place-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
        window.press("left", cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(false));
        window.press("right", cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
    })
    .unwrap();
}

#[gpui_kit::test]
fn drive_policy_hides_duplicate_roots_but_preserves_shortcuts_and_direct_navigation(
    cx: &mut TestAppContext,
) {
    use crate::places::{Drives, SyncRoot};
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let root = PathBuf::from(r"Q:\");
    let original = cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(&root, 0, cx);
            view.put_shortcut(r"C:\Notes".as_ref(), 1, cx);
            let saved = view.tree.snapshot();
            view.replace_drives(
                Drives {
                    visible: vec![LOCAL.into()],
                    reserved: vec![crate::platform::path_key(&root)],
                },
                cx,
            );
            // A delayed registration can return the same drive in another case.
            view.replace_sync_roots(
                vec![SyncRoot {
                    path: r"q:\".into(),
                    name: "Provider".into(),
                    icon: None,
                }],
                cx,
            );
            assert_eq!(view.host.places.len(), 1);
            assert_eq!(view.tree.shortcut_count(), 1);
            assert!(!view.tree.can_pin(&root));
            assert!(!view.tree.paths.values().any(|path| path == &root));
            assert_eq!(view.tree.snapshot(), saved);
            saved
        })
    });
    // Use the fixture's request channel. No volume is opened by this test.
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-l", cx);
        w.input(r"Q:\", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let (request, _pending) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()),
        Some(root.clone())
    );
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.replace_drives(
                Drives {
                    visible: vec![LOCAL.into()],
                    reserved: vec![],
                },
                cx,
            );
            assert_eq!(view.tree.shortcut_count(), 2);
            assert!(view.tree.pinned(&root));
            assert_eq!(view.tree.snapshot(), original);
        })
    });
}

#[gpui_kit::test]
fn sync_roots_reuse_expanded_shortcuts_without_changing_the_saved_order(cx: &mut TestAppContext) {
    use crate::places::SyncRoot;
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let path = PathBuf::from(r"D:\Cloud");
    let saved = cx
        .update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |view, cx| {
                view.put_shortcut(r"C:\Notes".as_ref(), 0, cx);
                view.put_shortcut(&path, 1, cx);
            });
            w.render_frame(cx);
            w.click("toggle-3", cx);
            app.view.read(cx).tree.snapshot()
        })
        .unwrap();
    let (branch, reply) = app.requests.try_recv().unwrap();
    let root = SyncRoot {
        path: path.clone(),
        name: "Cloud - 개인".into(),
        icon: None,
    };
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| {
            view.replace_sync_roots(
                vec![
                    root.clone(),
                    SyncRoot {
                        path: r"d:\cloud\".into(),
                        ..root.clone()
                    },
                    SyncRoot {
                        path: LOCAL.into(),
                        ..root.clone()
                    },
                    SyncRoot {
                        path: r"E:\Work".into(),
                        name: "Cloud - 회사".into(),
                        icon: None,
                    },
                ],
                cx,
            );
        });
        w.render_frame(cx);
        let tree = &app.view.read(cx).tree;
        assert_eq!(tree.shortcut_count(), 1);
        assert!(!tree.can_pin(&path));
        assert!(tree.can_pin(&path.join("하위")));
        assert_eq!(tree.snapshot(), saved);
        assert_eq!(tree.state.read(cx).selected_index(), Some(1));
        assert_eq!(
            w.within("place-3").find("place-title").label(),
            Some("Cloud - 개인")
        );
        assert_eq!(w.find("toggle-3").expanded(), Some(true));
        assert!(app.requests.is_empty());
    })
    .unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: branch.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(0, "하위")
            }],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view
            .update(cx, |view, cx| view.replace_sync_roots(vec![], cx));
        w.render_frame(cx);
        let tree = &app.view.read(cx).tree;
        assert_eq!(tree.snapshot(), saved);
        assert_eq!(tree.shortcut_count(), 2);
        assert_eq!(tree.state.read(cx).selected_index(), Some(2));
        assert_eq!(
            w.within("place-3").find("place-title").label(),
            Some("Cloud")
        );
        assert!(tree.paths.values().any(|p| *p == path.join("하위")));
        w.click("place-3", cx);
        assert_eq!(app.view.read(cx).path(), path);
    })
    .unwrap();
}

#[gpui_kit::test]
fn tree_expansion_is_independent_of_navigation_and_cancels_hidden_work(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let label = window.find("place-1").bounds();
        let icon = window.find("place-icon");
        assert!(icon.visible() && !window.find("place-arrow").visible());
        window.hover("place-1", cx);
        let arrow = window.find("place-arrow");
        assert!(arrow.visible() && !window.find("place-icon").visible());
        assert_eq!(icon.bounds(), arrow.bounds());
        assert_eq!(window.find("place-1").bounds(), label);
        let toggle = window.find("toggle-1").bounds();
        window.hover("toggle-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").bounds(), toggle);
        assert!(!window.painted_quads().iter().any(|quad| {
            quad.bounds == toggle.scale(window.scale_factor())
                && quad.background.as_solid().is_some_and(|color| color.a > 0.)
        }));
        window.click("toggle-1", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
    })
    .unwrap();
    cx.run_until_parked();
    let (root, reply) = app.requests.try_recv().unwrap();
    assert_eq!(
        filesystem::path(root.location.as_ref().unwrap()),
        Some(PathBuf::from(LOCAL))
    );
    let folder = DirectoryEntry {
        directory: true,
        hidden: true,
        ..entry(1, "자료")
    };
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: root.request_id,
            entries: vec![entry(0, "숨겨야 할 파일"), folder],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let child = PathBuf::from(LOCAL).join("자료");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("toggle-1").expanded(), Some(true));
        window.hover("path", cx);
        assert!(window.within("toggle-1").find("place-arrow").visible());
        assert!(!window.within("toggle-1").find("place-icon").visible());
        let paths = &app.view.read(cx).tree.paths;
        assert_eq!(paths.len(), 2);
        let id = paths.iter().find(|(_, p)| **p == child).unwrap().0.clone();
        assert!(app.view.read(cx).tree.hidden.contains(&id));
        let parent_row = window.find("place-1").bounds();
        let child_row = window
            .find(gpui_kit::SharedString::from(format!("place-{id}")))
            .bounds();
        let indent = child_row.left() - parent_row.left();
        let icon_width = window
            .within("toggle-1")
            .find("place-icon")
            .bounds()
            .size
            .width;
        assert!(indent > px(0.) && indent <= icon_width * 0.5);
        assert_eq!(child_row.top(), parent_row.bottom());
        assert_eq!(child_row.size.height, px(26.));
        window.click(gpui_kit::SharedString::from(format!("place-{id}")), cx);
        assert_eq!(app.view.read(cx).path(), child);
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("toggle-{id}")), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (_list, list_reply) = app.requests.try_recv().unwrap();
    let (_branch, late) = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("toggle-1", cx);
        window.hover("path", cx);
        assert!(window.within("toggle-1").find("place-icon").visible());
        assert!(!window.within("toggle-1").find("place-arrow").visible());
    })
    .unwrap();
    cx.run_until_parked();
    assert!(late.is_closed());
    assert!(!list_reply.is_closed());
    cx.update(|cx| {
        assert_eq!(app.view.read(cx).path(), child);
        assert_eq!(app.view.read(cx).tree.paths.len(), 1);
        assert!(app.view.read(cx).tree.hidden.is_empty());
    });
}

#[gpui_kit::test]
fn tree_probes_follow_hover_then_viewport_and_never_replace_the_listing(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (queue, probes) = async_channel::unbounded();
    app.view.update(cx, |view, _| {
        view.host.child_probe = Rc::new(move |folder| {
            let path = filesystem::path(&folder).unwrap();
            let (tx, rx) = async_channel::bounded(1);
            queue.try_send((path, tx)).unwrap();
            Box::pin(async move {
                drift_core::v1::ChildProbeResult {
                    outcome: rx
                        .recv()
                        .await
                        .ok()
                        .map(drift_core::v1::child_probe_result::Outcome::HasChildren),
                }
            })
        });
    });
    let children = (0..48).map(|i| DirectoryEntry {
        directory: true,
        ..entry(i, &format!("d{i:02}"))
    });
    scan(&app, children.chain([entry(48, "file.txt")]).collect());
    cx.run_until_parked();
    let root = PathBuf::from(LOCAL);
    let (first, release) = probes.try_recv().unwrap();
    let (second, wait) = probes.try_recv().unwrap();
    assert_eq!(first, root.join("d00"));
    assert_eq!(second, root.join("d01"));
    assert!(probes.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).active().rows.len(), 49);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        app.requests.is_empty(),
        "expansion reuses the completed tab"
    );
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.hover("place-9", cx);
        assert!(w.within("toggle-9").find("place-icon").visible());
        assert!(!w.within("toggle-9").find("place-arrow").visible());
    })
    .unwrap();
    release.try_send(false).unwrap();
    cx.run_until_parked();
    let (hovered, answer) = probes.try_recv().unwrap();
    assert_eq!(hovered, root.join("d06"));
    answer.try_send(true).unwrap();
    cx.run_until_parked();
    let (third, busy) = probes.try_recv().unwrap();
    assert_eq!(third, root.join("d02"));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.hover("place-9", cx);
        assert!(w.within("toggle-9").find("place-arrow").visible());
        w.hover("place-3", cx);
        assert!(w.try_find("toggle-3").is_none());
        assert!(w.within("place-3").find("place-icon").visible());
        w.hover("path", cx);
        w.scroll(
            "places",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-690.))),
            cx,
        );
        w.render_frame(cx);
    })
    .unwrap();
    wait.try_send(false).unwrap();
    cx.run_until_parked();
    let (visible, visible_reply) = probes.try_recv().unwrap();
    cx.update(|cx| {
        let tree = &app.view.read(cx).tree;
        let viewport = tree.layout.scroll.bounds();
        let bounds = |path: &PathBuf| {
            let (id, _) = tree.paths.iter().find(|(_, p)| *p == path).unwrap();
            let index = tree.state.read(cx).index_of(id).unwrap();
            tree.layout.visible_bounds(index).unwrap()
        };
        assert!(bounds(&root.join("d03")).bottom() <= viewport.top());
        let row = bounds(&visible);
        assert!(
            row.bottom() > viewport.top() && row.top() < viewport.bottom(),
            "{visible:?} {row:?} {viewport:?}"
        );
    });
    let mut seen = std::collections::HashSet::from([first, second, hovered, third, visible]);
    busy.try_send(false).unwrap();
    visible_reply.try_send(false).unwrap();
    cx.run_until_parked();
    while let Ok((path, reply)) = probes.try_recv() {
        assert!(seen.insert(path), "a folder must only be checked once");
        reply.try_send(false).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(seen.len(), 48);
    assert!(app.requests.is_empty());
}

#[gpui_kit::test]
fn empty_branches_hide_the_arrow_only_after_success_and_refresh_allows_retry(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (root, reply) = app.requests.try_recv().unwrap();
    for complete in [false, true] {
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: root.request_id,
                entries: if complete {
                    vec![]
                } else {
                    vec![entry(1, "file")]
                },
                complete,
            }))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.hover("place-1", cx);
            if complete {
                assert!(w.try_find("toggle-1").is_none());
                assert!(w.try_find("place-arrow").is_none());
                assert!(w.find("place-icon").visible());
                let tree = app.view.read(cx).tree.state.read(cx);
                assert!(!tree.entry(0).unwrap().is_expanded() && tree.entry(1).is_none());
                w.click("place-icon", cx);
                assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
            } else {
                assert_eq!(w.find("toggle-1").expanded(), Some(true));
            }
        })
        .unwrap();
    }
    cx.run_until_parked();
    let _navigation = app.requests.try_recv().unwrap();
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("f5", cx);
        w.render_frame(cx);
        assert_eq!(w.find("toggle-1").expanded(), Some(false));
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let _refresh = app.requests.try_recv().unwrap();
    let (_, retry) = app.requests.try_recv().unwrap();
    assert!(app.requests.is_empty());
    retry
        .try_send(Err(drift_core::v1::DirectoryError::AccessDenied))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("toggle-1").expanded(), Some(true));
        let tree = app.view.read(cx).tree.state.read(cx);
        assert!(tree.entry(1).unwrap().is_disabled());
    })
    .unwrap();
}

fn expand_two_levels(cx: &mut TestAppContext, app: &Fixture) {
    for toggle in ["toggle-1", "toggle-7"] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click(toggle, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (request, reply) = app.requests.try_recv().unwrap();
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries: (0..48)
                    .map(|i| DirectoryEntry {
                        directory: true,
                        ..entry(i, &format!("Folder{i:02}"))
                    })
                    .collect(),
                complete: true,
            }))
            .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn paste_updates_the_expanded_branch_without_collapsing_surviving_children(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    expand_two_levels(cx, &app);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.right_click("place-1", cx);
        w.render_frame(cx);
        let paste = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_PASTE))
            .bounds();
        w.click_at(
            "popup-menu",
            paste.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
    })
    .unwrap();
    let (request, send) = app.transfers.try_recv().unwrap();
    assert_eq!(request, paste_request(LOCAL, None));
    send.try_send(drift_core::v1::TransferResult {
        result: Some(ActionResult::completed()),
        ..Default::default()
    })
    .unwrap();
    cx.run_until_parked();
    let (scan, reply) = app.requests.try_recv().unwrap();
    assert_eq!(scan.location, Some(filesystem::location(LOCAL.as_ref())));
    assert!(app.requests.is_empty());
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: scan.request_id,
            complete: true,
            entries: ["Added", "Folder04"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| DirectoryEntry {
                    directory: true,
                    ..entry(i as u64, name)
                })
                .collect(),
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let tree = &app.view.read(cx).tree;
        assert_eq!(
            tree.state.read(cx).entry(1).unwrap().item().label.as_ref(),
            "Added"
        );
        assert_eq!(w.find("toggle-7").expanded(), Some(true));
        assert_eq!(tree.paths.len(), 1 + 2 + 48);
    })
    .unwrap();
}

#[gpui_kit::test]
fn sticky_parents_scroll_through_and_collapse_in_place(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    expand_two_levels(cx, &app);
    cx.update_window(app.window.into(), |_, w, cx| {
        let delta = |y| gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(y)));
        w.render_frame(cx);
        let root = w.find("toggle-1").bounds();
        assert!(w.try_find("sticky-1").is_none());
        w.scroll("places", delta(-335.), cx);
        w.render_frame(cx);
        let parent = w.find("sticky-7").bounds();
        assert_eq!(w.find("sticky-1").bounds().top(), root.top());
        assert_eq!(parent.top(), root.bottom());
        w.hover("path", cx);
        assert!(w.within("sticky-1").find("place-arrow").visible());
        assert!(w.within("sticky-7").find("place-arrow").visible());
        assert!(!w.within("sticky-7").find("place-icon").visible());
        // The previous sibling must be below its fixed parent, not behind it.
        w.press("up", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).tree.state.read(cx).selected_index(),
            Some(4)
        );
        assert!(w.find("toggle-6").bounds().top() >= root.bottom());
        w.scroll("places", delta(-300.), cx);
        w.render_frame(cx);
        let scroll = app.view.read(cx).tree.layout.scroll.clone();
        let before = scroll.offset().y;
        w.scroll("sticky-7", delta(-80.), cx);
        w.render_frame(cx);
        assert!(scroll.offset().y < before);
        assert_eq!(w.find("sticky-7").bounds(), parent);
        w.scroll("sticky-1", delta(-1250.), cx);
        w.render_frame(cx);
        assert!(w.try_find("sticky-7").is_none());
        w.scroll("sticky-1", delta(1250.), cx);
        w.render_frame(cx);
        assert_eq!(w.find("sticky-7").bounds(), parent);
        let arrow = w.within("sticky-7").find("toggle-7").bounds();
        w.click_at("sticky-7", arrow.center() - parent.origin, cx);
        w.render_frame(cx);
        assert!(w.try_find("sticky-7").is_none());
        assert_eq!(w.find("toggle-7").expanded(), Some(false));
        assert_eq!(w.find("toggle-7").bounds().top(), parent.top());
        assert_eq!(app.view.read(cx).tree.paths.len(), 49);
        w.click_at("sticky-1", root.center() - root.origin, cx);
        w.render_frame(cx);
        assert!(w.try_find("sticky-1").is_none());
        assert_eq!(w.find("toggle-1").expanded(), Some(false));
        assert_eq!(w.find("toggle-1").bounds(), root);
        assert_eq!(app.view.read(cx).tree.paths.len(), 1);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn sticky_parents_keep_the_nearest_branch_in_a_short_pane(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    expand_two_levels(cx, &app);
    // Half the viewport fits either parent individually, but not their stack.
    cx.simulate_window_resize(app.window.into(), size(px(800.), px(200.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let top = w.find("toggle-1").bounds().top();
        w.scroll(
            "places",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-335.))),
            cx,
        );
        w.render_frame(cx);
        assert!(w.try_find("sticky-1").is_none());
        assert_eq!(w.find("sticky-7").bounds().top(), top);
        w.double_click("place-7", cx);
        w.render_frame(cx);
        assert_eq!(
            app.view.read(cx).path(),
            PathBuf::from(LOCAL).join("Folder04")
        );
        assert_eq!(w.find("toggle-7").expanded(), Some(false));
        assert!(w.find("toggle-7").bounds().top() >= w.find("sticky-1").bounds().bottom());
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(app.requests.len(), 1);
}

#[gpui_kit::test]
fn typing_selects_in_the_clicked_list_without_opening_or_expanding(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\other"]);
    let _initial = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("toggle-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (request, reply) = app.requests.try_recv().unwrap();
    let mut folders: Vec<_> = (0..50)
        .map(|i| DirectoryEntry {
            directory: true,
            ..entry(i, &format!("Folder{i:02}"))
        })
        .collect();
    folders.push(DirectoryEntry {
        directory: true,
        ..entry(50, "한글")
    });
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: folders,
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("place-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (request, reply) = app.requests.try_recv().unwrap();
    let mut files: Vec<_> = (0..50).map(|i| entry(i, &format!("a{i:02}"))).collect();
    files.extend([entry(51, "Zulu"), entry(52, "Zed"), entry(53, "한글.txt")]);
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: files,
            complete: false,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let tree = app.view.read(cx).tree.state.clone();
        w.render_frame(cx);
        w.input("한", cx);
        assert_eq!(tree.read(cx).selected_index(), Some(51));
        assert!(!tree.read(cx).selected_item().unwrap().is_expanded());
        let bounds = w.find("place-53").bounds();
        assert!(bounds.bottom() <= w.find("places").bounds().bottom());
        w.input("F", cx);
        assert_eq!(tree.read(cx).selected_index(), Some(1));
        assert!(w.find("place-3").bounds().top() >= w.find("toggle-1").bounds().bottom());
        w.input("older39", cx);
        assert_eq!(tree.read(cx).selected_index(), Some(40));
        assert!(app.view.read(cx).active().selection.ordinals.is_empty());

        w.click(("entry", 0_u64), cx);
        w.press("shift-z", cx);
        let selected = |cx: &gpui_kit::App| app.view.read(cx).active().selection.single();
        assert_eq!(selected(cx), Some(52));
        assert!(
            w.find(("entry", 52_u64)).bounds().bottom() <= w.find("entry-area").bounds().bottom()
        );
    })
    .unwrap();

    // A second Z must advance past Zed even when its display index changed.
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![entry(54, "Bravo")],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        let tree = app.view.read(cx).tree.state.clone();
        let selected = |cx: &gpui_kit::App| app.view.read(cx).active().selection.single();
        w.render_frame(cx);
        assert_eq!(selected(cx), Some(52));
        w.press("z", cx);
        assert_eq!(selected(cx), Some(51));
        w.press("z", cx);
        assert_eq!(selected(cx), Some(52));
        w.input("u", cx);
        assert_eq!(selected(cx), Some(51));
        w.input("한", cx);
        assert_eq!(selected(cx), Some(53));
        w.press("x", cx);
        assert_eq!(selected(cx), Some(53));
        w.press("ctrl-l", cx);
        w.input("a", cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), "a");
        assert_eq!(selected(cx), Some(53));
        assert_eq!(tree.read(cx).selected_index(), Some(40));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert!(app.requests.is_empty() && app.opened.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn server_shares_have_short_names_and_typing_stays_at_one_level(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let _initial = app.requests.try_recv().unwrap();
    let server = PathBuf::from(r"\\host\");
    let share = server.join("amsys");
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            view.put_shortcut(&server, 0, cx);
            view.put_shortcut(&share, 1, cx);
            view.put_shortcut(r"D:\".as_ref(), 2, cx);
        })
    });
    // The same share appears both in the server and in the top-level shortcuts.
    for (toggle, folders) in [
        ("toggle-2", &["alpha", "amsys", "Data"][..]),
        ("toggle-6", &["AChild", "Deep"][..]),
    ] {
        cx.update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click(toggle, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (request, reply) = app.requests.try_recv().unwrap();
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries: folders
                    .iter()
                    .enumerate()
                    .map(|(i, name)| DirectoryEntry {
                        directory: true,
                        ..entry(i as u64, name)
                    })
                    .collect(),
                complete: true,
            }))
            .unwrap();
        cx.run_until_parked();
    }
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let tree = app.view.read(cx).tree.state.clone();
        let chosen = |cx: &gpui_kit::App| tree.read(cx).selected_item().unwrap().label.clone();
        // An open folder searches its own children. A closed child searches
        // its siblings and cannot jump to the drive or to the other share.
        w.press("d", cx);
        assert_eq!(chosen(cx).as_ref(), "Deep");
        w.press("escape", cx);
        w.press("a", cx);
        assert_eq!(chosen(cx).as_ref(), "AChild");
        w.press("up", cx);
        w.press("up", cx);
        assert_eq!(chosen(cx).as_ref(), r"\\host\");
        w.press("a", cx);
        assert_eq!(chosen(cx).as_ref(), "alpha");
        w.press("a", cx);
        assert_eq!(chosen(cx).as_ref(), "amsys");
        assert_eq!(tree.read(cx).selected_index(), Some(5));
        w.press("d", cx);
        assert_eq!(chosen(cx).as_ref(), "Data");
        w.press("w", cx);
        assert_eq!(chosen(cx).as_ref(), "Data");
        w.press("down", cx);
        w.press("d", cx);
        assert_eq!(chosen(cx).as_ref(), r"D:\");
        assert!(app.requests.is_empty());
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));

        let drive = w.within("place-4");
        assert_eq!(drive.find("place-title").label(), Some(r"D:\"));
        assert_eq!(w.find("place-4").bounds().size.height, px(38.));
        for row in ["place-2", "place-7"] {
            assert!(w.within(row).try_find("place-parent").is_none());
            assert_eq!(w.find(row).bounds().size.height, px(26.));
        }
        let title = w.within("place-3").find("place-title");
        let hint = w.within("place-3").find("place-parent");
        assert_eq!(title.label(), Some("amsys"));
        assert_eq!(hint.label(), Some(r"\\host\"));
        assert_eq!(title.bounds().left(), hint.bounds().left());
        assert_eq!(title.bounds().bottom() - hint.bounds().top(), px(2.));
        let row = w.find("place-3").bounds();
        assert!(title.bounds().top() >= row.top() && hint.bounds().bottom() <= row.bottom());
        assert_eq!(row.size.height, px(38.));
        assert_eq!(row.bottom(), w.find("place-4").bounds().top());
        let tab = app.view.read(cx).session.active_tab_id;
        let tab_parent = w.find(("tab-parent", tab)).bounds();
        let tab_title = w.find(("tab-title", tab)).bounds();
        assert_eq!(title.bounds().size.height, tab_title.size.height);
        assert_eq!(hint.bounds().size.height, tab_parent.size.height);
        w.click("place-7", cx);
        assert_eq!(app.view.read(cx).path(), share);
    })
    .unwrap();
}

#[gpui_kit::test]
fn contents_sort_files_before_folders_in_both_directions(cx: &mut TestAppContext) {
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
    send(
        vec![
            DirectoryEntry {
                size_bytes: Some(9),
                modified_unix_ms: Some(3),
                ..entry(2, "item2.txt")
            },
            DirectoryEntry {
                directory: true,
                size_bytes: None,
                modified_unix_ms: Some(2),
                ..entry(10, "item10")
            },
        ],
        false,
    );
    cx.run_until_parked();
    let order = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            app.view
                .read(cx)
                .active()
                .rows
                .iter()
                .map(|row| row.ordinal)
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(order(cx), [2, 10]);
    send(
        vec![
            DirectoryEntry {
                size_bytes: Some(3),
                modified_unix_ms: Some(1),
                ..entry(20, "item20.txt")
            },
            DirectoryEntry {
                directory: true,
                size_bytes: None,
                modified_unix_ms: Some(4),
                ..entry(1, "item1")
            },
        ],
        true,
    );
    cx.run_until_parked();
    assert_eq!(order(cx), [2, 20, 1, 10]);
    for (header, expected) in [
        ("sort-name", [20, 2, 10, 1]),
        ("sort-modified", [20, 2, 10, 1]),
        ("sort-modified", [2, 20, 1, 10]),
        ("sort-size", [20, 2, 1, 10]),
        ("sort-size", [2, 20, 10, 1]),
    ] {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(header, cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(order(cx), expected, "{header}");
    }
}

#[gpui_kit::test]
fn virtual_rows_align_with_headers_regardless_of_filename_length(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    let mut entries = vec![entry(0, "a"), entry(1, &"긴 이름".repeat(60))];
    entries.extend((2..1000).map(|i| entry(i, &format!("힣{i}"))));
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries,
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        for (header, field) in [("sort-modified", "modified"), ("sort-size", "size")] {
            let target = window.find(header).bounds();
            for id in [0_u64, 1] {
                let cell = window.find((field, id)).bounds();
                assert_eq!(cell.left(), target.left(), "{field} column of row {id}");
                assert_eq!(cell.right(), target.right(), "{field} column of row {id}");
            }
        }
        assert!(window.try_find(("entry", 999_u64)).is_none());
        let name = window.find("sort-name").bounds();
        let modified = window.find("sort-modified").bounds();
        let size = window.find("sort-size").bounds();
        assert_eq!(modified.left(), name.right());
        assert_eq!(size.left(), modified.right());

        let area = window.find("entry-area").bounds();
        let header = window.find("sort-size").bounds();
        let track_left = area.right() - gpui_kit::base::Scrollbar::width();
        assert!(
            header.right() <= track_left,
            "{header:?} overlaps track at {track_left:?}"
        );
        assert_eq!(area.right(), window.viewport_size().width);
        let value = window.find(("entry-size", 0_u64)).bounds();
        assert_eq!(value.right(), header.right());

        // The size is clickable. Dragging the thumb must not start a new selection.
        window.click(("entry-size", 0_u64), cx);
        window.scroll(
            "entry-area",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-180.))),
            cx,
        );
        window.render_frame(cx);
        let list = app.view.read(cx).active().scroll.clone();
        let scroll = list.0.borrow().base_handle.clone();
        let before = scroll.offset().y;
        assert!(before < px(0.));
        let thumb = gpui_kit::point((track_left + area.right()) * 0.5, area.top() + px(20.));
        let end = gpui_kit::point(thumb.x, area.center().y);
        window.pointer_move(thumb, None, cx);
        window.pointer_down(thumb, MouseButton::Left, cx);
        window.pointer_move(end, Some(MouseButton::Left), cx);
        window.pointer_up(end, MouseButton::Left, cx);
        window.render_frame(cx);
        assert!(scroll.offset().y < before);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
        assert_eq!(scroll.bounds().right(), track_left);
        assert!(header.right() < scroll.bounds().right());
        assert_eq!(window.find("sort-size").bounds(), header);
    })
    .unwrap();
}

#[gpui_kit::test]
fn file_columns_share_settings_and_long_names_expand_without_reflow(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme;

    let app = open(cx, &[LOCAL]);
    scan(
        &app,
        vec![
            entry(1, "a...b.txt"),
            entry(2, "b.txt"),
            entry(3, &format!("{}.txt", "long-name-".repeat(9))),
        ],
    );
    cx.run_until_parked();
    let (default_width, default_label_width) = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            let date = w.find("sort-modified").bounds();
            let size = w.find("sort-size").bounds();
            assert!(w.try_find(("file-name-omission", 1_u64)).is_none());
            let marker = w.find(("file-name-omission", 3_u64));
            assert!(marker.visible());
            let marker = marker.bounds();
            let scale = w.scale_factor();
            let paper = cx.theme().background;
            let quads = w.painted_quads();
            for (edge_x, ramp_x) in [
                (marker.left() - px(0.5), marker.left() - px(12.5)),
                (marker.right() + px(0.5), marker.right() + px(12.5)),
            ] {
                let edge = gpui_kit::point(edge_x, marker.center().y).scale(scale);
                assert!(quads.iter().any(|quad| {
                    quad.bounds.size.width == px(1.).scale(scale)
                        && quad.bounds.contains(&edge)
                        && quad.background.as_solid() == Some(paper)
                }));
                let ramp = gpui_kit::point(ramp_x, marker.center().y).scale(scale);
                let ramp_quads = quads
                    .iter()
                    .filter(|quad| {
                        quad.bounds.contains(&ramp) && quad.background.as_solid().is_none()
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    ramp_quads.len(),
                    2,
                    "expected overlapping filename fade ramps at {ramp:?}: {ramp_quads:?}"
                );
                assert!(
                    ramp_quads
                        .iter()
                        .all(|quad| { quad.bounds.size.width <= px(23.).scale(scale) })
                );
            }
            assert!(w.try_find(("expanded-file-name", 3_u64)).is_none());
            w.hover(("file-name-text", 1_u64), cx);
            w.render_frame(cx);
            assert!(w.try_find(("expanded-file-name", 1_u64)).is_none());
            let cell = w.find(("file-name-cell", 3_u64)).bounds();
            let label = w.find(("file-name-text", 3_u64)).bounds();
            let icon = gpui_kit::point(cell.left() + px(14.), cell.center().y);
            let row_gutter = gpui_kit::point(label.center().x, cell.top() + px(1.));
            w.pointer_move(icon, None, cx);
            w.render_frame(cx);
            let expanded = w.find(("expanded-file-name", 3_u64)).bounds();
            assert!(expanded.right() > date.left());
            assert_eq!(expanded.top(), label.top());
            assert_eq!(w.find("sort-size").bounds(), size);
            w.pointer_move(row_gutter, None, cx);
            w.render_frame(cx);
            assert!(w.find(("expanded-file-name", 3_u64)).visible());
            w.pointer_move(gpui_kit::point(date.center().x, cell.center().y), None, cx);
            w.render_frame(cx);
            assert!(w.try_find(("expanded-file-name", 3_u64)).is_none());

            let width = w.find("sort-name").bounds().size.width;
            let label_width = w.find(("file-name-text", 3_u64)).bounds().size.width;
            w.right_click("sort-name", cx);
            (width, label_width)
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("down", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.try_find("sort-modified").is_none());
        assert_eq!(
            w.find("sort-size").bounds().left(),
            w.find("sort-name").bounds().right(),
        );
        assert!(
            app.view
                .read(cx)
                .settings
                .values
                .file_columns
                .unwrap()
                .hide_modified
        );
        assert!(app.menus.is_empty());

        w.click("settings", cx);
        w.render_frame(cx);
        w.click("show-file-modified", cx);
        assert!(w.try_find(("file-name-extra-width", 0_u32)).is_none());
        w.click(("file-name-extra-width", 64_u32), cx);
        w.click("back-to-files", cx);
        w.render_frame(cx);
        let date = w.find("sort-modified").bounds();
        let name = w.find("sort-name").bounds();
        let size = w.find("sort-size").bounds();
        assert_eq!(name.size.width - default_width, px(56.));
        assert_eq!(
            w.find(("file-name-text", 3_u64)).bounds().size.width - default_label_width,
            px(56.),
        );
        assert_eq!(date.left(), name.right());
        assert_eq!(size.left(), date.right());
        assert_eq!(w.find(("modified", 1_u64)).bounds().left(), date.left());
        assert_eq!(w.find(("size", 1_u64)).bounds().left(), size.left());
        assert!(
            !app.view
                .read(cx)
                .settings
                .values
                .file_columns
                .unwrap()
                .hide_modified
        );
        assert!(w.try_find(("expanded-file-name", 3_u64)).is_none());

        let handle = w.find("resize-sort-name").bounds().center();
        w.drag(handle, handle + gpui_kit::point(px(40.), px(0.)), cx);
        w.render_frame(cx);
        assert!(w.find("sort-modified").bounds().left() > date.left());
        assert!(
            app.view
                .read(cx)
                .settings
                .columns_for(&app.view.read(cx).active().folder_key)
                .name_width
                .is_some()
        );
        w.double_click("resize-sort-name", cx);
        w.render_frame(cx);
        assert_eq!(w.find("sort-modified").bounds(), date);
    })
    .unwrap();

    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let name = w.find("sort-name").bounds();
        let size = w.find("sort-size").bounds();
        let first_metadata = w
            .try_find("sort-modified")
            .map_or(size, |date| date.bounds());
        let right = w.find("entry-area").bounds().right() - gpui_kit::base::Scrollbar::width();
        assert_eq!(first_metadata.left(), name.right());
        assert!(size.size.width >= px(60.) && size.right() <= right);
        assert_eq!(
            app.view
                .read(cx)
                .settings
                .values
                .file_columns
                .unwrap()
                .auto_name_extra_width,
            Some(64)
        );
    })
    .unwrap();
}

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
            w.click(("entry", 0_u64), cx);
            w.scroll(
                "entry-area",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-180.))),
                cx,
            );
            w.render_frame(cx);
            let before = app.view.read(cx);
            let scroll = before.active().scroll.0.borrow().base_handle.offset();
            assert!(scroll.y < px(0.));
            let original = (before.session.active_tab().unwrap().clone(), scroll);
            let list = w.find("tabs").bounds();
            let folder = w.find(("tab", before.session.tabs[0].id)).bounds();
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
            assert!(app.view.read(cx).address_hover.is_none());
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
            assert_eq!(app.view.read(cx).session.tabs.len(), 2);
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
        assert_eq!(view.session.active_tab(), Some(&original.0));
        assert_eq!(view.active().selection.single(), Some(0));
        assert_eq!(
            view.active().scroll.0.borrow().base_handle.offset(),
            original.1
        );
        assert_eq!(view.address.read(cx).value().as_ref(), LOCAL);
        assert!(matches!(view.session.tabs[0].load, Some(Load::Ready(_))));
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn internal_uris_never_become_folder_requests(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (_request, _pending) = app.requests.try_recv().unwrap();
    cx.simulate_window_resize(app.window.into(), size(px(540.), px(320.)));
    let original = cx.update(|cx| app.view.read(cx).session.clone());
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
            app.view.read(cx).notice,
            Some(crate::explorer::Notice::Error(_))
        ));
        w.press("escape", cx);
        assert_eq!(app.view.read(cx).address.read(cx).value().as_ref(), uri);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.find("settings").visible());
        assert_eq!(app.view.read(cx).session, original);
        assert!(app.requests.is_empty());
        let footer = w.find("settings").bounds();
        w.press("shift-f1", cx);
        assert!(app.view.read(cx).page.is_none());
        w.press("f1", cx);
        w.render_frame(cx);
        assert_eq!(w.find(uri).selected(), Some(true));
        w.click("toolbar-back", cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).session, original);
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
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert!(view.page.is_none());
        assert_eq!(view.path(), PathBuf::from(r"C:\work\reports"));
        assert_eq!(view.session.active_tab().unwrap().history.len(), 2);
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
        assert_eq!(app.view.read(cx).session.tabs.len(), 2);
        assert_eq!(app.view.read(cx).session.tabs[0].history.len(), 2);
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
            w.click("backdrop-mica-alt", cx);
            w.render_frame(cx);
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
        w.click("drift://settings/tabs", cx);
        w.click("tab-numbers", cx);
        w.click("close-buttons", cx);
        w.press("alt-left", cx);
        w.render_frame(cx);
        let first = app.view.read(cx).session.tabs[0].id;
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
fn address_bar_distinguishes_server_from_share(cx: &mut TestAppContext) {
    let original = r"\\host\공유 자료\3274";
    let app = open(cx, &[original]);
    cx.update_window(app.window.into(), |_, w, cx| {
        for (component, expected) in [("공유 자료", r"\\host\공유 자료"), (r"\\host", r"\\host\")]
        {
            w.render_frame(cx);
            let start = original.find(component).unwrap();
            let range = start..start + component.len();
            let input = app.view.read(cx).address.read(cx);
            let center = input.range_to_bounds(&range).unwrap().center();
            let offset = center - w.find("path").bounds().origin;
            w.simulate_mouse_move(center, cx);
            assert_eq!(app.view.read(cx).address_hover.as_ref(), Some(&range));
            w.click_at("path", offset, cx);
            assert_eq!(app.view.read(cx).path(), PathBuf::from(expected));
        }
        w.press("alt-left", cx);
        w.press("alt-left", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(original));
    })
    .unwrap();
}

#[gpui_kit::test]
fn path_links_and_mouse_history_distinguish_parent_from_previous(cx: &mut TestAppContext) {
    let original = r"C:\업무\설계\도면";
    let app = open(cx, &[original]);
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let range = original.find("업무").unwrap()..r"C:\업무".len();
        let input = app.view.read(cx).address.read(cx);
        let part = input.range_to_bounds(&range).unwrap().center();
        let offset = part - window.find("path").bounds().origin;
        window.simulate_mouse_move(part, cx);
        assert_eq!(app.view.read(cx).address_hover.as_ref(), Some(&range));
        window.click_at("path", offset, cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무"));
        let side = |dir| ClickOptions::new().with_button(MouseButton::Navigate(dir));
        window.click_with_options("path", side(NavigationDirection::Back), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(original));
        window.click_with_options("path", side(NavigationDirection::Forward), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무"));
        window.press("alt-left", cx);
        window.press("alt-up", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무\설계"));
        window.press("alt-left", cx);
        window.press("alt-right", cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\업무\설계"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn copy_uses_committed_location_and_tabs_stay_interactive_during_a_scan(cx: &mut TestAppContext) {
    let shared = r"\\fileserver\공유자료\승인 도면";
    let app = open(cx, &[LOCAL, shared]);
    let (local, tx) = app.requests.try_recv().unwrap();
    let (_remote, _blocked) = app.requests.try_recv().unwrap();
    tx.try_send(Ok(DirectoryBatch {
        request_id: local.request_id,
        entries: vec![entry(0, "notes")],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    assert!(!app.busy_after_ms(cx, 0));
    assert!(app.busy_after_ms(cx, 250));
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let text = |cx: &gpui_kit::App| {
            app.view
                .read(cx)
                .address
                .read(cx)
                .range_to_bounds(&(0..shared.len()))
                .unwrap()
        };
        let before = text(cx);
        assert!(!window.find("copy").visible());
        // Enter from the empty end of the bar without crossing the path.
        let bar = window.find("path-bar").bounds();
        let title = window.find("title-bar").bounds();
        assert_eq!(title.size.height, px(48.));
        assert_eq!(bar.size.height, px(32.));
        assert_eq!(bar.left() - window.find("tabs").bounds().right(), px(10.));
        assert_eq!(
            window.find("window-controls").bounds().left() - bar.right(),
            px(10.)
        );
        // The frame has a 1px border and a single 12px inset.
        assert_eq!(before.left() - bar.left(), px(13.));
        assert!(before.top() > bar.top() && before.bottom() < bar.bottom());
        window.simulate_mouse_move(gpui_kit::point(bar.right() - px(3.), bar.center().y), cx);
        window.render_frame(cx);
        let copy = window.find("copy");
        assert!(copy.visible());
        assert_eq!(copy.bounds().size, size(px(24.), px(24.)));
        assert!(copy.bounds().top() > bar.top() && copy.bounds().bottom() < bar.bottom());
        let gap = copy.bounds().left() - before.right();
        assert!((gap - px(6.)).abs() <= px(0.5), "gap: {gap:?}");
        assert_eq!(before, text(cx));
        window.simulate_mouse_move(before.center(), cx);
        window.render_frame(cx);
        assert!(window.find("copy").visible());
        assert_eq!(window.find("copy").bounds(), copy.bounds());
        window.simulate_mouse_move(
            gpui_kit::point(before.right() + gap / 2., before.center().y),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find("copy").visible());
        window.hover("copy", cx);
        assert!(window.find("copy").visible());
        window.hover("new", cx);
        assert!(!window.find("copy").visible());
        window.press("ctrl-l", cx);
        window.input(r"C:\unsent", cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            r"C:\unsent"
        );
        assert!(window.try_find("copy").is_none());
        window.press("escape", cx);
        window.simulate_mouse_move(text(cx).center(), cx);
        window.render_frame(cx);
        window.click("copy", cx);
        assert_eq!(*app.copied.borrow(), [PathBuf::from(shared)]);
        let check = window.find("copy");
        assert_eq!(
            check.label(),
            Some(app.view.read(cx).locale.text(text::PATH_COPY_DONE))
        );
        assert_eq!(check.bounds(), copy.bounds());
        window.press("ctrl-1", cx);
        window.render_frame(cx);
        assert!(!app.view.read(cx).progress.visible);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert!(window.try_find(("entry", 0_u64)).is_some());
        window.press("ctrl-2", cx);
        let active = app.view.read(cx).session.active_tab().unwrap();
        assert!(matches!(active.load, Some(Load::Pending(_))));
    })
    .unwrap();
}

#[gpui_kit::test]
fn confirming_a_lossy_address_does_not_redirect_navigation_or_copy(cx: &mut TestAppContext) {
    use std::os::windows::ffi::OsStringExt;
    let name = std::ffi::OsString::from_wide(&[0x61, 0xd800]);
    let original = PathBuf::from(LOCAL)
        .join("한글 작업 폴더".repeat(24))
        .join(name);
    let app = open(cx, std::slice::from_ref(&original));
    let (initial, _pending) = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-l", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let input = app.view.read(cx).address.read(cx);
        let end = input.text().len();
        let last = input.range_to_bounds(&(end..end)).unwrap();
        window.hover("path", cx);
        let copy = window.find("copy");
        assert!(copy.visible());
        assert!(copy.bounds().left() >= last.right());
        assert!(copy.bounds().right() <= window.find("path-bar").bounds().right() - px(12.));
        window.click("copy", cx);
        assert_eq!(app.view.read(cx).path(), original);
        assert_eq!(
            app.copied.borrow().as_slice(),
            std::slice::from_ref(&original)
        );
    })
    .unwrap();
    let (refresh, _) = app.requests.try_recv().unwrap();
    assert_ne!(initial.request_id, refresh.request_id);
    assert_eq!(
        filesystem::path(refresh.location.as_ref().unwrap()),
        Some(original)
    );
}

#[gpui_kit::test]
fn dragging_whitespace_in_a_full_list_selects_rows_instead_of_carrying_files(
    cx: &mut TestAppContext,
) {
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    tx.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        complete: true,
        entries: (0..100)
            .map(|id| entry(id, &format!("file{id}.txt")))
            .collect(),
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let row = w.find(("entry", 1_u64)).bounds();
        let name = w.find(("entry-name", 1_u64)).bounds();
        let from = gpui_kit::point(name.right() + px(12.), row.center().y);
        let to = w.find(("entry", 5_u64)).bounds().center();
        assert!(row.contains(&from));
        let wheel = |position, rows: f32| {
            gpui_kit::ScrollEvent {
                position,
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                    px(0.),
                    row.size.height * rows,
                )),
                ..Default::default()
            }
            .to_platform_input()
        };
        w.pointer_move(from, None, cx);
        w.pointer_down(from, MouseButton::Left, cx);
        w.pointer_move(to, Some(MouseButton::Left), cx);
        assert!(!cx.has_active_drag());
        assert_eq!(w.find("selection-area").bounds().top(), from.y);
        // No pointer motion between wheel events. The anchor leaves the
        // viewport, then the range shrinks when the wheel reverses.
        for (rows, top) in [(-32., 32_u64), (12., 20_u64)] {
            w.dispatch_event(wheel(to, rows), cx);
            w.render_frame(cx);
            assert_eq!(w.find(("entry", top)).selected(), Some(true));
            assert_eq!(w.find(("entry", top + 5)).selected(), Some(true));
            assert_eq!(w.find(("entry", top + 6)).selected(), Some(false));
            let rect = w.find("selection-area").bounds();
            assert_eq!(rect.top(), w.find("entry-area").bounds().top());
            assert_eq!(rect.bottom(), to.y);
        }
        w.pointer_up(to, MouseButton::Left, cx);
        let selected = &app.view.read(cx).active().selection;
        assert_eq!(selected.ordinals, (1..=25).collect::<Vec<_>>());
        assert_eq!((selected.anchor, selected.cursor), (Some(1), Some(25)));

        // Begin in a scrolled list and use only the wheel before releasing.
        let at = gpui_kit::point(from.x, to.y);
        w.pointer_move(at, None, cx);
        w.pointer_down(at, MouseButton::Left, cx);
        w.dispatch_event(wheel(at, 20.), cx);
        w.pointer_up(at, MouseButton::Left, cx);
        let selected = &app.view.read(cx).active().selection;
        assert_eq!(selected.ordinals, (5..=25).collect::<Vec<_>>());
        assert_eq!((selected.anchor, selected.cursor), (Some(25), Some(5)));
        assert!(app.opened.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn area_selection_and_carrying_a_group_keep_distinct_targets(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    tx.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![
            DirectoryEntry {
                directory: true,
                ..entry(7, "A")
            },
            entry(0, "B.txt"),
            entry(3, "C.txt"),
        ],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let select = |control, shift| {
            ClickOptions::new().with_modifiers(gpui_kit::Modifiers {
                control,
                shift,
                ..Default::default()
            })
        };
        let selected = |cx: &gpui_kit::App| app.view.read(cx).active().selection.ordinals.clone();
        w.click(("entry", 7_u64), cx);
        w.click_with_options(("entry", 0_u64), select(false, true), cx);
        assert_eq!(selected(cx), [0, 3, 7]);
        let range = &app.view.read(cx).active().selection;
        assert_eq!((range.anchor, range.cursor), (Some(7), Some(0)));
        w.click_with_options(("entry", 3_u64), select(true, false), cx);
        assert_eq!(selected(cx), [0, 7]);

        let down = |position| {
            MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input()
        };
        let motion = |position| {
            gpui_kit::MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }
            .to_platform_input()
        };
        let up = |position| {
            MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input()
        };
        // A single-letter name still has room to grab beyond its last glyph.
        let row = w.find(("entry", 7_u64)).bounds();
        let from = gpui_kit::point(row.left() + px(76.), row.center().y);
        let sidebar = w.find("places").bounds().center();
        w.simulate_mouse_move(from, cx);
        w.dispatch_event(down(from), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(from + gpui_kit::point(px(0.), px(12.))), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(sidebar), cx);
        w.render_frame(cx);
        assert!(cx.has_active_drag() && w.try_find("shortcut-gap").is_none());
        w.find("carried-entries");
        assert!(cx.try_global::<OfferedFiles>().is_none());
        w.dispatch_event(motion(gpui_kit::point(px(-4.), from.y)), cx);
        assert_eq!(
            cx.global::<OfferedFiles>().0.entries(),
            &[
                (PathBuf::from(r"C:\work\B.txt"), false),
                (PathBuf::from(r"C:\work\A"), true),
            ]
        );
        w.dispatch_event(up(sidebar), cx);
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
        assert_eq!(selected(cx), [0, 7]);

        let blank = w.find("entry-area").bounds().center();
        let to = w.find(("entry", 3_u64)).bounds().center() - gpui_kit::point(px(70.), px(0.));
        for cancel in [true, false] {
            w.simulate_mouse_move(blank, cx);
            w.dispatch_event(down(blank), cx);
            w.render_frame(cx);
            w.dispatch_event(motion(to), cx);
            w.render_frame(cx);
            assert!(w.find("selection-area").bounds().size.height > px(20.));
            assert_eq!(selected(cx), [0, 7]);
            if cancel {
                w.press("escape", cx);
            }
            w.dispatch_event(up(to), cx);
            w.render_frame(cx);
            assert!(w.try_find("selection-area").is_none());
            assert_eq!(selected(cx), if cancel { [0, 7] } else { [3, 7] });
        }
        let upward = &app.view.read(cx).active().selection;
        assert_eq!((upward.anchor, upward.cursor), (Some(7), Some(3)));
        // Windows keeps sending captured moves beyond the client rectangle.
        // Releasing there (or losing the release) must commit the clamped end.
        let outside = gpui_kit::point(px(-40.), px(-50.));
        for lost_up in [false, true] {
            w.press("escape", cx);
            w.simulate_mouse_move(blank, cx);
            w.dispatch_event(down(blank), cx);
            w.render_frame(cx);
            w.dispatch_event(motion(outside), cx);
            w.render_frame(cx);
            let area = w.find("selection-area").bounds();
            assert_eq!(area.origin, w.find("entry-area").bounds().origin);
            if !lost_up {
                w.dispatch_event(up(outside), cx);
            }
            w.simulate_mouse_move(blank, cx);
            w.render_frame(cx);
            assert!(w.try_find("selection-area").is_none());
            assert_eq!(selected(cx), [0, 3, 7]);
        }
        w.press("escape", cx);
        w.press("ctrl-a", cx);
        assert_eq!(selected(cx), [0, 3, 7]);
        w.press("escape", cx);
        assert!(selected(cx).is_empty());
        assert!(app.opened.is_empty() && app.requests.is_empty());
        // The same directory on its own still takes the bookmark path.
        w.render_frame(cx);
        w.simulate_mouse_move(from, cx);
        w.dispatch_event(down(from), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(from + gpui_kit::point(px(0.), px(12.))), cx);
        w.render_frame(cx);
        w.dispatch_event(motion(sidebar), cx);
        w.render_frame(cx);
        w.find("shortcut-slot");
        w.dispatch_event(up(sidebar), cx);
        w.render_frame(cx);
        assert!(
            app.view
                .read(cx)
                .tree
                .pinned(&PathBuf::from(LOCAL).join("A"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn resort_between_press_and_release_does_not_open_the_replacement_folder(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    let publish = |ordinal, name, complete| {
        let folder = DirectoryEntry {
            directory: true,
            size_bytes: None,
            ..entry(ordinal, name)
        };
        tx.try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![folder],
            complete,
        }))
        .unwrap();
    };
    publish(0, "10월", false);
    cx.run_until_parked();
    let position = cx
        .update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("entry", 0_u64), cx);
            assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
            let position = window.find(("entry", 0_u64)).bounds().center();
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 2,
                ..Default::default()
            };
            window.dispatch_event(down.to_platform_input(), cx);
            position
        })
        .unwrap();

    publish(1, "2월", true);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(("entry", 1_u64)).bounds().center(), position);
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 2,
            ..Default::default()
        };
        window.dispatch_event(up.to_platform_input(), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL));
        assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
        window.double_click(("entry", 0_u64), cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(LOCAL).join("10월"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cloud_badges_follow_the_scan_and_leave_opening_to_the_user(cx: &mut TestAppContext) {
    use crate::icons::{Availability, Probe, SystemIcons};
    let app = open(cx, &[LOCAL]);
    let path = PathBuf::from(LOCAL).join("보고서.xlsx");
    let publish = || {
        let (request, reply) = app.requests.try_recv().unwrap();
        let mut file = entry(0, "보고서.xlsx");
        file.may_be_placeholder = true;
        reply
            .try_send(Ok(DirectoryBatch {
                request_id: request.request_id,
                entries: vec![file],
                complete: true,
            }))
            .unwrap();
        request.request_id
    };
    let first = publish();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| {
            view.host.icons = Some(Rc::new(SystemIcons::cached(
                path.clone(),
                w.scale_factor(),
                Probe::Directory(first),
                Availability::Online,
            )));
        });
        w.render_frame(cx);
        assert_eq!(
            w.find("file-availability").label(),
            Some(app.view.read(cx).locale.text(text::CLOUD_ONLINE))
        );
        assert!(app.opened.is_empty());
        w.press("f5", cx);
    })
    .unwrap();
    let second = publish();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("file-availability").is_none());
        app.view.update(cx, |view, _| {
            view.host.icons = Some(Rc::new(SystemIcons::cached(
                path.clone(),
                w.scale_factor(),
                Probe::Directory(second),
                Availability::Local,
            )));
        });
        w.render_frame(cx);
        assert_eq!(
            w.find("file-availability").label(),
            Some(app.view.read(cx).locale.text(text::CLOUD_LOCAL))
        );
        w.double_click(("entry", 0_u64), cx);
        assert_eq!(app.opened.try_recv().unwrap().0, path);
    })
    .unwrap();
}

#[gpui_kit::test]
fn cut_feedback_follows_paths_and_does_not_stack_with_hidden(cx: &mut TestAppContext) {
    use drift_core::v1::CutItems;
    let app = open(cx, &[LOCAL]);
    let (request, tx) = app.requests.try_recv().unwrap();
    let mut hidden = entry(1, "B.txt");
    hidden.hidden = true;
    tx.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![entry(0, "A.txt"), hidden, entry(2, "C.txt")],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(("entry", 0_u64), cx);
        let before = window.find(("entry-name", 0_u64)).bounds();
        let opacity = |cx: &gpui_kit::App| {
            let view = app.view.read(cx);
            view.active()
                .rows
                .iter()
                .map(|row| view.icon_opacity(&view.path().join(&row.name), row.hidden))
                .collect::<Vec<_>>()
        };
        assert_eq!(opacity(cx), [1., 0.5, 1.]);
        window.press("ctrl-x", cx);
        let request = app.commands.try_recv().unwrap();
        assert_eq!(request.operation(), Operation::Cut);
        assert_eq!(request.items.len(), 1);
        assert_eq!(
            request.items[0].path,
            Some(crate::platform::encode(
                PathBuf::from(LOCAL).join("A.txt").as_os_str()
            ))
        );
        assert_eq!(opacity(cx), [1., 0.5, 1.]);
        let keys = [r"c:\work\A.txt", r"C:\work\B.txt", r"C:\other\C.txt"]
            .map(|path| crate::platform::path_key(path.as_ref()))
            .into();
        app.view
            .update(cx, |view, cx| view.replace_cut_items(CutItems { keys }, cx));
        window.render_frame(cx);
        assert_eq!(opacity(cx), [0.5, 0.5, 1.]);
        assert_eq!(window.find(("entry-name", 0_u64)).bounds(), before);
        assert_eq!(app.view.read(cx).active().selection.single(), Some(0));
        app.view.update(cx, |view, cx| {
            view.replace_cut_items(CutItems::default(), cx)
        });
        assert_eq!(opacity(cx), [1., 0.5, 1.]);
        assert!(app.requests.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn clipboard_keys_follow_focus_and_empty_cut_preserves_the_clipboard(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("ctrl-x", cx);
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty());
        w.press("ctrl-c", cx);
        assert_eq!(*app.copied.borrow(), [PathBuf::from(LOCAL)]);
        app.copied.borrow_mut().clear();

        w.click("place-1", cx);
        w.press("ctrl-c", cx);
        let folder = app.commands.try_recv().unwrap();
        assert_eq!(folder.operation(), Operation::Copy);
        assert_eq!(folder.items[0].kind(), ItemKind::Folder);
        assert_eq!(
            folder.items[0].path,
            Some(crate::platform::encode(LOCAL.as_ref()))
        );

        w.press("ctrl-l", cx);
        w.input("편집 중", cx);
        w.press("ctrl-a", cx);
        w.press("ctrl-c", cx);
        w.press("ctrl-x", cx);
        assert!(app.view.read(cx).address.read(cx).value().is_empty());
        w.press("ctrl-v", cx);
        assert_eq!(
            app.view.read(cx).address.read(cx).value().as_ref(),
            "편집 중"
        );
        assert!(
            app.commands.is_empty() && app.copied.borrow().is_empty() && app.transfers.is_empty()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn deletion_leaves_confirmation_to_the_shell_and_skips_editors_and_roots(cx: &mut TestAppContext) {
    use drift_core::v1::delete_items::Mode;
    let identity = drift_core::v1::EntryIdentity {
        folder_key: vec![1],
        entry_key: vec![2],
    };
    let app = open(cx, &[LOCAL]);
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            complete: true,
            entries: vec![
                DirectoryEntry {
                    identity: Some(identity.clone()),
                    ..entry(1, "a.txt")
                },
                entry(2, "b.txt"),
            ],
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("delete", cx);
        w.press("shift-delete", cx);
        w.click(("entry", 1_u64), cx);
        w.press("ctrl-l", cx);
        w.press("delete", cx);
        w.press("shift-delete", cx);
        w.press("escape", cx);
        w.render_frame(cx);
        w.dispatch_event(
            gpui_kit::KeyDownEvent {
                keystroke: gpui_kit::Keystroke::parse("delete").unwrap(),
                is_held: true,
                prefer_character_input: false,
            }
            .to_platform_input(),
            cx,
        );
        assert!(app.transfers.is_empty() && app.copied.borrow().is_empty());
    })
    .unwrap();
    assert!(!cx.has_pending_prompt());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.press("ctrl-a", cx);
        w.press("shift-delete", cx);
        w.press("shift-delete", cx);
    })
    .unwrap();
    let take_permanent_delete = |cx: &mut TestAppContext| {
        assert!(!cx.has_pending_prompt());
        let (Transfer::Delete(delete), send) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        assert!(app.transfers.is_empty());
        assert_eq!(delete.mode(), Mode::Permanent);
        let original = PathBuf::from(LOCAL);
        let mut targets =
            ["a.txt", "b.txt"].map(|name| filesystem::item_target(&original.join(name), false));
        targets[0].expected_identity = Some(Box::new(identity.clone()));
        assert_eq!(delete.items, targets);
        send
    };
    take_permanent_delete(cx)
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            source_folders: vec![],
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt() && app.transfers.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click_with_options(
            ("entry", 2_u64),
            ClickOptions::new()
                .with_button(MouseButton::Right)
                .with_modifiers(gpui_kit::Modifiers {
                    shift: true,
                    ..Default::default()
                }),
            cx,
        );
        w.render_frame(cx);
        let row = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_DELETE_PERMANENTLY))
            .bounds();
        w.click_at(
            "popup-menu",
            row.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
        // Selection can change while the Shell is confirming the original batch.
        app.view.update(cx, |view, _| {
            view.listings
                .get_mut(&view.session.active_tab_id)
                .unwrap()
                .clear_selection()
        });
    })
    .unwrap();
    take_permanent_delete(cx)
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::cancelled()),
            source_folders: vec![crate::platform::encode(LOCAL.as_ref())],
        })
        .unwrap();
    cx.run_until_parked();
    let (refresh, _reply) = app.requests.try_recv().unwrap();
    assert_eq!(refresh.location, request.location);
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("place-1", cx);
        w.press("delete", cx);
        w.press("shift-delete", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    assert!(!cx.has_pending_prompt());
}

#[gpui_kit::test]
fn paste_waits_for_cut_and_refreshes_both_folders_without_following_focus(cx: &mut TestAppContext) {
    let source = r"C:\source";
    let unrelated = r"D:\other";
    let app = open(cx, &[source, unrelated, LOCAL]);
    for _ in 0..3 {
        let (request, send) = app.requests.try_recv().unwrap();
        send.try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![DirectoryEntry {
                directory: true,
                ..entry(5, "sub")
            }],
            complete: true,
        }))
        .unwrap();
    }
    cx.run_until_parked();
    let (tx, rx) = async_channel::bounded(1);
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, _| {
            view.host.item_command = Box::new(move |command| {
                assert_eq!(
                    command.items,
                    [filesystem::item_target(
                        &PathBuf::from(source).join("sub"),
                        true
                    )]
                );
                Ok(rx.clone())
            })
        });
        w.render_frame(cx);
        w.press("ctrl-1", cx);
        w.render_frame(cx);
        w.click(("entry", 5_u64), cx);
        w.press("ctrl-x", cx);
        w.press("ctrl-3", cx);
        w.render_frame(cx);
        w.click(("entry", 5_u64), cx);
        w.press("ctrl-v", cx);
        w.press("ctrl-2", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    tx.try_send(drift_core::v1::ClipboardWrite {
        result: Some(ActionResult::completed()),
        revision: Some(42),
    })
    .unwrap();
    cx.run_until_parked();
    let (request, send) = app.transfers.try_recv().unwrap();
    assert_eq!(request, paste_request(LOCAL, Some(42)));
    send.try_send(drift_core::v1::TransferResult {
        result: Some(ActionResult::cancelled()),
        source_folders: vec![crate::platform::encode(source.as_ref())],
    })
    .unwrap();
    cx.run_until_parked();
    for expected in [source, LOCAL] {
        let (request, _reply) = app.requests.try_recv().unwrap();
        assert_eq!(
            request.location,
            Some(filesystem::location(expected.as_ref()))
        );
    }
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.view.read(cx).path(), PathBuf::from(unrelated));
        w.right_click(("entry", 5_u64), cx);
        w.render_frame(cx);
        let paste = w
            .find_by_label(app.view.read(cx).locale.text(text::FILE_PASTE))
            .bounds();
        w.click_at(
            "popup-menu",
            paste.center() - w.find("popup-menu").bounds().origin,
            cx,
        );
        let (request, _) = app.transfers.try_recv().unwrap();
        assert_eq!(
            request,
            paste_request(PathBuf::from(unrelated).join("sub"), None)
        );
        w.render_frame(cx);
        w.click("place-1", cx);
        w.press("shift-insert", cx);
        let (request, _) = app.transfers.try_recv().unwrap();
        assert_eq!(request, paste_request(LOCAL, None));
        app.view
            .update(cx, |view, _| view.host.can_paste = || false);
        w.press("ctrl-v", cx);
        assert!(app.transfers.is_empty());
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn watched_scan_delivers_each_child_once_across_batch_boundaries(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt;
    use std::{collections::BTreeSet, fs};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
    let temp = tempfile::tempdir().unwrap();
    let mut expected = BTreeSet::new();
    for i in 0..70 {
        let name = format!("자료 {i}.txt");
        fs::write(temp.path().join(&name), b"abc").unwrap();
        expected.insert((name.into(), false, Some(3)));
    }
    fs::create_dir(temp.path().join("하위 폴더")).unwrap();
    expected.insert(("하위 폴더".into(), true, None));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .attributes(FILE_ATTRIBUTE_HIDDEN)
        .open(temp.path().join("숨김.txt"))
        .unwrap();
    expected.insert(("숨김.txt".into(), false, Some(0)));
    let app = open(cx, &[LOCAL]);
    let (called, seen) = async_channel::bounded(1);
    // Native watch threads must never wake GPUI's deterministic test scheduler.
    let (watches, _changes) = crate::changes::Watches::channel();
    let rx = app.view.update(cx, |view, _| {
        view.host.watches = Some(watches);
        view.host.scan = Rc::new(move |request, ready| {
            called.try_send(ready.is_some()).unwrap();
            filesystem::scan(request, ready)
        });
        view.host
            .read(ListDirectory {
                request_id: 17,
                location: Some(filesystem::location(temp.path())),
            })
            .unwrap()
    });
    assert_eq!(seen.try_recv(), Ok(true));
    let mut complete = false;
    let mut ids = BTreeSet::new();
    while let Ok(batch) = rx.recv_blocking() {
        let batch = batch.unwrap();
        assert!(!complete);
        assert_eq!(batch.request_id, 17);
        for item in batch.entries {
            assert!(ids.insert(item.ordinal));
            let name = crate::platform::decode(item.name.as_ref().unwrap()).unwrap();
            assert_eq!(item.hidden, name == "숨김.txt");
            assert!(expected.remove(&(name, item.directory, item.size_bytes)));
        }
        complete = batch.complete;
    }
    assert!(complete && expected.is_empty());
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
                let active = w.find(("tab", view.session.active_tab_id)).bounds();
                let files = w.find(("contents", view.active().request_id)).bounds();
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
fn only_path_links_use_the_hand_cursor(cx: &mut TestAppContext) {
    let app = open(cx, &[r"C:\업무\도면", r"C:\업무\현재"]);
    let (_, _other) = app.requests.try_recv().unwrap();
    let (request, reply) = app.requests.try_recv().unwrap();
    reply
        .try_send(Ok(DirectoryBatch {
            request_id: request.request_id,
            entries: vec![entry(5, "문서.txt")],
            complete: true,
        }))
        .unwrap();
    cx.run_until_parked();
    let cursor = |cx: &mut TestAppContext, expected: &str| {
        cx.update_window(app.window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update(|app| assert_eq!(app.debug_state()["windows"][0]["cursor_style"], expected));
    };
    for id in [
        "new".into(),
        ("tab", 1_u64).into(),
        ("close", 1_u64).into(),
        "place-1".into(),
        "toggle-1".into(),
        "sort-name".into(),
        ("entry", 5_u64).into(),
    ] as [gpui_kit::ElementId; 7]
    {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.hover(id, cx);
        })
        .unwrap();
        cursor(cx, "Arrow");
    }
    cx.update_window(app.window.into(), |_, window, cx| {
        window.hover("path", cx);
        window.render_frame(cx);
        window.hover("copy", cx);
    })
    .unwrap();
    cursor(cx, "Arrow");
    cx.update_window(app.window.into(), |_, window, cx| {
        let input = app.view.read(cx).address.read(cx);
        let range = r"C:\".len()..r"C:\업무".len();
        let part = input.range_to_bounds(&range).unwrap().center();
        window.simulate_mouse_move(part, cx);
    })
    .unwrap();
    cursor(cx, "PointingHand");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("ctrl-l", cx);
        window.render_frame(cx);
        window.hover("path", cx);
    })
    .unwrap();
    cursor(cx, "IBeam");
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        window.right_click(("entry", 5_u64), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (request, send) = app.menus.try_recv().unwrap();
    send.try_send(page(request.request_id, "잠김", false))
        .unwrap();
    cx.run_until_parked();
    let open = cx.update(|cx| app.view.read(cx).locale.text(text::MENU_OPEN));
    for (label, expected) in [(open, "Arrow"), ("잠김", "OperationNotAllowed")] {
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.simulate_mouse_move(window.find_by_label(label).bounds().center(), cx);
        })
        .unwrap();
        cursor(cx, expected);
    }
}

#[gpui_kit::test]
fn shares_use_the_server_as_parent_for_menus_and_navigation(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let _local = app.requests.try_recv().unwrap();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-l", cx);
        window.input(r"\\\fileserver\", cx);
        window.press("enter", cx);
    })
    .unwrap();
    let (request, scan) = app.requests.try_recv().unwrap();
    let server = PathBuf::from(r"\\fileserver\");
    assert_eq!(
        filesystem::path(request.location.as_ref().unwrap()),
        Some(server.clone())
    );
    scan.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: [(3, "공유 자료"), (4, "도면")]
            .map(|(id, name)| DirectoryEntry {
                directory: true,
                ..entry(id, name)
            })
            .into(),
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-a", cx);
        window.right_click(("entry", 3_u64), cx);
        window.render_frame(cx);
        let (query, _reply) = app.menus.try_recv().unwrap();
        assert_eq!(query.kind(), MenuKind::Selection);
        let popup = window.find("popup-menu").bounds();
        let copy = window
            .find_by_label(app.view.read(cx).locale.text(text::FILE_COPY_PATH))
            .bounds();
        window.click_at("popup-menu", copy.center() - popup.origin, cx);
        assert_eq!(
            *app.copied.borrow(),
            [server.join("공유 자료"), server.join("도면")]
        );
        window.render_frame(cx);
        window.double_click(("entry", 3_u64), cx);
        assert_eq!(app.view.read(cx).path(), server.join("공유 자료"));
        window.press("alt-up", cx);
        assert_eq!(app.view.read(cx).path(), server);
    })
    .unwrap();
}

#[gpui_kit::test]
fn external_drop_targets_the_hovered_folder_and_refreshes_only_its_live_tabs(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{ExternalPaths, FileDropEvent};
    let nested = r"C:\work\대상";
    let app = open(cx, &[nested, LOCAL]);
    for entries in [
        vec![],
        vec![DirectoryEntry {
            directory: true,
            ..entry(9, "대상")
        }],
    ] {
        let (req, send) = app.requests.try_recv().unwrap();
        send.try_send(Ok(DirectoryBatch {
            request_id: req.request_id,
            entries,
            complete: true,
        }))
        .unwrap();
    }
    cx.run_until_parked();
    let sources = [
        PathBuf::from(r"D:\a.txt"),
        PathBuf::from(r"\\files\data\사진"),
    ];
    let enter = |position| {
        FileDropEvent::Entered {
            position,
            paths: ExternalPaths(sources.to_vec().into()),
        }
        .to_platform_input()
    };
    let submit = |position| FileDropEvent::Submit { position }.to_platform_input();
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let pickup = w.find(("entry-name", 9_u64)).bounds().center();
        w.drag(pickup, gpui_kit::point(px(-6.), pickup.y), cx);
        assert_eq!(
            cx.global::<OfferedFiles>().0.entries(),
            &[(PathBuf::from(nested), true)]
        );
        assert_eq!(app.view.read(cx).tree.shortcut_count(), 0);
        w.render_frame(cx);
        let position = w.find(("entry", 9_u64)).bounds().center();
        w.dispatch_event(enter(position), cx);
        w.render_frame(cx);
        w.dispatch_event(FileDropEvent::Exited.to_platform_input(), cx);
        assert!(app.transfers.is_empty());
        w.dispatch_event(enter(position), cx);
        w.render_frame(cx);
        w.dispatch_event(submit(position), cx);
        assert_eq!(app.transfers.len(), 1);
        w.press("ctrl-l", cx);
        w.input("editing", cx);
    })
    .unwrap();
    let (Transfer::Drop(copy), finish) = app.transfers.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        copy.destination,
        Some(crate::platform::encode(nested.as_ref()))
    );
    assert_eq!(
        copy.sources,
        sources
            .each_ref()
            .map(|p| crate::platform::encode(p.as_os_str()))
    );
    assert!(app.requests.is_empty());
    finish
        .try_send(drift_core::v1::TransferResult {
            result: Some(ActionResult::completed()),
            ..Default::default()
        })
        .unwrap();
    cx.run_until_parked();
    let (scan, _reply) = app.requests.try_recv().unwrap();
    assert_eq!(scan.location, Some(filesystem::location(nested.as_ref())));
    assert!(app.requests.is_empty());
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        let view = app.view.read(cx);
        assert_eq!(view.path(), PathBuf::from(LOCAL));
        assert_eq!(view.address.read(cx).value().as_ref(), "editing");
        w.press("escape", cx);
        w.render_frame(cx);
        let blank = w.find("entry-area").bounds().center();
        w.dispatch_event(enter(blank), cx);
        w.render_frame(cx);
        w.dispatch_event(submit(blank), cx);
        let (Transfer::Drop(copy), finish) = app.transfers.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            copy.destination,
            Some(crate::platform::encode(LOCAL.as_ref()))
        );
        assert!(app.commands.is_empty() && app.copied.borrow().is_empty());
        finish
            .try_send(drift_core::v1::TransferResult {
                result: Some(ActionResult::cancelled()),
                ..Default::default()
            })
            .unwrap();
    })
    .unwrap();
    cx.run_until_parked();
    let (scan, _reply) = app.requests.try_recv().unwrap();
    assert_eq!(scan.location, Some(filesystem::location(LOCAL.as_ref())));
    assert!(app.requests.is_empty());
}

#[gpui_kit::test]
fn popup_keeps_partial_results_and_wraps_text_beyond_the_display(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    let (request, scan) = app.requests.try_recv().unwrap();
    scan.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(("contents", request.request_id), cx);
    })
    .unwrap();
    let (query, send) = app.menus.try_recv().unwrap();
    let mut first = page(query.request_id, "먼저 준비된 명령", true);
    first.pending = true;
    send.try_send(first.clone()).unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find_by_label("먼저 준비된 명령");
        assert!(
            app.view
                .read(cx)
                .menu_session
                .as_ref()
                .unwrap()
                .is_loading()
        );
    })
    .unwrap();
    let title = "이름이 아주 긴 선택 항목의 경로를 포함한 확장 명령 ".repeat(20);
    let mut updated = first;
    let mut long = page(query.request_id, &title, true).items.remove(0);
    long.checked = true;
    long.choice.as_mut().unwrap().token = 2;
    updated.items.push(long);
    send.try_send(updated).unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !app.view
                .read(cx)
                .menu_session
                .as_ref()
                .unwrap()
                .is_loading()
        );
        assert!(send.is_closed());
        let short = window.find_by_label("먼저 준비된 명령").bounds();
        let long = window.find_by_label(&title).bounds();
        assert!(
            long.size.height > short.size.height,
            "{long:?} vs {short:?}"
        );
        assert!(long.size.width <= window.display(cx).unwrap().visible_bounds().size.width);
    })
    .unwrap();
}

#[gpui_kit::test]
fn status_stays_at_bottom_and_popup_uses_the_monitor(cx: &mut TestAppContext) {
    let monitor_width = px(1920.);
    let app = open(cx, &[LOCAL]);
    let (request, scan) = app.requests.try_recv().unwrap();
    for h in [355., 705., 387., 611., 320., 571., 415.] {
        cx.simulate_window_resize(app.window.into(), size(px(640.), px(h)));
        cx.update_window(app.window.into(), |_, window, cx| {
            window.render_frame(cx);
            let status = window.find("status-bar").bounds();
            assert_eq!(status.bottom(), window.viewport_size().height);
            assert_eq!(status.size.height, px(31.));
            assert!(
                window
                    .find(("contents", request.request_id))
                    .bounds()
                    .bottom()
                    <= status.top()
            );
        })
        .unwrap();
    }
    let (toolbar_width, toolbar_inset, menu_width) = cx
        .update_window(app.window.into(), |_, window, cx| {
            let work_height = window.display(cx).unwrap().visible_bounds().size.height;
            window.simulate_popup_room(Some(gpui_kit::Bounds::new(
                Default::default(),
                size(monitor_width, work_height),
            )));
            window.render_frame(cx);
            window.right_click(("contents", request.request_id), cx);
            window.render_frame(cx);
            let menu = window.find("popup-menu").bounds();
            assert!(menu.right() > window.viewport_size().width, "{menu:?}");
            assert!(menu.right() <= monitor_width);
            let toolbar = window.find("menu-toolbar").bounds();
            let inset = toolbar.left() - menu.left();
            assert!(
                inset < window.rem_size(),
                "unexpected icon gutter: {inset:?}"
            );
            (toolbar.size.width, inset, menu.size.width)
        })
        .unwrap();
    // A scan completing under the pointer must not dismiss a background menu.
    let (menu, reply) = app.menus.try_recv().unwrap();
    let expandable = "Compress selected files and open the destination folder";
    let mut extra = page(menu.request_id, expandable, true);
    extra.items[0].submenu = true;
    extra.items.extend((2..=45).map(|token| MenuItem {
        label: format!("명령 {token}"),
        choice: Some(MenuChoice {
            request_id: menu.request_id,
            token,
        }),
        enabled: true,
        ..Default::default()
    }));
    reply.try_send(extra).unwrap();
    scan.try_send(Ok(DirectoryBatch {
        request_id: request.request_id,
        entries: vec![entry(7, "새 항목")],
        complete: true,
    }))
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let popup = window.find("popup-menu").bounds();
        let toolbar = window.find("menu-toolbar").bounds();
        assert!(popup.size.width > menu_width);
        assert_eq!(toolbar.size.width, toolbar_width);
        assert_eq!(toolbar.left() - popup.left(), toolbar_inset);
        assert!(popup.size.height > px(580.));
        let work_height = window.display(cx).unwrap().visible_bounds().size.height;
        assert!(
            popup.bottom() <= work_height,
            "{popup:?} exceeded {work_height:?}"
        );
        let row = window.find_by_label(expandable).bounds();
        assert!(
            row.size.width > px(264.),
            "parent must grow for a late label: {row:?}"
        );
        let beyond = gpui_kit::point(row.right() - px(8.), row.center().y);
        assert!(beyond.x > window.viewport_size().width);
        window.simulate_mouse_move(beyond, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        let child = window.find_by_label(CHILD_LABEL).bounds();
        assert!(
            child.size.width > px(240.),
            "submenu must fit its own label: {child:?}"
        );
        assert!(child.contains(&window.find("menu-bitmap").bounds().center()));
        assert!(
            child.left() > window.viewport_size().width && child.right() <= monitor_width,
            "{child:?}"
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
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
    };
    std::fs::write(&file, saved.encode_to_vec()).unwrap();
    let app = open_with_store(cx, &[LOCAL], Some(Store::new(file.clone())));
    cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            assert_eq!(view.tree.shortcut_count(), 2);
            assert_eq!(view.tree.snapshot(), saved);
            view.put_shortcut(r"c:\ALPHA\".as_ref(), 2, cx);
            assert_eq!(view.tree.shortcut_count(), 2);
            // Closing the writer waits for the final save.
            drop(view.host.shortcuts.take());
        });
    });
    assert_eq!(Store::new(file).load().unwrap().folders, [foreign, b, a]);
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
        assert_eq!(app.view.read(cx).session.tabs.len(), 2);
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
        window.drag(
            window.find(("entry-name", 9_u64)).bounds().center(),
            blank,
            cx,
        );
        window.render_frame(cx);
        assert_eq!(pins(cx), [share.clone(), work.clone()]);
        window.drag(
            window.find("place-2").bounds().center(),
            window.find(("entry", 8_u64)).bounds().center(),
            cx,
        );
        assert_eq!(pins(cx), [share.clone(), work.clone()]);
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
        window.drag(window.find("place-5").bounds().center(), before, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), [work.join("세부"), share.clone(), work.clone()]);
        assert!(window.try_find("place-5").is_some());
        assert_eq!(window.find("toggle-3").expanded(), Some(true));
        assert_eq!(window.find("toggle-6").expanded(), Some(false));
        window.drag(window.find("place-3").bounds().center(), before, cx);
        window.render_frame(cx);
        assert_eq!(pins(cx), [work.clone(), work.join("세부"), share.clone()]);
        assert_eq!(window.find("toggle-3").expanded(), Some(true));
        assert_eq!(app.view.read(cx).path(), PathBuf::from(r"C:\other"));
        window.right_click("place-3", cx);
        window.render_frame(cx);
        let menu = window.find("popup-menu").bounds();
        let remove = window
            .find_by_label(app.view.read(cx).locale.text(text::MENU_UNPIN))
            .bounds()
            .center();
        window.click_at("popup-menu", remove - menu.origin, cx);
        assert_eq!(pins(cx), [work.join("세부"), share.clone()]);
        assert!(app.opened.is_empty());
    })
    .unwrap();
}
