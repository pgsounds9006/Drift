//! The session outlives individual windows only while quick launch is active.
use std::path::PathBuf;

use async_channel::Sender;
use drift_core::v1::{ActivationKey, ApplicationRequest as Request};
use gpui_kit::*;

use crate::{
    explorer::Explorer,
    platform::launch::{self, Resident, Starting},
};

struct Session {
    send: Sender<Request>,
    resident: Option<Resident>,
    window: Option<(AnyWindowHandle, WeakEntity<Explorer>)>,
}

impl Global for Session {}

pub(crate) fn resident(cx: &App) -> bool {
    tray(cx).is_some()
}

pub(crate) fn tray(cx: &App) -> Option<&Resident> {
    cx.try_global::<Session>()?.resident.as_ref()
}

pub(crate) fn apply_activation(key: Option<&ActivationKey>, cx: &App) {
    if let Some(tray) = tray(cx) {
        tray.apply_activation(key);
    }
}

pub(crate) fn set_resident(enabled: bool, cx: &mut App) -> bool {
    let session = cx.global_mut::<Session>();
    let was_running = session.resident.is_some();
    if enabled && !was_running {
        session.resident = Resident::start(session.send.clone());
    } else if !enabled {
        session.resident = None;
    } else if let Some(tray) = &session.resident {
        tray.refresh_shortcut();
    }
    let running = session.resident.is_some();
    if enabled
        && running
        && let Some((_, weak)) = &session.window
        && let Some(view) = weak.upgrade()
    {
        let keyboard = &view.read(cx).settings.keyboard;
        apply_activation(keyboard.activation(), cx);
    }
    cx.set_quit_mode(if running {
        QuitMode::Explicit
    } else {
        QuitMode::LastWindowClosed
    });
    if was_running && !running && cx.windows().is_empty() {
        cx.quit();
    }
    running == enabled
}

pub(crate) fn attach(view: &Entity<Explorer>, window: &Window, cx: &mut App) {
    let session = cx.global_mut::<Session>();
    session.window = Some((window.window_handle(), view.downgrade()));
    launch::listen(window, session.send.clone());
    apply_activation(view.read(cx).settings.keyboard.activation(), cx);
}

fn deliver(request: Request, cx: &mut App) -> Option<Task<bool>> {
    let session = cx.global::<Session>();
    if let Some((window, weak)) = &session.window
        && let Some(view) = weak.upgrade()
        && window
            .update(cx, |_, w, cx| {
                w.activate_window();
                if request == Request::NewTab {
                    view.update(cx, |view, cx| view.new_tab(w, cx));
                }
            })
            .is_ok()
    {
        return None;
    }
    Some(crate::open_window(Vec::new(), None, cx))
}

pub(crate) fn run(
    cx: &mut App,
    quick: bool,
    starting: Option<Starting>,
    initial: Option<(Vec<PathBuf>, Option<String>)>,
) {
    let (send, requests) = async_channel::bounded(32);
    cx.set_global(Session {
        send,
        resident: None,
        window: None,
    });
    // Tear down shell registration while the platform's STA is still alive.
    cx.on_app_quit(|cx| {
        cx.remove_global::<Session>();
        // GPUI drops windows before polling quit futures and bounds the total
        // shutdown time. Only then are the last cache batches ready to drain.
        async { crate::storage::cache_writes(None).await }
    })
    .detach();
    let ready = set_resident(quick, cx);
    if initial.is_none() && !ready {
        cx.quit();
        return;
    }
    if initial.is_none() && quick {
        apply_activation(
            crate::settings::keyboard::background_activation().as_ref(),
            cx,
        );
    }
    let opening = initial.map(|(folders, address)| crate::open_window(folders, address, cx));
    cx.spawn(async move |cx| {
        if let Some(open) = opening
            && !open.await
        {
            cx.update(|cx| cx.quit());
            return;
        }
        drop(starting);
        // Wait for creation to finish before consuming another request.
        // Two activations while closed mean one restored window and one new tab.
        while let Ok(request) = requests.recv().await {
            match request {
                Request::Quit => {
                    cx.update(|cx| cx.quit());
                    break;
                }
                Request::Show | Request::NewTab => {
                    if let Some(open) = cx.update(|cx| deliver(request, cx)) {
                        let _ = open.await;
                    }
                }
                Request::Unspecified => {}
            }
        }
    })
    .detach();
}
