//! Only a submitted address or a clicked ancestor can request navigation.
//! A draft owns its file probe, folder suggestions and Tab interception.
use super::Explorer;
use crate::{
    feedback::Notice,
    filesystem::{self, location},
    listing::{self, Rows},
    localization::{Message, text},
};
use drift_core::{
    InternalUri,
    v1::{DirectoryError, Empty, ListDirectory, Location, event::Action},
};
use gpui_kit::{
    App, AppContext, ClickEvent, Context, Entity, Focusable, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollStrategy, Subscription, Task,
    UniformListScrollHandle, Window,
    component::input::{InputEvent, InputState},
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
};

pub(crate) struct AddressBar {
    input: Entity<InputState>,
    _events: Subscription,
    probe: Option<Task<()>>,
    completion: Option<Completion>,
    hover: Option<Range<usize>>,
    pressed: bool,
}

enum Address {
    Internal(InternalUri),
    Current,
    Folder(PathBuf),
    Probe(PathBuf),
}

impl Address {
    fn parse(text: &str, current: Option<&Path>, query: bool) -> Result<Self, Message> {
        let entered = crate::platform::address_input(text);
        if InternalUri::has_scheme(entered) {
            return InternalUri::parse(entered)
                .map(Self::Internal)
                .ok_or(text::ADDRESS_INVALID);
        }
        if entered.is_empty() {
            return Err(text::PATH_REQUIRED);
        }
        // An unchanged, lossy display label must never replace a native name.
        if !query && current.is_some_and(|p| text == p.to_string_lossy()) {
            return Ok(Self::Current);
        }
        let path = crate::platform::address_path(current, entered).ok_or(text::ADDRESS_INVALID)?;
        if path.file_name().is_none()
            || crate::platform::server(&path).is_some()
            || entered.ends_with(['\\', '/'])
        {
            Ok(Self::Folder(path))
        } else {
            Ok(Self::Probe(path))
        }
    }
}

impl AddressBar {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Explorer>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let events = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = input.read(cx).value();
                    this.submit_address(&text, window, cx);
                }
                InputEvent::Focus => {
                    this.address.hover = None;
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.reset_address(window, cx);
                    cx.notify();
                }
                InputEvent::Change => this.address.changed(window, cx),
            },
        );
        Self {
            input,
            _events: events,
            probe: None,
            completion: None,
            hover: None,
            pressed: false,
        }
    }

    pub(crate) fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    pub(crate) fn read<'a>(&self, cx: &'a App) -> &'a InputState {
        self.input.read(cx)
    }

    pub(super) fn pending(&self) -> bool {
        self.probe.is_some()
    }

    pub(crate) fn completion(&self) -> Option<&Completion> {
        self.completion.as_ref()
    }

    pub(crate) fn dismiss(&mut self) {
        self.completion = None;
    }

    fn cancel_draft(&mut self) {
        self.probe = None;
        self.dismiss();
    }

    fn submit(
        &mut self,
        text: &str,
        current: Option<&Path>,
        query: bool,
    ) -> Result<Address, Message> {
        self.cancel_draft();
        Address::parse(text, current, query)
    }

    fn reset(&mut self, text: String, window: &mut Window, cx: &mut App) {
        self.cancel_draft();
        self.hover = None;
        self.pressed = false;
        self.input.update(cx, |input, cx| {
            let end = text.len();
            input.set_value(text, window, cx);
            input.set_selected_range(end..end, cx);
        });
    }

    pub(crate) fn edit(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    pub(crate) fn hover(&self) -> Option<Range<usize>> {
        self.hover.clone()
    }

    pub(crate) fn leave(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub(crate) fn press(&mut self, event: &MouseDownEvent, window: &Window, cx: &App) {
        let input = self.read(cx);
        self.pressed = event.button == MouseButton::Left
            && !event.modifiers.shift
            && !input.focus_handle(cx).is_focused(window)
            && input.selected_range().is_empty();
    }

    fn track(&mut self, range: Option<Range<usize>>, cx: &mut Context<Explorer>) {
        if self.hover != range {
            self.hover = range;
            cx.notify();
        }
    }

    fn click(&mut self, event: &ClickEvent, cx: &App) -> bool {
        if !std::mem::take(&mut self.pressed) {
            return false;
        }
        if let ClickEvent::Mouse(click) = event {
            let delta = click.up.position - click.down.position;
            if delta.x.abs() >= gpui_kit::px(3.) || delta.y.abs() >= gpui_kit::px(3.) {
                return false;
            }
        }
        self.read(cx).selected_range().is_empty()
    }

    fn probe(
        &mut self,
        path: PathBuf,
        reply: async_channel::Receiver<bool>,
        window: &Window,
        cx: &mut Context<Explorer>,
    ) {
        self.probe = Some(cx.spawn_in(window, async move |this, cx| {
            let file = reply.recv().await.unwrap_or(false);
            let _ = this.update_in(cx, |this, window, cx| {
                this.address.probe = None;
                if file {
                    this.reset_address(window, cx);
                    this.focus.focus(window, cx);
                }
                this.open_item(path, !file, window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Explorer {
    pub(crate) fn tab_address(&self, id: u64) -> InternalUri {
        InternalUri::Tab(drift_core::v1::TabRef {
            window_id: self.window_id.clone(),
            tab_id: id,
        })
    }

    pub(crate) fn internal_address(&self) -> Option<InternalUri> {
        if let Some(page) = self.page {
            return Some(InternalUri::Page(page));
        }
        let tab = self.tabs.active_tab()?;
        if tab.is_trash() {
            return Some(InternalUri::Trash);
        }
        tab.location().is_none().then(|| self.tab_address(tab.id))
    }

    fn open_internal(&mut self, uri: InternalUri, window: &mut Window, cx: &mut Context<Self>) {
        match uri {
            InternalUri::Page(page) => self.show_page(Some(page), window, cx),
            InternalUri::History => self.dispatch(Action::OpenRecent(Empty {}), window, cx),
            InternalUri::Trash => self.dispatch(Action::Navigate(Location::trash()), window, cx),
            InternalUri::Tab(tab) => {
                if tab.window_id == self.window_id && self.tabs.state().tab(tab.tab_id).is_some() {
                    self.dispatch(Action::ActivateTab(tab.tab_id), window, cx);
                } else {
                    self.notify(Notice::Error(text::TABS_UNAVAILABLE), cx);
                }
            }
        }
    }

    // A comparison scope is addressable without becoming a filesystem
    // location for terminal, paste or other directory operations.
    fn address_path(&self) -> Option<PathBuf> {
        if self.page.is_none()
            && let Some(a) = self.active().analysis()
        {
            if let Some(tree) = a.tree() {
                return tree.scope.map(|id| tree.path(id));
            }
            let session = self.tabs.active_tab()?.analysis()?;
            return listing::analysis::Analysis::single_target(&session.folders);
        }
        self.current_path()
    }

    fn address_text(&self) -> String {
        if self.page.is_none()
            && let Some(session) = self.tabs.active_tab().and_then(|t| t.analysis())
        {
            return self
                .address_path()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.analysis_title(session));
        }
        match self.internal_address() {
            Some(uri) => uri.to_string(),
            None => self
                .current_path()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    pub(super) fn sync_analysis_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page.is_some() || self.active().analysis().is_none() {
            return;
        }
        let input = self.address.read(cx);
        if input.focus_handle(cx).is_focused(window) {
            return;
        }
        let text = self.address_text();
        if input.value().as_ref() != text {
            self.address.reset(text, window, cx);
        }
    }

    fn enter_analysis_address(
        &mut self,
        path: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .active()
            .analysis()
            .and_then(|a| a.tree())
            .and_then(|tree| tree.resolve(path?));
        if let Some(node) = target {
            self.analysis_scope(Some(node), false, window, cx);
        } else if self.address.read(cx).value().as_ref() != self.address_text() {
            self.notify(Notice::Error(text::ADDRESS_INVALID), cx);
        }
        self.reset_address(window, cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn submit_address(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.address_path();
        let submitted = self
            .address
            .submit(text, current.as_deref(), self.active().is_query_tab());
        let analysis = self.page.is_none() && self.active().analysis().is_some();
        match submitted {
            Ok(Address::Internal(uri)) => self.open_internal(uri, window, cx),
            Ok(Address::Folder(path) | Address::Probe(path)) if analysis => {
                self.enter_analysis_address(Some(&path), window, cx)
            }
            Ok(Address::Current) if analysis => {
                self.enter_analysis_address(current.as_deref(), window, cx)
            }
            Err(_) if analysis => self.enter_analysis_address(None, window, cx),
            Err(error) => self.notify(Notice::Error(error), cx),
            Ok(Address::Current) if self.page.is_some() => self.show_page(None, window, cx),
            Ok(Address::Current) => self.dispatch(Action::Refresh(Empty {}), window, cx),
            Ok(Address::Folder(path)) => {
                self.dispatch(Action::Navigate(location(&path)), window, cx)
            }
            Ok(Address::Probe(path)) => {
                let reply = (self.host.address_file)(path.clone());
                self.address.probe(path, reply, window, cx);
            }
        }
    }

    pub(super) fn reset_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.address_text();
        self.address.reset(text, window, cx);
    }

    fn address_link(
        &self,
        input: &InputState,
        position: Point<Pixels>,
    ) -> Option<(PathBuf, Range<usize>)> {
        let path = self.address_path()?;
        let (target, range) = ancestor_at(&path, input, position)?;
        if let Some(a) = self.active().analysis()
            && !a.tree()?.contains_ancestor(&target)
        {
            return None;
        }
        Some((target.into_owned(), range))
    }

    pub fn address_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.address.read(cx);
        let hover = if self.page.is_none()
            && event.pressed_button.is_none()
            && !input.focus_handle(cx).is_focused(window)
            && input.selected_range().is_empty()
        {
            self.address_link(input, event.position)
                .map(|(_, range)| range)
        } else {
            None
        };
        self.address.track(hover, cx);
    }

    pub(super) fn edit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.clear_marks();
        self.address.edit(window, cx);
    }

    pub fn address_click(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.address.click(event, cx) {
            return;
        }
        let input = self.address.read(cx);
        if self.page.is_none()
            && let Some((target, _)) = self.address_link(input, event.position())
        {
            if self.active().analysis().is_some() {
                self.enter_analysis_address(Some(&target), window, cx);
            } else {
                self.dispatch(Action::Navigate(location(&target)), window, cx);
            }
        } else {
            self.edit_address(window, cx);
        }
    }
}

pub(crate) struct Completion {
    base: String,
    add_separator: bool,
    rows: Option<Rows>,
    pub choices: Vec<gpui_kit::SharedString>,
    pub selected: usize,
    pub scroll: UniformListScrollHandle,
    pending: Option<Task<()>>,
    _tab: Subscription,
}

impl Completion {
    fn prefix<'a>(&self, draft: &'a str, selection: Range<usize>) -> Option<&'a str> {
        if selection.end != draft.len() {
            return None;
        }
        let tail = draft.get(..selection.start)?.strip_prefix(&self.base)?;
        (!tail.contains(['\\', '/']) && (!self.add_separator || tail.is_empty())).then_some(tail)
    }

    pub fn status(&self) -> Option<Message> {
        if self.pending.is_some() {
            Some(text::MENU_LOADING)
        } else if self.rows.is_none() {
            Some(text::STATUS_READ_FAILED)
        } else {
            self.choices.is_empty().then_some(text::PATH_NO_FOLDERS)
        }
    }

    fn filter(&mut self, input: &InputState) {
        let Some(rows) = &self.rows else { return };
        let draft = input.value();
        let Some(prefix) = self.prefix(&draft, input.selected_range()) else {
            return;
        };
        self.choices = listing::folder_choices(rows, prefix);
        self.selected = 0;
        self.scroll = UniformListScrollHandle::new();
    }
}

// A private scan has its own channel and cannot install a tab watch.
const COMPLETION_REQUEST: u64 = 1;

enum Candidates {
    Ready(Rows),
    Scan(Result<async_channel::Receiver<filesystem::Batch>, DirectoryError>),
}

impl Explorer {
    pub(super) fn complete_path(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let current = self.address_path();
        let active = self.tabs.active();
        self.address.complete(
            current.as_deref(),
            |parent| {
                if self.page.is_none()
                    && let Some(a) = active.analysis()
                {
                    return Candidates::Ready(
                        a.tree()
                            .map(|t| t.folder_choices(parent))
                            .unwrap_or_default(),
                    );
                }
                if current.as_deref() == Some(parent)
                    && active.pending.current()
                    && matches!(
                        self.tabs.active_tab().and_then(|t| t.directory_load()),
                        Some(drift_core::v1::navigation_session::Load::Ready(_))
                    )
                {
                    return Candidates::Ready(active.unfiltered_rows().clone());
                }
                Candidates::Scan((self.host.scan)(
                    ListDirectory {
                        request_id: COMPLETION_REQUEST,
                        location: Some(location(parent)),
                    },
                    None,
                ))
            },
            window,
            cx,
        )
    }

    pub(crate) fn choose_folder(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.address.insert(index, window, cx) {
            self.complete_path(window, cx);
        }
    }
}

impl AddressBar {
    fn complete(
        &mut self,
        current: Option<&Path>,
        choices: impl FnOnce(&Path) -> Candidates,
        window: &mut Window,
        cx: &mut Context<Explorer>,
    ) -> bool {
        let Some((parent, mut menu)) = self.begin_completion(current, window, cx) else {
            return false;
        };
        match choices(&parent) {
            Candidates::Ready(rows) => {
                menu.rows = Some(rows);
                menu.filter(self.input.read(cx));
            }
            Candidates::Scan(read) => {
                menu.pending = Some(cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { listing::folders(read?, COMPLETION_REQUEST).await })
                        .await;
                    let _ = view.update(cx, |this, cx| {
                        let Some(menu) = this.address.completion.as_mut() else {
                            return;
                        };
                        menu.pending = None;
                        menu.rows = result.ok();
                        menu.filter(this.address.input.read(cx));
                        cx.notify();
                    });
                }));
            }
        }
        self.completion = Some(menu);
        cx.notify();
        true
    }

    fn begin_completion(
        &self,
        current: Option<&Path>,
        window: &Window,
        cx: &mut Context<Explorer>,
    ) -> Option<(PathBuf, Completion)> {
        let input = self.read(cx);
        if !input.focus_handle(cx).is_focused(window) || input.is_composing() {
            return None;
        }
        let draft = input.value();
        let unchanged = current.is_some_and(|p| p.to_str() == Some(&draft));
        let selection = input.selected_range();
        let whole = selection == (0..draft.len());
        if draft.is_empty()
            || InternalUri::has_scheme(&draft)
            || selection.is_empty() && selection.end != draft.len()
        {
            return None;
        }
        let replacing = !selection.is_empty() && !whole;
        let root = crate::platform::address_drive(&draft).is_some()
            || (draft.ends_with('%') && crate::platform::address_variable(&draft).is_some());
        let add_separator =
            !replacing && (unchanged || whole || root) && !draft.ends_with(['\\', '/']);
        // A partial selection starts a new branch. Keep the old tail selected
        // until the user accepts a candidate or types over it.
        let start = if replacing {
            selection.start
        } else {
            draft.len()
        };
        let end = if add_separator {
            draft.len()
        } else {
            draft[..start].rfind(['\\', '/']).map_or(0, |i| i + 1)
        };
        let base = &draft[..end];
        if base == r"\\" {
            return None;
        }
        let parent = crate::platform::address_path(current, base)?;
        if replacing || whole {
            self.input.update(cx, |input, cx| {
                input.set_selected_range(start..draft.len(), cx)
            });
        }
        // Root handles Tab focus traversal before capture_key_down. Only
        // intercept it while this address field owns a completion menu.
        let view = cx.weak_entity();
        let tab = cx.intercept_keystrokes(move |event, window, cx| {
            if event.keystroke.key != "tab" || event.keystroke.modifiers != Default::default() {
                return;
            }
            let _ = view.update(cx, |this, cx| {
                let input = this.address.read(cx);
                if !input.focus_handle(cx).is_focused(window) || input.is_composing() {
                    return;
                }
                if let Some(menu) = &this.address.completion {
                    cx.stop_propagation();
                    if !menu.choices.is_empty() {
                        this.choose_folder(menu.selected, window, cx);
                    }
                }
            });
        });
        let menu = Completion {
            _tab: tab,
            base: base.to_owned(),
            add_separator,
            rows: None,
            choices: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            pending: None,
        };
        Some((parent, menu))
    }

    fn changed(&mut self, window: &Window, cx: &mut Context<Explorer>) {
        self.probe = None;
        let Some(menu) = self.completion.as_mut() else {
            return;
        };
        let input = self.input.read(cx);
        let value = input.value();
        if !input.focus_handle(cx).is_focused(window)
            || menu.prefix(&value, input.selected_range()).is_none()
        {
            self.completion = None;
        } else {
            menu.filter(input);
        }
        cx.notify();
    }

    fn insert(&mut self, index: usize, window: &mut Window, cx: &mut Context<Explorer>) -> bool {
        let Some(menu) = self.completion.take() else {
            return false;
        };
        cx.notify();
        let Some(name) = menu.choices.get(index) else {
            return false;
        };
        self.input.update(cx, |input, cx| {
            let draft = input.value();
            if input.is_composing() || menu.prefix(&draft, input.selected_range()).is_none() {
                return false;
            }
            let separator = if menu.add_separator { "\\" } else { "" };
            input.set_selected_range(menu.base.len()..draft.len(), cx);
            input.replace(format!("{separator}{name}\\"), window, cx);
            true
        })
    }

    pub(super) fn completion_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Explorer>,
    ) -> bool {
        let stroke = &event.keystroke;
        let Some(menu) = self.completion.as_mut() else {
            return false;
        };
        let key = stroke.key.as_str();
        if stroke.modifiers != Default::default() {
            return false;
        }
        match key {
            "escape" => self.completion = None,
            "up" | "down" if !menu.choices.is_empty() => {
                let count = menu.choices.len();
                menu.selected = (menu.selected + if key == "down" { 1 } else { count - 1 }) % count;
                menu.scroll
                    .scroll_to_item(menu.selected, ScrollStrategy::Nearest);
            }
            "left" | "right" | "home" | "end" => {
                self.completion = None;
                cx.notify();
                return false;
            }
            _ => return false,
        }
        cx.notify();
        true
    }
}

// GPUI measures the displayed UTF-8 range, while navigation keeps the native path.
fn ancestor_at<'a>(
    current: &'a Path,
    input: &InputState,
    position: Point<Pixels>,
) -> Option<(std::borrow::Cow<'a, Path>, Range<usize>)> {
    let (offset, _) = input.index_for_mouse_position(position);
    let (target, range) = crate::platform::address_link(current, offset)?;
    let bounds = input.range_to_bounds(&range)?;
    (position.x >= bounds.left() && position.x <= bounds.right()).then_some((target, range))
}
