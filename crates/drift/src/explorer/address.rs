use super::*;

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
        let tab = self.session.active_tab()?;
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
                if tab.window_id == self.window_id && self.session.tab(tab.tab_id).is_some() {
                    self.dispatch(Action::ActivateTab(tab.tab_id), window, cx);
                } else {
                    self.notify(Notice::Error(text::TABS_UNAVAILABLE), cx);
                }
            }
        }
    }

    pub fn submit_address(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.address_probe = None;
        let entered = crate::platform::address_input(text);
        if InternalUri::has_scheme(entered) {
            if let Some(uri) = InternalUri::parse(entered) {
                self.open_internal(uri, window, cx);
            } else {
                self.notify(Notice::Error(text::ADDRESS_INVALID), cx);
            }
            return;
        }
        if entered.is_empty() {
            self.notify(Notice::Error(text::PATH_REQUIRED), cx);
            return;
        }
        let current = self.current_path();
        // An unchanged, lossy display label must never replace a native name.
        if !self.active().is_query_tab()
            && current
                .as_ref()
                .is_some_and(|p| text == p.to_string_lossy())
        {
            if self.page.is_some() {
                self.show_page(None, window, cx);
            } else {
                self.dispatch(Action::Refresh(Empty {}), window, cx);
            }
            return;
        }
        let Some(path) = crate::platform::address_path(current.as_deref(), entered) else {
            self.notify(Notice::Error(text::ADDRESS_INVALID), cx);
            return;
        };
        if path.file_name().is_none()
            || crate::platform::server(&path).is_some()
            || entered.ends_with(['\\', '/'])
        {
            self.dispatch(Action::Navigate(location(&path)), window, cx);
            return;
        }
        let probe = (self.host.address_file)(path.clone());
        self.address_probe = Some(cx.spawn_in(window, async move |this, cx| {
            let file = probe.recv().await.unwrap_or(false);
            let _ = this.update_in(cx, |this, window, cx| {
                this.address_probe = None;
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

    pub(super) fn reset_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address_probe = None;
        self.completion = None;
        self.address_hover = None;
        let text = match self.internal_address() {
            Some(uri) => uri.to_string(),
            None => self
                .current_path()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        self.address.update(cx, |input, cx| {
            let end = text.len();
            input.set_value(text, window, cx);
            input.set_selected_range(end..end, cx);
        });
    }

    pub(crate) fn edit_address(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.address.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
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
            self.current_path()
                .and_then(|path| ancestor_at(&path, input, event.position).map(|(_, range)| range))
        } else {
            None
        };
        if hover != self.address_hover {
            self.address_hover = hover;
            cx.notify();
        }
    }

    pub fn address_click(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !std::mem::take(&mut self.address_pressed) {
            return;
        }
        if let ClickEvent::Mouse(click) = event {
            let delta = click.up.position - click.down.position;
            if delta.x.abs() >= gpui_kit::px(3.) || delta.y.abs() >= gpui_kit::px(3.) {
                return;
            }
        }
        let input = self.address.read(cx);
        if !input.selected_range().is_empty() {
            return;
        }
        if self.page.is_none()
            && let Some(path) = self.current_path()
            && let Some((target, _)) = ancestor_at(&path, input, event.position())
        {
            self.dispatch(Action::Navigate(location(&target)), window, cx);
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

impl Explorer {
    pub(super) fn complete_path(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let input = self.address.read(cx);
        if !input.focus_handle(cx).is_focused(window) || input.is_composing() {
            return false;
        }
        let draft = input.value();
        let current = self.current_path();
        let unchanged = current.as_ref().is_some_and(|p| p.to_str() == Some(&draft));
        let selection = input.selected_range();
        let whole = selection == (0..draft.len());
        if draft.is_empty()
            || InternalUri::has_scheme(&draft)
            || selection.is_empty() && selection.end != draft.len()
        {
            return false;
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
            return false;
        }
        let Some(parent) = crate::platform::address_path(current.as_deref(), base) else {
            return false;
        };
        if replacing || whole {
            self.address.update(cx, |input, cx| {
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
                if let Some(menu) = &this.completion {
                    cx.stop_propagation();
                    if !menu.choices.is_empty() {
                        this.choose_folder(menu.selected, window, cx);
                    }
                }
            });
        });
        let mut menu = Completion {
            _tab: tab,
            base: base.to_owned(),
            add_separator,
            rows: None,
            choices: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            pending: None,
        };
        if current.as_ref() == Some(&parent)
            && self.active().pending.current()
            && matches!(
                self.session.active_tab().and_then(|t| t.directory_load()),
                Some(drift_core::v1::navigation_session::Load::Ready(_))
            )
        {
            menu.rows = Some(self.active().unfiltered_rows().clone());
            menu.filter(self.address.read(cx));
        } else {
            // A private scan has no tab effects and must not install a watch.
            let request_id = 1;
            let request = ListDirectory {
                request_id,
                location: Some(location(&parent)),
            };
            let read = (self.host.scan)(request, None);
            menu.pending = Some(cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { listing::folders(read?, request_id).await })
                    .await;
                let _ = view.update(cx, |this, cx| {
                    let Some(menu) = this.completion.as_mut() else {
                        return;
                    };
                    menu.pending = None;
                    menu.rows = result.ok();
                    menu.filter(this.address.read(cx));
                    cx.notify();
                });
            }));
        }
        self.completion = Some(menu);
        cx.notify();
        true
    }

    pub(super) fn filter_completion(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(menu) = self.completion.as_mut() else {
            return;
        };
        let input = self.address.read(cx);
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

    pub(crate) fn choose_folder(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.completion.take() else {
            return;
        };
        cx.notify();
        let Some(name) = menu.choices.get(index) else {
            return;
        };
        let inserted = self.address.update(cx, |input, cx| {
            let draft = input.value();
            if input.is_composing() || menu.prefix(&draft, input.selected_range()).is_none() {
                return false;
            }
            let separator = if menu.add_separator { "\\" } else { "" };
            input.set_selected_range(menu.base.len()..draft.len(), cx);
            input.replace(format!("{separator}{name}\\"), window, cx);
            true
        });
        if inserted {
            self.complete_path(window, cx);
        }
    }

    pub(super) fn completion_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let stroke = &event.keystroke;
        let menu = self.completion.as_mut().unwrap();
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
