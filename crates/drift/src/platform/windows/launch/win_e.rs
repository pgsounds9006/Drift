//! Some Explorer sessions bypass OpenNewWindow for Win+E. Only the
//! Quick Launch resident may bridge that gesture to the ordinary tab queue.
use std::{
    cell::{Cell, OnceCell},
    sync::mpsc,
    thread,
};

use async_channel::Sender;
use drift_core::v1::{ApplicationRequest as Request, ConfigureRegistration, RegistrationState};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::ProcessIdToSessionId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use windows_registry::CURRENT_USER;

use super::super::sta;

pub(crate) fn direct_launch() -> bool {
    let mut session = 0;
    // SAFETY: the output is a local DWORD for this process's session.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.is_err() {
        return false;
    }
    // This is a shell implementation detail. Never create or change the key.
    CURRENT_USER
        .open(format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{session}\DirectLaunchHandlers"
        ))
        .and_then(|key| key.get_value("microsoft.windows.explorer"))
        .is_ok()
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum ShortcutStatus {
    #[default]
    Inactive,
    Listening,
    Failed,
}

#[derive(Default)]
pub(super) struct Shortcut {
    worker: Cell<Option<Worker>>,
    pub(super) status: Cell<ShortcutStatus>,
}

impl Shortcut {
    pub(super) fn refresh(&self, send: &Sender<Request>) {
        let needed = !drift_launch::packaged()
            && direct_launch()
            && drift_launch::quick_enabled()
            && drift_launch::configure(ConfigureRegistration { enabled: None })
                .is_ok_and(|s| s.state() == RegistrationState::On);
        self.update(needed, || {
            let send = send.clone();
            Worker::start(move || {
                let _ = REQUESTS.with(|slot| slot.set(send));
                Hook::install()
            })
        });
    }

    fn update(&self, needed: bool, start: impl FnOnce() -> Option<Worker>) {
        if let Some(worker) = self.worker.take() {
            if needed && !worker.thread.is_finished() {
                self.worker.set(Some(worker));
                return;
            }
            worker.stop();
        }
        let worker = if needed { start() } else { None };
        self.status.set(match (needed, &worker) {
            (false, _) => ShortcutStatus::Inactive,
            (true, Some(_)) => ShortcutStatus::Listening,
            (true, None) => ShortcutStatus::Failed,
        });
        self.worker.set(worker);
    }
}

impl Drop for Shortcut {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
    }
}

// LowLevelKeyboardProc is dispatched on its installing thread. Keep this
// pump independent of rendering, shell extensions and registry transactions.
struct Worker {
    stop: Sender<()>,
    thread: thread::JoinHandle<()>,
}

thread_local! {
    static REQUESTS: OnceCell<Sender<Request>> = const { OnceCell::new() };
    static CAPTURED: Cell<bool> = const { Cell::new(false) };
}

impl Worker {
    // The guard is both created and dropped on the pump thread.
    fn start<T>(install: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Self> {
        let (stop, stopped) = async_channel::bounded(1);
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("Drift Win+E".into())
            .spawn(move || {
                sta::run(async move {
                    let Some(_guard) = install() else { return };
                    if ready.send(()).is_ok() {
                        let _ = stopped.recv().await;
                    }
                });
            })
            .ok()?;
        started.recv().ok()?;
        Some(Self { stop, thread })
    }

    fn stop(self) {
        self.stop.close();
        let _ = self.thread.join();
    }
}

struct Hook(HHOOK);

impl Hook {
    fn install() -> Option<Self> {
        // SAFETY: this executable and its callback live for the entire pump.
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), Some(module.into()), 0)
                .ok()
                .map(Self)
        }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the installing thread owns this hook until its pump exits.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

unsafe extern "system" fn keyboard(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION the OS supplies this structure for the call.
        let key = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        if key.vkCode == u32::from(VK_E.0)
            && !key.flags.contains(LLKHF_INJECTED)
            && CAPTURED
                .with(|captured| handle_e(captured, key.flags.contains(LLKHF_UP), down, open_tab))
        {
            return LRESULT(1);
        }
    }
    // SAFETY: forward the original message unchanged, including negative codes.
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

fn down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: only the high (currently pressed) bit is used.
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

fn open_tab() -> bool {
    let sent = REQUESTS.with(|slot| {
        slot.get()
            .is_some_and(|s| s.try_send(Request::NewTab).is_ok())
    });
    if !sent {
        return false;
    }
    // Without E the shell would see Win pressed alone. Pair an unassigned
    // virtual key down/up so releasing Win doesn't also open Start.
    let neutral = |dw_flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0xE8),
                dwFlags: dw_flags,
                ..Default::default()
            },
        },
    };
    let inputs = [neutral(Default::default()), neutral(KEYEVENTF_KEYUP)];
    // SAFETY: both records contain initialized keyboard input, no text or pointers.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    true
}

fn handle_e(
    captured: &Cell<bool>,
    up: bool,
    pressed: impl Fn(VIRTUAL_KEY) -> bool,
    open: impl FnOnce() -> bool,
) -> bool {
    if up {
        return captured.replace(false);
    }
    if captured.get() {
        return true;
    }
    // The async state precedes this event. Never take over an E held before Win.
    if !(pressed(VK_LWIN) || pressed(VK_RWIN))
        || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_E]
            .into_iter()
            .any(pressed)
        || !open()
    {
        return false;
    }
    captured.set(true);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_retries_failure_and_owns_one_listener_until_disabled_or_dropped() {
        let shortcut = Shortcut::default();
        let never = || panic!("unexpected listener");
        shortcut.update(false, never);
        shortcut.update(true, || Worker::start(|| None::<()>));
        assert_eq!(shortcut.status.get(), ShortcutStatus::Failed);

        // A sender stands in for the native hook. Its disconnection proves
        // the guard has already dropped before the setting change returns.
        let (guard, released) = mpsc::channel::<()>();
        shortcut.update(true, || Worker::start(move || Some(guard)));
        assert_eq!(shortcut.status.get(), ShortcutStatus::Listening);
        shortcut.update(true, never);
        assert_eq!(released.try_recv(), Err(mpsc::TryRecvError::Empty));
        shortcut.update(false, never);
        assert_eq!(shortcut.status.get(), ShortcutStatus::Inactive);
        assert_eq!(released.try_recv(), Err(mpsc::TryRecvError::Disconnected));

        let (guard, released) = mpsc::channel::<()>();
        shortcut.update(true, || Worker::start(move || Some(guard)));
        drop(shortcut);
        assert_eq!(released.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn one_tab_per_press_even_if_win_is_released_first() {
        let captured = Cell::new(false);
        let never = || panic!("duplicate tab");
        for win in [VK_LWIN, VK_RWIN] {
            assert!(handle_e(&captured, false, |key| key == win, || true));
            assert!(handle_e(&captured, false, |_| false, never));
            assert!(handle_e(&captured, true, |_| false, never));
            assert!(!handle_e(&captured, true, |_| false, never));
        }
    }

    #[test]
    fn leave_other_chords_held_e_and_rejected_requests_to_windows() {
        let captured = Cell::new(false);
        let never = || panic!("unexpected tab");
        assert!(!handle_e(&captured, false, |_| false, never));
        for extra in [VK_CONTROL, VK_SHIFT, VK_MENU, VK_E] {
            assert!(!handle_e(
                &captured,
                false,
                |key| key == VK_LWIN || key == extra,
                never
            ));
        }
        assert!(!handle_e(&captured, false, |key| key == VK_RWIN, || false));
        assert!(!handle_e(&captured, true, |_| false, never));
    }
}
