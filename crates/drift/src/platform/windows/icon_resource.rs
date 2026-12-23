//! Read shell items and local icon resources on a worker. No native handles escape.
use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, Prefix},
};

use image::RgbaImage;
use windows::{
    Win32::{
        Graphics::Gdi::*,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
        },
        UI::{
            Shell::{
                PathIsNetworkPathW, PathParseIconLocationW, SHDefExtractIconW, SHFILEINFOW,
                SHGFI_ADDOVERLAYS, SHGFI_FLAGS, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON,
                SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

// Ask the shell to composite the registered per-item overlay. Providers and
// overlay slots vary by machine and can change for the same path on refresh.
pub(super) fn item(path: &Path, pixels: u16) -> Option<RgbaImage> {
    if !path.is_absolute() {
        return None;
    }
    shell_icon(path, pixels, Default::default(), SHGFI_ADDOVERLAYS)
}

pub(super) fn kind(name: &Path, folder: bool, pixels: u16) -> Option<RgbaImage> {
    let attributes = if folder {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    shell_icon(name, pixels, attributes, SHGFI_USEFILEATTRIBUTES)
}

fn shell_icon(
    path: &Path,
    pixels: u16,
    attributes: FILE_FLAGS_AND_ATTRIBUTES,
    flags: SHGFI_FLAGS,
) -> Option<RgbaImage> {
    if path.as_os_str().as_encoded_bytes().contains(&0) || !(1..=256).contains(&pixels) {
        return None;
    }
    let mut info = SHFILEINFOW::default();
    // SAFETY: the worker owns its apartment. The path and output buffer live
    // through the call. SHGFI_ICON transfers ownership of the returned icon.
    unsafe {
        let size = if i32::from(pixels) <= GetSystemMetrics(SM_CXSMICON) {
            SHGFI_SMALLICON
        } else {
            SHGFI_LARGEICON
        };
        if SHGetFileInfoW(
            &HSTRING::from(path),
            attributes,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | flags | size,
        ) == 0
        {
            return None;
        }
        take_icon(info.hIcon, 256)
    }
}

pub(super) fn extract(source: &OsStr, pixels: u16) -> Option<RgbaImage> {
    if source.is_empty() || source.as_encoded_bytes().contains(&0) || !(1..=256).contains(&pixels) {
        return None;
    }
    let mut location: Vec<_> = source.encode_wide().chain([0]).collect();
    // SAFETY: PathParseIconLocationW edits a private, terminated buffer in place.
    let index = unsafe { PathParseIconLocationW(PWSTR(location.as_mut_ptr())) };
    let end = location.iter().position(|&u| u == 0)?;
    let file = OsString::from_wide(&location[..end]);
    let path = Path::new(&file);
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return None;
    }
    // SAFETY: only local resource paths are accepted. GetIconInfo creates new
    // bitmaps, unlike the borrowed ones returned by GetMenuItemInfoW.
    unsafe {
        let name = PCWSTR(location.as_ptr());
        if PathIsNetworkPathW(name).as_bool() {
            return None;
        }
        let mut icon = HICON::default();
        SHDefExtractIconW(name, index, 0, Some(&mut icon), None, u32::from(pixels))
            .ok()
            .ok()?;
        take_icon(icon, u32::from(pixels).max(32))
    }
}

// SAFETY: the caller must transfer a non-shared icon. GetIconInfo creates
// two owned bitmaps, both of which must be released even on conversion failure.
unsafe fn take_icon(icon: HICON, limit: u32) -> Option<RgbaImage> {
    if icon.is_invalid() {
        return None;
    }
    unsafe {
        let mut info = ICONINFO::default();
        let result = GetIconInfo(icon, &mut info);
        let _ = DestroyIcon(icon);
        result.ok()?;
        let image = bitmap(info.hbmColor, Some(info.hbmMask), limit);
        for handle in [info.hbmColor, info.hbmMask] {
            if !handle.is_invalid() {
                let _ = DeleteObject(handle.into());
            }
        }
        image
    }
}

pub(super) fn bitmap(handle: HBITMAP, mask: Option<HBITMAP>, limit: u32) -> Option<RgbaImage> {
    if handle.is_invalid() || handle.0 as usize <= HBMMENU_POPUP_MINIMIZE.0 as usize {
        return None;
    }
    let (width, height, mut rgba) = read_pixels(handle, limit)?;
    let pixels = rgba.as_chunks_mut::<4>().0;
    if pixels.iter().all(|pixel| pixel[3] == 0) {
        // Older icons carry coverage in a separate monochrome AND mask.
        let mask = mask
            .and_then(|mask| read_pixels(mask, limit))
            .filter(|(w, h, _)| (*w, *h) == (width, height));
        for (i, pixel) in pixels.iter_mut().enumerate() {
            if mask.as_ref().is_some_and(|(_, _, bits)| bits[i * 4] != 0) {
                pixel.fill(0);
            } else {
                pixel[3] = 255;
            }
        }
    }
    for pixel in pixels {
        pixel.swap(0, 2);
    }
    RgbaImage::from_raw(width, height, rgba)
}

fn read_pixels(handle: HBITMAP, limit: u32) -> Option<(u32, u32, Vec<u8>)> {
    let mut object = BITMAP::default();
    let size = size_of::<BITMAP>() as i32;
    // SAFETY: GetObjectW writes at most size bytes to the BITMAP. Limit both
    // dimensions before allocating the exact top-down 32-bit DIB buffer.
    if unsafe { GetObjectW(handle.into(), size, Some((&raw mut object).cast())) } != size {
        return None;
    }
    let (width, height) = (object.bmWidth, object.bmHeight);
    let allowed = 1..=limit as i32;
    if !allowed.contains(&width) || !allowed.contains(&height) {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    // SAFETY: the bitmap stays alive and the DC is released on both outcomes.
    let lines = unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let result = GetDIBits(
            dc,
            handle,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        result
    };
    (lines == height).then_some((width as u32, height as u32, pixels))
}

#[test]
fn standalone_and_embedded_icons_keep_the_same_pixels_at_each_scale() {
    // The app embeds resources/drift.ico as group 1 in drift.rc.
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/drift.ico");
    let mut embedded = std::env::current_exe().unwrap().into_os_string();
    embedded.push(",-1");
    for pixels in [16, 24, 32] {
        let icon = extract(file.as_os_str(), pixels).unwrap();
        let resource = extract(&embedded, pixels).unwrap();
        assert_eq!(icon.dimensions(), (pixels.into(), pixels.into()));
        assert!(icon.pixels().any(|p| p.0[3] != 0));
        assert_eq!(icon, resource);
    }
    for invalid in [
        "",
        "relative.ico",
        r"\\server\share\icon.ico",
        "C:\\bad\0name.ico",
    ] {
        assert!(extract(OsStr::new(invalid), 16).is_none());
    }
}

#[test]
#[ignore = "set DRIFT_TEST_OVERLAY_FILE to a local file with a visible shell overlay"]
fn file_icon_contains_the_registered_overlay() {
    let _session = super::icon_session().unwrap();
    let path = std::path::PathBuf::from(std::env::var_os("DRIFT_TEST_OVERLAY_FILE").unwrap());
    // SAFETY: GetSystemMetrics reads the shell's icon size without a pointer.
    let small = unsafe { GetSystemMetrics(SM_CXSMICON) } as u16;
    for (pixels, size) in [(small, SHGFI_SMALLICON), (small * 2, SHGFI_LARGEICON)] {
        let icon = item(&path, pixels).unwrap();
        let mut base = SHFILEINFOW::default();
        // SAFETY: request an undecorated icon for this same file and release it
        // through the same conversion path used by the worker.
        let plain = unsafe {
            assert_ne!(
                SHGetFileInfoW(
                    &HSTRING::from(path.as_path()),
                    Default::default(),
                    Some(&mut base),
                    size_of::<SHFILEINFOW>() as u32,
                    SHGFI_ICON | size,
                ),
                0
            );
            take_icon(base.hIcon, 256).unwrap()
        };
        assert_eq!(icon.dimensions(), plain.dimensions());
        assert!(icon != plain, "missing overlay at {pixels}px");
    }
}
