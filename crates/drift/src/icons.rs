//! Presentation-only Shell assets. No file probes or blocking sends during paint.
use std::{
    cell::RefCell,
    collections::HashSet,
    ffi::OsStr,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

use async_channel::Sender;
use gpui_kit::{AssetSource, Context, RenderImage, SharedString, assets};
use image::{Frame, RgbaImage};
use lru::LruCache;

use crate::{explorer::Explorer, platform};

// Shell resources, file icons and menu bitmaps all arrive as premultiplied RGBA.
pub fn render_rgba(mut bitmap: RgbaImage) -> Arc<RenderImage> {
    for pixel in bitmap.pixels_mut() {
        gpui_kit::swap_rgba_pa_to_bgra(&mut pixel.0);
    }
    Arc::new(RenderImage::new([Frame::new(bitmap)]))
}

assets::icon_assets!(
    ExtraAssets,
    [
        Pin,
        PinOff,
        SquarePlus,
        FolderPlus,
        Scissors,
        ClipboardPaste,
        Link,
        Pencil,
        Trash,
        RotateCcwClock,
        List,
        MouseRight,
        Database,
        ListX,
        Undo2,
        FolderOpen,
        LockKeyhole,
        AppWindow,
        Layers,
        Cloud,
        SquareTerminal
    ]
);

pub struct AppAssets;

#[test]
fn list_action_icons_are_in_the_application_bundle() {
    use assets::IconName;
    for icon in [
        IconName::RotateCcwClock,
        IconName::ListX,
        IconName::Undo2,
        IconName::FolderOpen,
        IconName::LockKeyhole,
        IconName::ChartPie,
        IconName::PanelLeft,
        IconName::Folder,
        IconName::Copy,
        IconName::Trash,
        IconName::Link,
    ] {
        let path = icon.path();
        assert!(AppAssets.load(&path).unwrap().is_some(), "{path}");
    }
}

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match ExtraAssets.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = assets::Assets.list(path)?;
        paths.extend(ExtraAssets.list(path)?);
        Ok(paths)
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct Key {
    path: PathBuf,
    pixels: u16,
    probe: Probe,
}

// Directory scans and index queries have independent request sequences. A
// late result must never restore a stale overlay or availability on F5.
#[derive(Clone, Eq, Hash, PartialEq)]
pub enum Scan {
    Directory(u64),
    Search {
        epoch: u64,
        object: Arc<[u8]>,
        modified: Option<i64>,
        size: Option<u64>,
    },
}

impl Scan {
    pub fn probe(self, directory: bool, may_be_placeholder: bool) -> Probe {
        if may_be_placeholder {
            Probe::Placeholder(self)
        } else if directory {
            Probe::Ordinary
        } else {
            Probe::File(self)
        }
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
pub enum Probe {
    /// Type artwork only. An offline observation must never probe the path.
    Kind {
        folder: bool,
    },
    Recycled(Arc<[u8]>),
    Ordinary,
    Folder,
    SyncRoot(Option<Arc<OsStr>>),
    File(Scan),
    Placeholder(Scan),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Availability {
    Online,
    Local,
    Pinned,
}

#[derive(Clone, Default)]
pub struct Artwork {
    pub image: Option<Arc<RenderImage>>,
    pub hidden: bool,
    pub availability: Option<Availability>,
}

// Shortcuts, programs and custom folders may have distinct icons even when
// their suffixes match. The cache must not reuse another item's artwork.
pub struct SystemIcons {
    requests: Sender<Key>,
    pending: RefCell<HashSet<Key>>,
    images: RefCell<LruCache<Key, Artwork>>,
}

impl SystemIcons {
    pub fn start(cx: &mut Context<Explorer>) -> Option<Self> {
        let (requests, work) = async_channel::bounded::<Key>(64);
        let (completed, results) = async_channel::bounded(64);
        thread::Builder::new()
            .name("shell-icons".into())
            .spawn(move || {
                let Some(_session) = platform::icon_session() else {
                    return;
                };
                while let Ok(key) = work.recv_blocking() {
                    let artwork = match &key.probe {
                        Probe::Kind { folder } => Artwork {
                            image: platform::type_icon(&key.path, *folder, key.pixels),
                            ..Default::default()
                        },
                        Probe::Recycled(id) => Artwork {
                            image: platform::recycled_icon(id, key.pixels),
                            ..Default::default()
                        },
                        Probe::SyncRoot(source) => Artwork {
                            image: source
                                .as_deref()
                                .and_then(|s| platform::load_resource(s, key.pixels)),
                            ..Default::default()
                        },
                        Probe::Ordinary | Probe::File(_) => Artwork {
                            image: platform::load_icon(&key.path, key.pixels),
                            ..Default::default()
                        },
                        Probe::Folder | Probe::Placeholder(_) => {
                            platform::checked_artwork(&key.path, key.pixels)
                        }
                    };
                    if completed.send_blocking((key, artwork)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;

        cx.spawn(async move |this, cx| {
            while let Ok(first) = results.recv().await {
                let updated = this.update(cx, |this, cx| {
                    let Some(icons) = &this.host.icons else {
                        return;
                    };
                    let mut images = icons.images.borrow_mut();
                    let ready = std::iter::from_fn(|| results.try_recv().ok());
                    for (key, image) in std::iter::once(first).chain(ready) {
                        icons.pending.borrow_mut().remove(&key);
                        if let Some((_, old)) = images.push(key, image)
                            && let Some(old) = old.image
                        {
                            cx.drop_image(old, None);
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        Some(Self::new(requests))
    }

    fn new(requests: Sender<Key>) -> Self {
        Self {
            requests,
            pending: RefCell::default(),
            images: RefCell::new(LruCache::new(NonZeroUsize::new(512).unwrap())),
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_usage(&self) -> (usize, usize) {
        let images = self.images.borrow();
        let pixels = images
            .iter()
            .filter_map(|(_, artwork)| artwork.image.as_ref())
            .filter_map(|image| image.as_bytes(0))
            .map(<[u8]>::len)
            .sum();
        (images.len(), pixels)
    }

    #[cfg(test)]
    pub fn cached(path: PathBuf, scale: f32, probe: Probe, state: Availability) -> Self {
        Self::with_artwork(
            path,
            scale,
            probe,
            Artwork {
                availability: Some(state),
                ..Default::default()
            },
        )
    }

    #[cfg(test)]
    pub fn with_artwork(path: PathBuf, scale: f32, probe: Probe, artwork: Artwork) -> Self {
        let icons = Self::new(async_channel::bounded(1).0);
        let key = Key {
            path,
            pixels: (16. * scale).round() as u16,
            probe,
        };
        icons.images.borrow_mut().put(key, artwork);
        icons
    }

    pub fn get(&self, path: &Path, scale: f32, probe: Probe) -> Artwork {
        if matches!(probe, Probe::SyncRoot(None)) {
            return Artwork::default();
        }
        let key = Key {
            path: match probe {
                Probe::Kind { folder: true } => PathBuf::from("folder"),
                Probe::Kind { folder: false } => {
                    PathBuf::from("item").with_extension(path.extension().unwrap_or_default())
                }
                _ => path.to_owned(),
            },
            pixels: (16. * scale).round() as u16,
            probe,
        };
        if let Some(image) = self.images.borrow_mut().get(&key) {
            return image.clone();
        }
        let mut pending = self.pending.borrow_mut();
        if !pending.contains(&key) && self.requests.try_send(key.clone()).is_ok() {
            pending.insert(key);
        }
        Artwork::default()
    }
}

#[test]
fn file_icons_coalesce_within_a_scan_but_refresh_per_path_and_source() {
    let (send, requests) = async_channel::bounded(8);
    let icons = SystemIcons::new(send);
    let request = |file: &str, scan: Scan| {
        icons.get(Path::new(file), 1., scan.probe(false, false));
    };
    request("first.pdf", Scan::Directory(1));
    request("first.pdf", Scan::Directory(1));
    request("second.pdf", Scan::Directory(1));
    request("first.pdf", Scan::Directory(2));
    request(
        "first.pdf",
        Scan::Search {
            epoch: 2,
            object: std::sync::Arc::default(),
            modified: None,
            size: None,
        },
    );
    assert_eq!(requests.len(), 4);
}
