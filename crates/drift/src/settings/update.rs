//! One worker for the entire process, including the windowless tray session.
//! Only the host that has returned from the UI event loop can start Setup.
use std::{
    cell::RefCell,
    fs::{self, File},
    io,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    time::Duration,
};

use drift_update::{Feed, Source};
use gpui_kit::{App, Global};

use super::config;
use crate::{
    localization::{Message, text},
    shortcuts,
};

const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

pub(crate) enum State {
    Idle,
    Checking,
    Ready,
    Message(Message),
}

struct Ready {
    source: Source,
    path: PathBuf,
    // Deny writes and replacement from final verification through CreateProcess.
    _lock: File,
    restart_tray: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Pending(Rc<RefCell<Option<Ready>>>);

pub(crate) struct Updates {
    pub state: State,
    source: Option<Source>,
    pending: Pending,
    worker: bool,
    timer: Option<gpui_kit::Task<()>>,
}

impl Global for Updates {}

pub(super) fn legacy_source() -> Option<String> {
    if !drift_launch::installed() {
        return None;
    }
    windows_registry::CURRENT_USER
        .open(r"Software\Drift\Installation")
        .ok()?
        .get_string("Source")
        .ok()
}

fn configured() -> Option<Source> {
    let path = shortcuts::Store::user_file()?.with_file_name(config::FILE);
    config::source(&fs::read(path).ok()?).ok().flatten()
}

impl Pending {
    pub fn register(&self, background: bool, cx: &mut App) {
        cx.set_global(Updates {
            state: State::Idle,
            source: None,
            pending: self.clone(),
            worker: false,
            timer: None,
        });
        if background {
            Updates::configure(configured(), cx);
        }
        cx.on_window_closed(|cx, _| resume_if_idle(cx)).detach();
    }

    pub fn install(self) {
        let Some(ready) = self.0.take() else { return };
        if !drift_launch::installed() || configured().as_ref() != Some(&ready.source) {
            return;
        }
        let mut setup = Command::new(&ready.path);
        setup.args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/NORESTARTAPPLICATIONS",
        ]);
        if ready.restart_tray {
            setup.arg("/DriftResumeTray=1");
        }
        // Setup checks AppMutex again. A newer instance or a locked file
        // defers the operation to another launch, never kill a user process.
        if let Some(parent) = ready.path.parent() {
            let _ = setup.current_dir(parent).spawn();
        }
    }
}

fn resume_if_idle(cx: &mut App) {
    if !cx.windows().is_empty() || !matches!(cx.global::<Updates>().state, State::Ready) {
        return;
    }
    // Let a new activation reopen a window before cycling a resident session.
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(10))
            .await;
        cx.update(|cx| {
            if cx.windows().is_empty() && crate::lifetime::resident(cx) {
                let pending = cx.global::<Updates>().pending.clone();
                let mut slot = pending.0.borrow_mut();
                let Some(ready) = slot.as_mut() else { return };
                if configured().as_ref() != Some(&ready.source) {
                    return;
                }
                ready.restart_tray = true;
                drop(slot);
                cx.quit();
            }
        });
    })
    .detach();
}

fn download(source: Source, key: &Path, cache: &Path) -> io::Result<Option<Ready>> {
    let feed = Feed {
        root: source.clone(),
        public_key: fs::read(key)?,
    };
    let version = env!("CARGO_PKG_VERSION");
    let Some(offer) = feed.check(version)? else {
        return Ok(None);
    };
    let digest = offer.installer.clone();
    let path = feed.stage(version, offer, cache)?;
    let mut lock = File::options().read(true).share_mode(1).open(&path)?;
    if Some(drift_update::measure(&mut lock)?) != digest {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(Ready {
        source,
        path,
        _lock: lock,
        restart_tray: false,
    }))
}

impl Updates {
    pub fn visible(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>().filter(|u| u.source.is_some())
    }

    pub fn configure(source: Option<Source>, cx: &mut App) {
        let Some(current) = cx.try_global::<Self>() else {
            return;
        };
        if current.source == source {
            return;
        }
        let updates = cx.global_mut::<Self>();
        updates.pending.0.take();
        updates.state = State::Idle;
        updates.source = source;
        updates.timer = None;
        if updates.source.is_none() {
            return;
        }
        let timer = cx.spawn(async move |cx| {
            let mut delay = Duration::from_secs(2);
            loop {
                cx.background_executor().timer(delay).await;
                cx.update(Self::check);
                delay = INTERVAL;
            }
        });
        cx.global_mut::<Self>().timer = Some(timer);
    }

    pub fn check(cx: &mut App) {
        let updates = cx.global_mut::<Self>();
        if updates.worker || matches!(updates.state, State::Ready) {
            return;
        }
        let Some(source) = updates.source.clone() else {
            return;
        };
        updates.worker = true;
        updates.state = State::Checking;
        cx.refresh_windows();
        let (tx, rx) = async_channel::bounded(1);
        // SMB may block indefinitely. Do not occupy a GPUI pool thread or
        // wait for a network operation when quitting.
        let task_source = source.clone();
        let start = std::thread::Builder::new()
            .name("drift-update".into())
            .spawn(move || {
                let result = (|| {
                    if configured().as_ref() != Some(&task_source) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    let key = std::env::current_exe()?.with_file_name("update.pub");
                    let cache = dirs::data_local_dir()
                        .ok_or(io::ErrorKind::NotFound)?
                        .join(r"Drift\Updates");
                    download(task_source, &key, &cache)
                })();
                let _ = tx.try_send(result);
            });
        if start.is_err() {
            let updates = cx.global_mut::<Self>();
            updates.worker = false;
            updates.state = State::Message(text::UPDATE_START_ERROR);
            return;
        }
        cx.spawn(async move |cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(io::ErrorKind::Interrupted.into()));
            cx.update(|cx| {
                let updates = cx.global_mut::<Self>();
                updates.worker = false;
                if updates.source.as_ref() != Some(&source) {
                    Self::check(cx);
                    return;
                }
                updates.state = match result {
                    Ok(Some(ready)) => {
                        updates.pending.0.replace(Some(ready));
                        State::Ready
                    }
                    Ok(None) => State::Message(text::UPDATE_CURRENT),
                    Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                        State::Message(text::UPDATE_INVALID)
                    }
                    Err(_) => State::Message(text::UPDATE_UNAVAILABLE),
                };
                cx.refresh_windows();
                resume_if_idle(cx);
            });
        })
        .detach();
    }
}
