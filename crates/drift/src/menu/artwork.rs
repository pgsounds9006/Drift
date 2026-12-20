//! Popup-scoped images. A late result only repaints its own row and never
//! rebuilds the menu, resets the selection or changes a command binding.
use std::{cell::OnceCell, rc::Rc, sync::Arc};

use drift_core::v1::{
    MenuBitmap, MenuChoice, MenuItem, MenuKind, MenuSymbol, menu_item::Icon as Source,
};
use gpui_kit::{
    Context, Div, RenderImage,
    assets::IconName,
    base::TestSupportExt,
    component::{Icon, menu::PopupMenu},
    div, img,
    prelude::*,
};
use image::RgbaImage;

use super::{Command, MenuActions};
use crate::{
    explorer::FileAction,
    theme::tokens::{ICON_SIZE, INSET},
};

#[derive(Clone)]
pub(crate) enum RowIcon {
    Symbol(IconName),
    Pixels(Rc<OnceCell<Arc<RenderImage>>>),
    Empty,
}

impl RowIcon {
    pub(crate) fn local(command: Command, kind: MenuKind) -> Self {
        Self::Symbol(match command {
            Command::Open if kind == MenuKind::Folder => IconName::FolderOpen,
            Command::Open => IconName::ExternalLink,
            Command::OpenTab => IconName::SquarePlus,
            Command::Reveal => IconName::FolderOpen,
            Command::NewFolder => IconName::FolderPlus,
            Command::File(action) => match action {
                FileAction::Copy => IconName::Copy,
                FileAction::Cut => IconName::Scissors,
                FileAction::Paste => IconName::ClipboardPaste,
                FileAction::CopyPath => IconName::Link,
                FileAction::Rename => IconName::Pencil,
                FileAction::Delete | FileAction::DeletePermanently => IconName::Trash,
            },
            Command::Pin => IconName::Pin,
            Command::Unpin => IconName::PinOff,
            Command::Refresh => IconName::RefreshCw,
            Command::Run(_) => return Self::Empty,
        })
    }

    pub(super) fn provided(
        item: &MenuItem,
        choice: MenuChoice,
        actions: Option<&Arc<dyn MenuActions>>,
        cx: &Context<PopupMenu>,
    ) -> Self {
        let slot = Rc::new(OnceCell::new());
        match item.icon.as_ref() {
            Some(Source::Symbol(code)) => return symbol(*code).map_or(Self::Empty, Self::Symbol),
            Some(Source::Bitmap(bitmap)) => {
                if let Some(image) = render_image(bitmap.clone()) {
                    install(&slot, image, cx);
                }
            }
            Some(Source::Deferred(_)) => {
                let Some(actions) = actions.cloned() else {
                    return Self::Empty;
                };
                let weak = Rc::downgrade(&slot);
                cx.spawn(async move |popup, cx| {
                    if weak.strong_count() == 0 {
                        return;
                    }
                    let image = cx
                        .background_executor()
                        .spawn(async move { actions.icon(choice).and_then(render_image) })
                        .await;
                    if let (Some(slot), Some(image)) = (weak.upgrade(), image) {
                        let _ = popup.update(cx, |_, cx| {
                            install(&slot, image, cx);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            None => return Self::Empty,
        }
        Self::Pixels(slot)
    }

    pub(crate) fn render(&self, enabled: bool) -> Div {
        let slot = div().size(ICON_SIZE).flex_shrink_0();
        match self {
            Self::Symbol(name) => slot.child(Icon::new(*name).size(ICON_SIZE)),
            Self::Pixels(image) => slot.when_some(image.get(), |slot, image| {
                slot.child(
                    div()
                        .id("menu-bitmap")
                        .size_full()
                        .opacity(if enabled { 1. } else { 0.5 })
                        .child(img(image.clone()).size_full())
                        .test_support(),
                )
            }),
            _ => slot,
        }
    }
}

fn install(slot: &OnceCell<Arc<RenderImage>>, image: Arc<RenderImage>, cx: &Context<PopupMenu>) {
    let _ = slot.set(image.clone());
    cx.on_release(move |_, app| app.drop_image(image, None))
        .detach();
}

fn symbol(code: i32) -> Option<IconName> {
    match MenuSymbol::try_from(code).ok()? {
        MenuSymbol::OpenWith => Some(IconName::AppWindow),
        MenuSymbol::Properties => Some(IconName::Info),
        MenuSymbol::Unspecified => None,
    }
}

pub(super) fn submenu_icon(item: &MenuItem) -> Icon {
    let name = match item.icon {
        Some(Source::Symbol(code)) => symbol(code),
        _ => None,
    };
    Icon::new(name.unwrap_or(IconName::Layers))
        .size(ICON_SIZE)
        .ml(INSET)
}

fn render_image(bitmap: MenuBitmap) -> Option<Arc<RenderImage>> {
    if !bitmap.valid() {
        return None;
    }
    let MenuBitmap {
        width,
        height,
        rgba,
    } = bitmap;
    RgbaImage::from_raw(width, height, rgba).map(crate::icons::render_rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AssetSource;

    #[test]
    fn built_in_menu_symbols_are_bundled() {
        let file_icons = FileAction::ALL.into_iter().map(|action| {
            let RowIcon::Symbol(icon) = RowIcon::local(Command::File(action), MenuKind::File)
            else {
                panic!("Missing icon for {:?}", action.binding().1);
            };
            icon
        });
        let other_icons = [
            IconName::FolderOpen,
            IconName::FolderPlus,
            IconName::ExternalLink,
            IconName::SquarePlus,
            IconName::Pin,
            IconName::PinOff,
            IconName::RefreshCw,
            IconName::Info,
            IconName::AppWindow,
            IconName::Layers,
        ];
        for name in file_icons.chain(other_icons) {
            assert!(
                crate::icons::AppAssets
                    .load(&name.path())
                    .unwrap()
                    .is_some(),
                "{name:?}"
            );
        }
    }

    #[test]
    fn converts_the_entire_menu_icon_including_translucent_edges() {
        let image = render_image(MenuBitmap {
            width: 2,
            height: 2,
            rgba: vec![
                0, 0, 0, 0, 12, 45, 210, 255, 210, 45, 12, 255, 0, 0, 64, 128,
            ],
        })
        .unwrap();
        assert_eq!(
            image.as_bytes(0).unwrap(),
            &[
                0, 0, 0, 0, 210, 45, 12, 255, 12, 45, 210, 255, 127, 0, 0, 128
            ]
        );
    }

    #[test]
    fn malformed_pixels_do_not_reach_the_renderer() {
        for (width, height, bytes) in [(1, 1, 3), (0, 1, 0), (u32::MAX, u32::MAX, 4), (65, 1, 260)]
        {
            assert!(
                render_image(MenuBitmap {
                    width,
                    height,
                    rgba: vec![0; bytes]
                })
                .is_none()
            );
        }
    }
}
