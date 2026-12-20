use gpui_kit::{
    App, Bounds, Div, Entity, Pixels, Point, Window, anchored,
    base::TestSupportExt,
    component::{ActiveTheme, menu::PopupMenu},
    div,
    prelude::*,
    px, svg,
};
use std::{cell::Cell, rc::Rc};

use super::player::Frame;
use crate::{
    localization::Locale,
    menu::{self, Command, RowIcon},
};
use drift_core::v1::MenuKind;

// Use the app's menu and its measured row, without binding any shell actions.
pub(super) struct Removal {
    origin: Point<Pixels>,
    menu: Entity<PopupMenu>,
    target: Rc<Cell<Option<Bounds<Pixels>>>>,
    hovered: Rc<Cell<bool>>,
}

impl Removal {
    pub fn new(origin: Point<Pixels>, locale: Locale, window: &mut Window, cx: &mut App) -> Self {
        let target = Rc::new(Cell::new(None));
        let hovered = Rc::new(Cell::new(false));
        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
            let mut menu = menu::popup(window, cx, menu);
            for (name, command) in menu::local_actions(MenuKind::Folder, Some(true), false, false) {
                let target = target.clone();
                let hovered = hovered.clone();
                menu = menu.item(menu::command_row(
                    locale.text(name).into(),
                    true,
                    false,
                    RowIcon::local(command, MenuKind::Folder),
                    None,
                    move |row, cx| {
                        if !matches!(command, Command::Unpin) {
                            return row;
                        }
                        let target = target.clone();
                        row.when(hovered.get(), |row| {
                            row.rounded(cx.theme().radius)
                                .bg(cx.theme().accent)
                                .text_color(cx.theme().accent_foreground)
                        })
                        .on_children_prepainted(move |children, _, _| {
                            target.set(children.last().copied());
                        })
                    },
                ));
            }
            menu
        });
        Self {
            origin,
            menu,
            target,
            hovered,
        }
    }

    pub fn target(&self) -> Option<Point<Pixels>> {
        self.target.get().map(|b| b.center())
    }

    pub fn point_at(&self, at: Point<Pixels>, cx: &mut App) {
        let over = self.target.get().is_some_and(|b| b.contains(&at));
        if self.hovered.replace(over) != over {
            self.menu.update(cx, |_, cx| cx.notify());
        }
    }
}

// Two filled paths keep the pointer legible against either light or dark
// content. The hot spot stays at the requested point throughout the press.
const POINTER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 28"><path d="M1 1 L21 15 L12 16 L17 25 L12 27 L8 18 L1 24 Z"/></svg>"#;

pub(super) fn draw(frame: &Frame, at: Point<Pixels>, cx: &App) -> Div {
    let edge = if frame.pressed { 20. } else { 24. };
    let cursor = div()
        .id("lesson-pointer")
        .absolute()
        .left(at.x - px(1.))
        .top(at.y - px(1.))
        .w(px(edge))
        .h(px(edge * 7. / 6.))
        .child(
            svg()
                .data(POINTER)
                .absolute()
                .size_full()
                .text_color(gpui_kit::white()),
        )
        .child(
            svg()
                .data(POINTER)
                .absolute()
                .top(px(2.2))
                .left(px(1.3))
                .w(px(edge - 5.))
                .h(px((edge - 5.) * 7. / 6.))
                .text_color(gpui_kit::black()),
        )
        .test_support();
    div()
        .absolute()
        .inset_0()
        .when_some(frame.removal.as_ref(), |root, removal| {
            root.child(
                anchored()
                    .position(removal.origin)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("lesson-removal")
                            .child(removal.menu.clone())
                            .test_support(),
                    ),
            )
        })
        .when_some(frame.preview.as_ref(), |root, preview| {
            root.child(
                anchored()
                    .position(at + gpui_kit::point(px(15.), px(12.)))
                    .snap_to_window_with_margin(px(6.))
                    .child(preview.draw(false, cx).id("lesson-preview").test_support()),
            )
        })
        .child(cursor)
}
