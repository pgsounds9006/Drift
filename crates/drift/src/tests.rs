mod address;
mod analysis;
mod changes;
mod clipboard;
mod context;
mod density;
mod design;
mod drives;
mod history;
mod keyboard;
mod listing;
mod localization;
mod menu;
mod performance;
pub(crate) use performance::memory_mib;
mod restore;
mod search;
mod selection;
mod settings;
mod shortcuts;
mod tabs;
mod transfer;
mod trash;
mod tree;

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use drift_core::v1::{
    ActionError, ActionResult, DirectoryBatch, DirectoryEntry, ItemCommand, ItemKind,
    ListDirectory, MenuChoice, MenuItem, MenuKind, MenuPage, MenuRequest, item_command::Operation,
    navigation_session::Load,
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

// Check the painted fraction, including the compact bar under a label.
fn check_share_bar(w: &gpui_kit::Window, id: impl Into<gpui_kit::ElementId>, ratio: f32) {
    let cell = w.find(id).bounds().scale(w.scale_factor());
    // Rounded overflow (e.g. the status bar) paints its children in a separate layer.
    let scene = w.painted_scene();
    let clipped = scene
        .layers
        .frames
        .iter()
        .filter_map(|layer| layer.content.scene());
    let mut widths: Vec<_> = std::iter::once(scene)
        .chain(clipped)
        .flat_map(|scene| &scene.quads)
        .map(|q| &q.bounds)
        .filter(|b| {
            b.left() >= cell.left()
                && b.right() <= cell.right()
                && b.top() >= cell.top()
                && b.bottom() <= cell.bottom()
                && b.size.height.0 > 0.
        })
        .map(|b| b.size.width.0)
        .collect();
    widths.sort_by(f32::total_cmp);
    // GPUI may split a rounded surface into several clipped quads.
    widths.dedup();
    assert!(
        widths.len() == 2 && (widths[0] - widths[1] * ratio).abs() <= 1.0,
        "{cell:?}: {widths:?}"
    );
}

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

fn keys(app: &Fixture, cx: &mut TestAppContext, keys: &[&str]) {
    cx.update_window(app.window.into(), |_, w, cx| {
        w.render_frame(cx);
        for key in keys {
            w.press(key, cx);
            w.render_frame(cx);
        }
    })
    .unwrap();
    cx.run_until_parked();
}

fn selected(app: &Fixture, cx: &mut TestAppContext) -> Vec<u64> {
    cx.update(|cx| app.view.read(cx).active().selection.ordinals.clone())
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
        child.items[0].visibility_key = "restore".into();
        child.items[0].settings_label = CHILD_LABEL.into();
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
    MenuPage::finished(
        request_id,
        vec![MenuItem {
            choice: Some(choice),
            label: label.into(),
            enabled,
            ..Default::default()
        }],
        None,
    )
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
            self.view.read(cx).feedback.busy()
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
    open_with_storage(cx, paths, shortcuts, None)
}

fn open_with_storage(
    cx: &mut TestAppContext,
    paths: &[impl AsRef<std::path::Path>],
    shortcuts: Option<crate::shortcuts::Store>,
    size_cache: Option<crate::listing::SizeCache>,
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
        analyze: Box::new(|_| panic!("unexpected folder analysis")),
        analysis_files: Box::new(|_| panic!("unexpected analysis detail read")),
        size_cache,
        watches: None,
        icons: None,
        search: Some(crate::search::Provider::new("test-index", move || {
            Some(search.clone())
        })),
        places: crate::places::Places::new(vec![PathBuf::from(LOCAL)]),
        shortcuts,
        #[cfg(feature = "onboarding")]
        favorites: || panic!("unexpected system favorites query"),
        pin_favorite: Box::new(|_| panic!("unexpected system pin")),
        trash: || Box::pin(async { Ok(Default::default()) }),
        child_probe: filesystem::populated_folders(),
        address_file: Rc::new(|_| {
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(false).unwrap();
            rx
        }),
        server_hints: |_| None,
        scan: Rc::new(move |request, _| {
            let (send, receive) = async_channel::bounded(2);
            tx.try_send((request, send)).unwrap();
            Ok(receive)
        }),
        can_paste: || true,
        transfer: Box::new(move |request| {
            let (send, receive) = async_channel::bounded(1);
            transfer.try_send((request, send)).unwrap();
            Ok(filesystem::TransferReply {
                result: receive,
                progress: None,
                control: Default::default(),
            })
        }),
        item_command: Box::new(move |command| {
            execute.try_send(command).unwrap();
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(drift_core::v1::ClipboardWrite::published(Some(1)))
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
            let id = request.request_id;
            show.try_send((request, send)).unwrap();
            Ok(MenuContent {
                actions: std::sync::Arc::new(TestActions(invoke.clone())),
                immediate: MenuPage::finished(id, vec![], None),
                sections: vec![Section {
                    preview: MenuPage::progress(id, vec![]),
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

fn entry(ordinal: u64, name: &str) -> DirectoryEntry {
    DirectoryEntry {
        ordinal,
        name: Some(crate::platform::encode(name.as_ref())),
        size_bytes: Some(2048),
        modified_unix_ms: Some(1700000000000),
        ..Default::default()
    }
}
