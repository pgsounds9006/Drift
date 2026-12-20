//! Copy borrowed menu bitmaps on the owning STA. Fetch resource files off the UI thread.
use super::super::icon_resource;
use drift_core::v1::{Empty, MenuBitmap, menu_item::Icon};
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    sync::{Arc, OnceLock},
};
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::{
        Shell::{IExplorerCommand, IShellItemArray},
        WindowsAndMessaging::MENUITEMINFOW,
    },
};

fn menu_pixels(image: image::RgbaImage) -> MenuBitmap {
    MenuBitmap {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    }
}

pub(super) enum Artwork {
    Bitmap(MenuBitmap),
    Resource(OsString, OnceLock<Option<MenuBitmap>>),
}

impl Artwork {
    pub(super) fn preview(&self) -> Option<Icon> {
        match self {
            Self::Bitmap(bitmap) => Some(Icon::Bitmap(bitmap.clone())),
            Self::Resource(_, cached) => match cached.get() {
                Some(value) => value.clone().map(Icon::Bitmap),
                None => Some(Icon::Deferred(Empty {})),
            },
        }
    }

    pub(super) fn resolve(&self) -> Option<MenuBitmap> {
        match self {
            Self::Bitmap(bitmap) => Some(bitmap.clone()),
            Self::Resource(location, cached) => cached
                .get_or_init(|| icon_resource::extract(location, 32).map(menu_pixels))
                .clone(),
        }
    }
}

pub(super) fn command_icon(
    command: &IExplorerCommand,
    items: &IShellItemArray,
) -> Option<Arc<Artwork>> {
    // SAFETY: the command and selection belong to this worker. GetIcon returns
    // an owned, null-terminated COM string, never an executable command line.
    let location = unsafe {
        let raw = command.GetIcon(items).ok()?;
        if raw.is_null() {
            return None;
        }
        let location = OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        if location.is_empty() {
            return None;
        }
        location
    };
    Some(Arc::new(Artwork::Resource(location, OnceLock::new())))
}

pub(super) fn menu_bitmap(item: &MENUITEMINFOW) -> Option<Arc<Artwork>> {
    [item.hbmpItem, item.hbmpUnchecked]
        .into_iter()
        .find_map(|handle| icon_resource::bitmap(handle, None, MenuBitmap::MAX_EDGE))
        .map(menu_pixels)
        .map(|image| Arc::new(Artwork::Bitmap(image)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};

    #[test]
    fn menu_pixels_survive_their_owner_and_keep_alpha_and_channel_order() {
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = 2;
        info.bmiHeader.biHeight = -1;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut raw = std::ptr::null_mut();
        // SAFETY: the 2x1 DIB has eight writable bytes. The test owns both
        // handles and deliberately frees them before accessing the copy.
        let icon = unsafe {
            let dib = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut raw, None, 0).unwrap();
            let data = [10u8, 20, 30, 128, 1, 2, 3, 255];
            raw.cast::<u8>()
                .copy_from_nonoverlapping(data.as_ptr(), data.len());
            let menu = CreatePopupMenu().unwrap();
            let item = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_BITMAP | MIIM_ID,
                wID: 1,
                hbmpItem: dib,
                ..Default::default()
            };
            InsertMenuItemW(menu, 0, true, &item).unwrap();
            let copy = menu_bitmap(&super::super::classic::item_info(menu, 0).unwrap());
            DestroyMenu(menu).unwrap();
            assert!(DeleteObject(dib.into()).as_bool());
            copy.unwrap()
        };
        assert_eq!(
            icon.resolve().unwrap().rgba,
            [30, 20, 10, 128, 3, 2, 1, 255]
        );
        assert!(icon_resource::bitmap(HBMMENU_CALLBACK, None, MenuBitmap::MAX_EDGE).is_none());
        assert!(icon_resource::bitmap(HBMMENU_SYSTEM, None, MenuBitmap::MAX_EDGE).is_none());
    }
}
