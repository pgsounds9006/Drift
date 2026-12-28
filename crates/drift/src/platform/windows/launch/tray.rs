//! One process-owned notification icon. Its invisible top-level window also
//! receives TaskbarCreated after Explorer restarts, even with no GPUI windows.
use std::rc::Rc;

use super::hotkey::Hotkey;
use super::win_e::{Shortcut, ShortcutStatus};
use async_channel::Sender;
use drift_core::v1::{ActivationKey, ApplicationRequest as Request, RegistrationState};
use drift_launch::{
    activation::Server,
    handoff::{MESSAGE, REGISTRATION_CHANGED, RESIDENT},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

const CALLBACK: u32 = WM_APP + 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const OPEN: usize = 1;
const EXIT: usize = 2;

struct Events {
    send: Sender<Request>,
    shortcut: Shortcut,
    hotkey: Hotkey,
    show: u32,
    new_tab: u32,
    recreated: u32,
    changed: u32,
}

pub(crate) struct Resident {
    window: HWND,
    events: Rc<Events>,
    _server: Option<Server>,
}

impl Resident {
    pub(crate) fn start(send: Sender<Request>) -> Option<Self> {
        if drift_launch::handoff::resident(false) {
            return None;
        }
        let requests = send.clone();
        let server = if drift_launch::packaged() {
            None
        } else {
            Some(Server::listen(move || requests.try_send(Request::NewTab).is_ok()).ok()?)
        };
        // SAFETY: the app's STA pumps messages for this window. The subclass
        // holds one reference to Events until WM_NCDESTROY.
        unsafe {
            let events = Rc::new(Events {
                send,
                shortcut: Shortcut::default(),
                hotkey: Hotkey::default(),
                show: RegisterWindowMessageW(RESIDENT),
                new_tab: RegisterWindowMessageW(MESSAGE),
                recreated: RegisterWindowMessageW(w!("TaskbarCreated")),
                changed: RegisterWindowMessageW(REGISTRATION_CHANGED),
            });
            if [
                events.show,
                events.new_tab,
                events.recreated,
                events.changed,
            ]
            .contains(&0)
            {
                return None;
            }
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Drift"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .ok()?;
            let resident = Self {
                window,
                events: events.clone(),
                _server: server,
            };
            let data = Rc::into_raw(events);
            if !SetWindowSubclass(window, Some(receive), 1, data as usize).as_bool() {
                drop(Rc::from_raw(data));
                return None;
            }
            SetPropW(window, RESIDENT, Some(HANDLE(window.0))).ok()?;
            if !add_icon(window) {
                return None;
            }
            resident.refresh_shortcut();
            Some(resident)
        }
    }

    pub(crate) fn apply_activation(&self, key: Option<&ActivationKey>) {
        self.events.hotkey.apply(self.window, key);
    }

    pub(crate) fn activation_status(&self) -> RegistrationState {
        self.events.hotkey.status()
    }

    pub(crate) fn refresh_shortcut(&self) {
        self.events.shortcut.refresh(&self.events.send);
    }

    pub(crate) fn shortcut_status(&self) -> ShortcutStatus {
        self.events.shortcut.status.get()
    }
}

fn icon(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

fn add_icon(window: HWND) -> bool {
    let mut data = icon(window);
    // SAFETY: resource 1 is shared with the main window. The shell copies
    // the fixed-size notification data before returning.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return false;
        };
        let Ok(image) = LoadIconW(Some(module.into()), PCWSTR(std::ptr::without_provenance(1)))
        else {
            return false;
        };
        data.hIcon = image;
        data.uCallbackMessage = CALLBACK;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.szTip[..5].copy_from_slice(w!("Drift").as_wide());
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        (Shell_NotifyIconW(NIM_ADD, &data).as_bool()
            || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool())
            && Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool()
    }
}

impl Drop for Resident {
    fn drop(&mut self) {
        self.apply_activation(None);
        // SAFETY: this object is owned by the STA which created the window.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon(self.window));
            let _ = RemovePropW(self.window, RESIDENT);
            let _ = DestroyWindow(self.window);
        }
    }
}

fn menu(window: HWND, point: POINT) -> Option<Request> {
    // SAFETY: TrackPopupMenu returns a local command id synchronously.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let _ = AppendMenuW(menu, MF_STRING, OPEN, w!("Drift 열기"));
        let _ = AppendMenuW(menu, MF_STRING, EXIT, w!("종료"));
        let _ = SetForegroundWindow(window);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            window,
            None,
        );
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        match selected.0 as usize {
            OPEN => Some(Request::Show),
            EXIT => Some(Request::Quit),
            _ => None,
        }
    }
}

unsafe extern "system" fn receive(
    window: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // SAFETY: the installed subclass owns one Rc. Clone the sender before
    // entering the popup's nested message loop, which can destroy the window.
    unsafe {
        let raw = data as *const Events;
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(window, Some(receive), id);
            drop(Rc::from_raw(raw));
            return DefSubclassProc(window, msg, wp, lp);
        }
        let events = &*raw;
        if msg == events.recreated || msg == events.changed {
            // Messages can only trigger a fresh read of the actual registration.
            events.shortcut.refresh(&events.send);
            if msg == events.recreated {
                add_icon(window);
            }
            return LRESULT(0);
        }
        if msg == WM_HOTKEY && events.hotkey.matches(wp, lp) {
            let _ = events.send.try_send(Request::NewTab);
            return LRESULT(0);
        }
        if msg == CALLBACK && (lp.0 as u32 >> 16) == 1 {
            let send = events.send.clone();
            let request = match lp.0 as u32 & 0xffff {
                NIN_SELECT | NIN_KEYSELECT => Some(Request::Show),
                WM_CONTEXTMENU => menu(
                    window,
                    POINT {
                        x: wp.0 as i16 as i32,
                        y: (wp.0 >> 16) as i16 as i32,
                    },
                ),
                _ => None,
            };
            if let Some(request) = request {
                let _ = send.try_send(request);
            }
            return LRESULT(0);
        }
        if (msg == events.show || msg == events.new_tab) && wp.0 == 0 && lp.0 == 0 {
            let _ = events.send.try_send(if msg == events.show {
                Request::Show
            } else {
                Request::NewTab
            });
            return LRESULT(0);
        }
        DefSubclassProc(window, msg, wp, lp)
    }
}
