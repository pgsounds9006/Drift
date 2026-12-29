//! One decision per dialog. Only explicit activation may commit the captured operation.
use super::*;
use gpui_kit::component::WindowExt;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

pub(crate) struct Confirmation {
    pub title: Message,
    pub detail: Message,
    pub action: Message,
    pub target: Option<PathBuf>,
}

impl Confirmation {
    pub fn open(
        self,
        locale: Locale,
        window: &mut Window,
        cx: &mut App,
        apply: impl FnOnce(&mut Window, &mut App) + 'static,
    ) {
        let cancel = cx.focus_handle();
        let action = cx.focus_handle();
        let initial = Cell::new(true);
        let apply = Rc::new(RefCell::new(Some(apply)));
        window.open_dialog(cx, move |dialog, window, cx| {
            if initial.replace(false) {
                cancel.focus(window, cx);
            }
            let click = apply.clone();
            let keyboard = apply.clone();
            let focused = action.clone();
            let buttons = horizontal()
                .justify_end()
                .gap(GROUP_GAP)
                .flex_wrap()
                .child(
                    Button::new("confirm-action")
                        .track_focus(&action)
                        .label(locale.text(self.action))
                        .on_click(move |_, window, cx| {
                            let Some(run) = click.borrow_mut().take() else {
                                return;
                            };
                            window.close_dialog(cx);
                            run(window, cx);
                        }),
                )
                .child(
                    Button::new("confirm-cancel")
                        .primary()
                        .track_focus(&cancel)
                        .label(locale.text(text::FILE_CANCEL))
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                );
            dialog
                .centered()
                .w(px(460.))
                .overlay_closable(false)
                .title(locale.text(self.title))
                .on_ok(move |_, window, cx| {
                    // Some keymaps route Enter through the dialog itself.
                    if focused.is_focused(window)
                        && let Some(run) = keyboard.borrow_mut().take()
                    {
                        run(window, cx);
                    }
                    true
                })
                .when_some(self.target.as_ref(), |dialog, path| {
                    let full = path.to_string_lossy().into_owned();
                    dialog.child(
                        caption::path_hint(path)
                            .mb(INSET)
                            .id("confirm-target")
                            .aria_label(full.clone())
                            .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
                            .test_support(),
                    )
                })
                .child(
                    div()
                        .id("confirm-detail")
                        .body_text()
                        .whitespace_normal()
                        .child(locale.text(self.detail))
                        .test_support(),
                )
                .footer(buttons)
        });
    }
}
