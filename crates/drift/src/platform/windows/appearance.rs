//! Windows can change the default app mode independently of the shell and accent.
//! All sources wake the same UI task to publish the latest system settings.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    thread,
};

use async_channel::{Receiver, Sender};
use drift_core::v1::preferences::TabBackdrop;
use gpui_kit::{App, Task, Window, WindowAppearance, WindowBackgroundAppearance, rgb};
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
        System::{
            Registry::{HKEY, REG_NOTIFY_CHANGE_LAST_SET, RegNotifyChangeKeyValue},
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
        },
    },
    core::IInspectable,
};
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

use super::presentation;
use crate::theme::SystemAppearance;

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

fn app_mode(value: Option<u32>, fallback: impl FnOnce() -> WindowAppearance) -> WindowAppearance {
    match value {
        Some(0) => WindowAppearance::Dark,
        Some(1) => WindowAppearance::Light,
        _ => fallback(),
    }
}

// All supported materials use the documented system backdrop API.
fn supports_system_backdrops() -> bool {
    LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_string("CurrentBuildNumber"))
        .ok()
        .and_then(|build| build.parse::<u32>().ok())
        .is_some_and(|build| build >= 22621)
}

fn colors(settings: Option<&UISettings>, supported: bool, cx: &App) -> SystemAppearance {
    let key = CURRENT_USER.open(PERSONALIZE).ok();
    let read = |name: &str| key.as_ref()?.get_u32(name).ok();
    let mode = app_mode(read("AppsUseLightTheme"), || cx.window_appearance());
    let accent = settings
        .and_then(|s| s.GetColorValue(UIColorType::Accent).ok())
        .map(|color| rgb(u32::from_be_bytes([0, color.R, color.G, color.B])).into());
    let transparency = supported
        && read("EnableTransparency") != Some(0)
        && settings.is_some_and(|s| s.AdvancedEffectsEnabled().unwrap_or(false));
    SystemAppearance {
        mode,
        accent,
        transparency,
    }
}

pub fn set_window_mode(window: &Window, dark: bool, backdrop: TabBackdrop) {
    if let Some(hwnd) = presentation::handle(window) {
        // GPUI normally follows the system. Keep the native frame and the
        // backdrop in sync with the effective, possibly pinned, app mode.
        let value = i32::from(dark);
        // SAFETY: the HWND belongs to this window. DWM reads a BOOL immediately.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const value).cast(),
                size_of_val(&value) as u32,
            );
        }
    }
    window.set_background_appearance(match backdrop {
        TabBackdrop::Acrylic => WindowBackgroundAppearance::Blurred,
        TabBackdrop::Solid => WindowBackgroundAppearance::Opaque,
        TabBackdrop::Mica => WindowBackgroundAppearance::MicaBackdrop,
        TabBackdrop::MicaAlt => WindowBackgroundAppearance::MicaAltBackdrop,
    });
}

fn event() -> Option<OwnedHandle> {
    // SAFETY: a successful call transfers one unnamed auto-reset event to us.
    unsafe {
        Some(OwnedHandle::from_raw_handle(
            CreateEventW(None, false, false, None).ok()?.0,
        ))
    }
}

struct ModeWatch {
    stop: OwnedHandle,
    worker: Option<thread::JoinHandle<()>>,
}

impl ModeWatch {
    fn start(wake: Sender<()>) -> Option<Self> {
        let stop = event()?;
        let cancel = stop.try_clone().ok()?;
        let worker = thread::Builder::new()
            .name("drift-app-mode".into())
            .spawn(move || {
                let Some(changed) = event() else { return };
                let Ok(key) = CURRENT_USER.open(PERSONALIZE) else {
                    return;
                };
                let handles = [
                    HANDLE(cancel.as_raw_handle()),
                    HANDLE(changed.as_raw_handle()),
                ];
                loop {
                    // SAFETY: the read-only key and both events stay alive on this
                    // thread until the wait returns. Closing the key cancels its watch.
                    let status = unsafe {
                        RegNotifyChangeKeyValue(
                            HKEY(key.as_raw()),
                            false,
                            REG_NOTIFY_CHANGE_LAST_SET,
                            Some(handles[1]),
                            true,
                        )
                    };
                    if status.0 != 0 || wake.is_closed() {
                        break;
                    }
                    // Arm before reading, including the first time. A burst of writes
                    // can be coalesced because the receiver reads the latest value.
                    let _ = wake.try_send(());
                    // SAFETY: cancellation is first so shutdown wins simultaneous signals.
                    let result = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                    if result.0 != WAIT_OBJECT_0.0 + 1 {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for ModeWatch {
    fn drop(&mut self) {
        // SAFETY: stop and the worker's cancel handle refer to the same event.
        if unsafe { SetEvent(HANDLE(self.stop.as_raw_handle())) }.is_ok()
            && let Some(worker) = self.worker.take()
        {
            let _ = worker.join();
        }
    }
}

struct ColorWatch {
    wake: Sender<()>,
    settings: Option<UISettings>,
    accent: Option<i64>,
    effects: Option<i64>,
    _mode: Option<ModeWatch>,
    _updates: Task<()>,
}

impl ColorWatch {
    fn changed(&self) {
        let _ = self.wake.try_send(());
    }
}

impl Drop for ColorWatch {
    fn drop(&mut self) {
        if let Some(settings) = &self.settings {
            if let Some(cookie) = self.accent {
                let _ = settings.RemoveColorValuesChanged(cookie);
            }
            if let Some(cookie) = self.effects {
                let _ = settings.RemoveAdvancedEffectsEnabledChanged(cookie);
            }
        }
    }
}

fn follow(
    window: &Window,
    cx: &mut App,
    signals: Receiver<()>,
    read: impl Fn(&App) -> SystemAppearance + 'static,
) -> Task<()> {
    let mut last = read(cx);
    let mut frame = window.appearance();
    cx.set_global(last);
    window.spawn(cx, async move |cx| {
        while signals.recv().await.is_ok() {
            let result = cx.update(|window, cx| {
                let next = read(cx);
                // GPUI can reset the native dark frame after the registry
                // notification. Reapply Drift's mode on that later event too.
                if next == last && frame == window.appearance() {
                    return;
                }
                frame = window.appearance();
                cx.set_global(next);
                last = next;
                window.refresh();
                // Wake an idle native window without waiting for pointer input.
                if let Some(hwnd) = presentation::handle(window) {
                    presentation::request_paint(hwnd);
                }
            });
            if result.is_err() {
                break;
            }
        }
    })
}

pub fn attach_window(window: &Window, cx: &mut App) {
    presentation::attach(window);
    let (wake, signals) = async_channel::bounded(1);
    let mode = ModeWatch::start(wake.clone());
    let settings = UISettings::new().ok();
    let notify = wake.clone();
    let handler = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
        let _ = notify.try_send(());
        Ok(())
    });
    let supported = supports_system_backdrops();
    let accent = settings
        .as_ref()
        .and_then(|s| s.ColorValuesChanged(&handler).ok());
    let effects = settings
        .as_ref()
        .and_then(|s| s.AdvancedEffectsEnabledChanged(&handler).ok());
    let watch = ColorWatch {
        wake,
        settings: settings.clone(),
        accent,
        effects,
        _mode: mode,
        _updates: follow(window, cx, signals, move |cx| {
            colors(settings.as_ref(), supported, cx)
        }),
    };
    // The observer owns the subscriptions for exactly this window's lifetime.
    window
        .observe_window_appearance(move |_, _| watch.changed())
        .detach();
}

#[cfg(test)]
#[gpui_kit::test]
fn idle_window_follows_app_mode_even_when_system_appearance_is_unchanged(
    cx: &mut gpui_kit::TestAppContext,
) {
    use std::{cell::Cell, rc::Rc};

    use gpui_kit::{AppContext, Empty, px, size};

    cx.update(gpui_kit::init);
    let window = cx.open_window(size(px(600.), px(400.)), |_, _| Empty);
    let (wake, signals) = async_channel::bounded(1);
    let mode = Rc::new(Cell::new(Some(1)));
    let source = mode.clone();
    let transparency = Rc::new(Cell::new(false));
    let effects = transparency.clone();
    let _watch = cx
        .update_window(window.into(), |_, window, cx| {
            follow(window, cx, signals, move |_| SystemAppearance {
                mode: app_mode(source.get(), || WindowAppearance::Dark),
                accent: None,
                transparency: effects.get(),
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(SystemAppearance::current(cx).mode, WindowAppearance::Light));
    // No window input or explicit frame between the signal and the assertion.
    for (value, dark, glass) in [
        (Some(0), true, false),
        (Some(0), true, true),
        (Some(1), false, true),
        (Some(1), false, false),
        (None, true, false),
    ] {
        mode.set(value);
        transparency.set(glass);
        wake.try_send(()).unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let system = SystemAppearance::current(cx);
            assert_eq!(system.mode == WindowAppearance::Dark, dark);
            assert_eq!(system.transparency, glass);
        });
    }
}
