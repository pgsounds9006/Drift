//! A single optional global shortcut on the tray window. Independent of
//! the Explorer verb and its Win+E fallback. No additional keyboard hook.
use drift_core::v1::{ActivationKey, RegistrationState};
use std::cell::Cell;
use windows::{
    Win32::{
        Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, HWND, LPARAM, WPARAM},
        UI::Input::KeyboardAndMouse::*,
    },
    core::HRESULT,
};

const ID: i32 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Chord {
    modifiers: HOT_KEY_MODIFIERS,
    key: u32,
}

impl Chord {
    fn from_binding(binding: &ActivationKey) -> Option<Self> {
        let &[key] = binding.key.as_bytes() else {
            return None;
        };
        if !key.is_ascii_alphanumeric() {
            return None;
        }
        let mut modifiers = MOD_WIN;
        if binding.control {
            modifiers |= MOD_CONTROL;
        }
        if binding.alt {
            modifiers |= MOD_ALT;
        }
        if binding.shift {
            modifiers |= MOD_SHIFT;
        }
        (modifiers != MOD_WIN).then_some(Self {
            modifiers,
            key: key.to_ascii_uppercase().into(),
        })
    }
}

#[derive(Default)]
pub(super) struct Hotkey {
    registered: Cell<Option<Chord>>,
    error: Cell<Option<RegistrationState>>,
}

impl Hotkey {
    pub(super) fn status(&self) -> RegistrationState {
        self.error.get().unwrap_or_else(|| {
            if self.registered.get().is_some() {
                RegistrationState::On
            } else {
                RegistrationState::Off
            }
        })
    }

    pub(super) fn apply(&self, window: HWND, key: Option<&ActivationKey>) {
        let next = key.and_then(Chord::from_binding);
        self.error.set(None);
        if next != self.registered.get() {
            // SAFETY: the tray owns this window and calls us on its message thread.
            // Windows keeps both assignments if an id is reused without unregistering.
            unsafe {
                if self.registered.get().is_some() {
                    if UnregisterHotKey(Some(window), ID).is_err() {
                        self.error.set(Some(RegistrationState::RepairRequired));
                        return;
                    }
                    self.registered.set(None);
                }
                if let Some(chord) = next {
                    match RegisterHotKey(
                        Some(window),
                        ID,
                        chord.modifiers | MOD_NOREPEAT,
                        chord.key,
                    ) {
                        Ok(()) => self.registered.set(Some(chord)),
                        Err(e) => self.error.set(Some(
                            if e.code() == HRESULT::from_win32(ERROR_HOTKEY_ALREADY_REGISTERED.0) {
                                RegistrationState::Conflict
                            } else {
                                RegistrationState::Unavailable
                            },
                        )),
                    }
                }
            }
        }
        if key.is_some() && next.is_none() {
            self.error.set(Some(RegistrationState::Unavailable));
        }
    }

    pub(super) fn matches(&self, id: WPARAM, data: LPARAM) -> bool {
        // Ignore queued messages for a binding that has since been changed.
        self.error.get().is_none()
            && id.0 == ID as usize
            && self.registered.get().is_some_and(|chord| {
                let data = data.0 as u32;
                data >> 16 == chord.key && (data & 0xffff & !MOD_NOREPEAT.0) == chord.modifiers.0
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{Win32::UI::WindowsAndMessaging::*, core::w};

    #[test]
    #[ignore = "requires Win+Alt+E and Win+Shift+E to be free on the interactive desktop"]
    fn registration_rebinds_and_handles_conflicts_without_a_hook() {
        struct Window(HWND);
        impl Window {
            fn new() -> Self {
                // SAFETY: hidden, owned by this test thread, no user data or callbacks.
                Self(unsafe {
                    CreateWindowExW(
                        WS_EX_TOOLWINDOW,
                        w!("STATIC"),
                        w!("Drift hotkey test"),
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
                    .unwrap()
                })
            }
        }
        impl Drop for Window {
            fn drop(&mut self) {
                // SAFETY: only this test thread owns the window.
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let a = Window::new();
        let b = Window::new();
        let first = Hotkey::default();
        let other = Hotkey::default();
        let alt = ActivationKey {
            key: "E".into(),
            alt: true,
            ..Default::default()
        };
        let shift = ActivationKey {
            key: "E".into(),
            shift: true,
            ..Default::default()
        };
        let matches = |modifier: HOT_KEY_MODIFIERS| {
            first.matches(
                WPARAM(ID as usize),
                LPARAM(((0x45 << 16) | MOD_WIN.0 | modifier.0) as isize),
            )
        };
        first.apply(a.0, Some(&alt));
        assert_eq!(first.status(), RegistrationState::On);
        assert!(matches(MOD_ALT));
        other.apply(b.0, Some(&alt));
        assert_eq!(other.status(), RegistrationState::Conflict);
        first.apply(a.0, Some(&shift));
        assert!(!matches(MOD_ALT));
        assert!(matches(MOD_SHIFT));
        other.apply(b.0, Some(&alt));
        assert_eq!(other.status(), RegistrationState::On);
        first.apply(a.0, None);
        assert_eq!(first.status(), RegistrationState::Off);
        assert!(!matches(MOD_SHIFT));
        other.apply(b.0, Some(&shift));
        assert_eq!(other.status(), RegistrationState::On);
        other.apply(b.0, None);
    }
}
