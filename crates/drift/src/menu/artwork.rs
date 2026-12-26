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
    px,
};
use image::RgbaImage;

use super::{Command, MenuActions};
use crate::{
    explorer::FileAction,
    localization::{Message, text},
    theme::tokens::{ICON_SIZE, scaled},
};

// The popup and the settings page draw the same artwork in the same slot.
#[derive(Clone)]
pub(crate) enum RowIcon {
    Symbol(IconName),
    Pixels(Rc<OnceCell<Arc<RenderImage>>>),
    Empty,
}

impl RowIcon {
    // Pixels a provider already copied, decoded once by the caller that keeps them.
    pub(crate) fn bitmap(bitmap: MenuBitmap) -> Self {
        let slot = Rc::new(OnceCell::new());
        match render_image(bitmap) {
            Some(image) => {
                let _ = slot.set(image);
                Self::Pixels(slot)
            }
            None => Self::Empty,
        }
    }

    pub(super) fn shell(symbol: MenuSymbol) -> Self {
        self::symbol(symbol.into()).map_or(Self::Empty, Self::Symbol)
    }

    pub(crate) fn image(&self) -> Option<Arc<RenderImage>> {
        match self {
            Self::Pixels(image) => image.get().cloned(),
            _ => None,
        }
    }

    pub(super) fn local(command: Command, kind: MenuKind) -> Self {
        Self::Symbol(match command {
            Command::Open if kind == MenuKind::Folder => IconName::FolderOpen,
            Command::Open => IconName::ExternalLink,
            Command::OpenTab => IconName::SquarePlus,
            Command::Analyze => IconName::ChartPie,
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
            Command::Wrap { .. } => IconName::Layers,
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
        let slot = div().size(scaled(ICON_SIZE)).flex_shrink_0();
        match self {
            Self::Symbol(name) => slot.child(Icon::new(*name).size_full()),
            Self::Pixels(_) => slot.when_some(self.image(), |slot, image| {
                slot.child(
                    div()
                        .id("menu-bitmap")
                        .size_full()
                        // Match the small inset already present in the outline symbols.
                        .p(scaled(px(1.)))
                        .opacity(if enabled { 1. } else { 0.5 })
                        .child(img(image.clone()).size_full())
                        .test_support(),
                )
            }),
            _ => slot,
        }
    }
}

// Settings uses the same local icon mapping as the popup. Commands whose icon
// depends on the clicked item use their most common menu form here.
pub(super) fn builtin_icon(message: Message) -> RowIcon {
    if let Some(action) = FileAction::ALL
        .into_iter()
        .find(|action| action.binding().0 == message)
    {
        return RowIcon::local(Command::File(action), MenuKind::File);
    }
    if message == text::MENU_NEW_FOLDER {
        RowIcon::local(Command::NewFolder, MenuKind::Background)
    } else if message == text::MENU_OPEN {
        RowIcon::local(Command::Open, MenuKind::File)
    } else if message == text::MENU_OPEN_TAB {
        RowIcon::local(Command::OpenTab, MenuKind::Folder)
    } else if message == text::MENU_OPEN_WITH {
        RowIcon::shell(MenuSymbol::OpenWith)
    } else if message == text::MENU_REVEAL {
        RowIcon::local(Command::Reveal, MenuKind::File)
    } else if message == text::MENU_REFRESH {
        RowIcon::local(Command::Refresh, MenuKind::Background)
    } else if message == text::MENU_ANALYZE || message == text::MENU_ANALYZE_HERE {
        RowIcon::local(Command::Analyze, MenuKind::Folder)
    } else if message == text::MENU_PIN {
        RowIcon::local(Command::Pin, MenuKind::Folder)
    } else if message == text::MENU_UNPIN {
        RowIcon::local(Command::Unpin, MenuKind::Folder)
    } else if message == text::WRAP_SECTION || message == text::WRAP_GROUP {
        RowIcon::local(
            Command::Wrap {
                id: 0,
                section: false,
            },
            MenuKind::Folder,
        )
    } else if message == text::MENU_PROPERTIES {
        RowIcon::shell(MenuSymbol::Properties)
    } else {
        RowIcon::Empty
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
    Icon::new(name.unwrap_or(IconName::Layers)).size(scaled(ICON_SIZE))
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
    let image = RgbaImage::from_raw(width, height, rgba)?;
    Some(crate::icons::render_rgba(visible_artwork(image)?))
}

// Providers use different amounts of transparent padding. Normalize once
// when decoding, keeping every nonzero-alpha pixel and the aspect ratio.
fn visible_artwork(image: RgbaImage) -> Option<RgbaImage> {
    let (width, height) = image.dimensions();
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[3] != 0 {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
        }
    }
    if right == 0 {
        return None;
    }
    if (left, top, right, bottom) == (0, 0, width, height) {
        return Some(image);
    }
    Some(image::imageops::crop_imm(&image, left, top, right - left, bottom - top).to_image())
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
        for message in crate::menu::builtins() {
            assert!(
                !matches!(builtin_icon(message), RowIcon::Empty),
                "missing icon for {}",
                message.id()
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
    fn transparent_margins_do_not_shrink_a_menu_icon() {
        let mut image = RgbaImage::new(32, 32);
        assert!(visible_artwork(image.clone()).is_none());
        image.put_pixel(7, 5, image::Rgba([1, 0, 0, 1]));
        image.put_pixel(22, 16, image::Rgba([0, 0, 128, 128]));
        let trimmed = visible_artwork(image).unwrap();
        assert_eq!(trimmed.dimensions(), (16, 12));
        assert_eq!(trimmed.get_pixel(0, 0)[3], 1);
        assert_eq!(trimmed.get_pixel(15, 11)[3], 128);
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
