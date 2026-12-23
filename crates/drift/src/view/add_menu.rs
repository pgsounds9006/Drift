//! The plus button always creates a tab. Hover only previews its commands.
use super::*;

#[derive(Default)]
pub(crate) struct AddMenu {
    open: bool,
    pinned: bool,
    trigger: bool,
    popup: bool,
    timer: Option<Task<()>>,
}

impl AddMenu {
    pub(crate) fn visible(&self) -> bool {
        self.open
    }
}

impl Explorer {
    fn hover_add(&mut self, trigger: bool, over: bool, cx: &mut Context<Self>) {
        let menu = &mut self.add_menu;
        if trigger {
            menu.trigger = over;
        } else {
            menu.popup = over;
        }
        menu.timer = None;
        let show = menu.trigger || menu.popup;
        if menu.pinned || show == menu.open || cx.has_active_drag() || self.menu_session.is_some() {
            return;
        }
        menu.timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(if show { 150 } else { 200 }))
                .await;
            let _ = view.update(cx, |view, cx| {
                view.add_menu.open = show
                    && !cx.has_active_drag()
                    && view.menu_session.is_none()
                    && view.page.is_none();
                cx.notify();
            });
        }));
    }

    pub(super) fn add_trigger(&self, show_keys: bool, p: Palette, cx: &Context<Self>) -> Div {
        let add = self.tab_buttons.add.clone();
        div()
            .on_children_prepainted(move |bounds, _, _| {
                add.set(bounds.first().map(|b| b.center()));
            })
            .child(
                div()
                    .id("add-trigger")
                    .on_hover(
                        cx.listener(|this, over: &bool, _, cx| this.hover_add(true, *over, cx)),
                    )
                    .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.add_menu.timer = None;
                        if event.button == MouseButton::Right && !cx.has_active_drag() {
                            this.add_menu.open = true;
                            this.add_menu.pinned = true;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(keys::toolbar_button(
                        "new",
                        Control::NewTab,
                        IconName::Plus,
                        self,
                        show_keys.then_some(p),
                        None,
                        cx,
                    )),
            )
    }

    pub(super) fn add_popup(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement + use<> {
        use gpui_kit::assets::IconName;
        let popup = div()
            .id("add-menu")
            .occlude()
            .w(px(196.))
            .p(INSET)
            .rounded(GROUP_GAP)
            .border_1()
            .border_color(p.line)
            .bg(p.paper)
            .shadow_md()
            .on_hover(cx.listener(|this, over: &bool, _, cx| this.hover_add(false, *over, cx)))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.add_menu = AddMenu::default();
                cx.notify();
            }))
            .children(
                [
                    ("add-new", Control::NewTab, IconName::Plus),
                    ("add-recent", Control::Recent, IconName::RotateCcwClock),
                ]
                .map(|(id, command, symbol)| {
                    let label = control_name(self.locale, command);
                    horizontal()
                        .id(id)
                        .role(Role::MenuItem)
                        .aria_label(label)
                        .w_full()
                        .h(ROW_HEIGHT * p.zoom)
                        .px(PANE_INSET)
                        .gap(GROUP_GAP)
                        .rounded(ROW_RADIUS)
                        .hover(|style| style.bg(p.states.hover))
                        .active(|style| style.bg(p.states.pressed))
                        .child(icon(symbol))
                        .child(div().flex_1().truncate().child(label))
                        .child(
                            div()
                                .secondary_text()
                                .text_color(p.dim)
                                .child(self.settings.keyboard.chord(command)),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.add_menu = AddMenu::default();
                            this.invoke_control(command, None, w, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .test_support()
                }),
            )
            .test_support();
        deferred(
            anchored()
                .position(point(p.title_inset(), p.title_height() - INSET))
                .snap_to_window_with_margin(INSET)
                .child(popup),
        )
        .with_priority(base::POPUP_PRIORITY)
    }
}
