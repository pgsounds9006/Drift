//! Per-window presentation for the Windows message loop. No global hooks.
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::{RDW_INVALIDATE, RDW_NOERASE, RDW_UPDATENOW, RedrawWindow},
    UI::{
        Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const BUSY: usize = 1;
const SIZING: usize = 2;

pub(super) fn handle(window: &Window) -> Option<HWND> {
    let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window).ok()?.as_raw() else {
        return None;
    };
    Some(HWND(raw.hwnd.get() as _))
}

pub fn attach(window: &Window) {
    let Some(hwnd) = handle(window) else { return };
    // SAFETY: the window belongs to the current GPUI thread. The callback's only
    // state is a bit field stored by comctl32, removed at WM_NCDESTROY.
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(presentation), 0, 0);
    }
}

pub fn set_busy(window: &Window, busy: bool) {
    let Some(hwnd) = handle(window) else { return };
    unsafe {
        let mut state = 0;
        if !GetWindowSubclass(hwnd, Some(presentation), 0, Some(&mut state)).as_bool() {
            return;
        }
        let state = if busy { state | BUSY } else { state & !BUSY };
        let _ = SetWindowSubclass(hwnd, Some(presentation), 0, state);
        // A stationary pointer won't necessarily receive WM_SETCURSOR.
        let mut point = POINT::default();
        if GetCursorPos(&mut point).is_ok() && owns_pointer(hwnd, WindowFromPoint(point)) {
            progress_cursor(busy);
        }
    }
}

fn owns_pointer(hwnd: HWND, target: HWND) -> bool {
    // A floating menu can still own the click when its command starts.
    // GPUI uses a non-activating input window owned by its visual popup.
    // SAFETY: the handles are only queried and a missing window fails closed.
    unsafe {
        target == hwnd
            || (!target.0.is_null()
                && GetWindowLongW(target, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0
                && GetWindowThreadProcessId(target, None) == GetWindowThreadProcessId(hwnd, None)
                && GetAncestor(target, GA_ROOTOWNER) == hwnd)
    }
}

#[test]
fn launch_cursor_includes_the_floating_menu_but_not_another_window() {
    use windows::core::w;
    // Only hidden windows, no cursor movement or changes on the user's desktop.
    let popup = |owner| unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            owner,
            None,
            None,
            None,
        )
        .unwrap()
    };
    let root = popup(None);
    let input = popup(Some(popup(Some(root))));
    let other = popup(None);
    assert!(owns_pointer(root, root));
    assert!(owns_pointer(root, input));
    assert!(!owns_pointer(other, input));
    assert!(!owns_pointer(root, other));
    // SAFETY: destroying the owner on its creating thread also tears down its popups.
    unsafe {
        DestroyWindow(root).unwrap();
        DestroyWindow(other).unwrap();
    }
}

fn progress_cursor(busy: bool) {
    // Only substitute the normal arrow. Keep text, links and resize handles.
    unsafe {
        if let (Ok(arrow), Ok(progress)) = (
            LoadCursorW(None, IDC_ARROW),
            LoadCursorW(None, IDC_APPSTARTING),
        ) {
            let (from, to) = if busy {
                (arrow, progress)
            } else {
                (progress, arrow)
            };
            if GetCursor() == from {
                SetCursor(Some(to));
            }
        }
    }
}

unsafe extern "system" fn presentation(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    state: usize,
) -> LRESULT {
    // SAFETY: always forward to GPUI once, and let it update its drawable size
    // before requesting paint inside the native interactive resize loop.
    unsafe {
        match msg {
            WM_ENTERSIZEMOVE => {
                let _ = SetWindowSubclass(hwnd, Some(presentation), id, state | SIZING);
            }
            WM_EXITSIZEMOVE => {
                let _ = SetWindowSubclass(hwnd, Some(presentation), id, state & !SIZING);
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(presentation), id);
            }
            _ => {}
        }
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        if matches!(
            msg,
            WM_KEYDOWN | WM_KEYUP | WM_CHAR | WM_SETFOCUS | WM_KILLFOCUS
        ) {
            request_paint(hwnd);
        }
        if msg == WM_SETCURSOR && state & BUSY != 0 && (lp.0 as u32 & 0xffff) == HTCLIENT {
            progress_cursor(true);
        }
        if state & SIZING != 0
            && (msg == WM_EXITSIZEMOVE || (msg == WM_SIZE && wp.0 != SIZE_MINIMIZED as usize))
        {
            let _ = RedrawWindow(
                Some(hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_NOERASE | RDW_UPDATENOW,
            );
        }
        result
    }
}
// GPUI Fast can leave a dirty frame queued after the window becomes visible.
// Invalidate on state changes so Windows coalesces them into a WM_PAINT even
// when the renderer is idle. Do not force a synchronous draw from a GPUI update.
pub fn redraw_on_change<T: 'static>(
    view: &gpui_kit::Entity<T>,
    window: &Window,
    cx: &mut gpui_kit::App,
) {
    let Some(hwnd) = handle(window) else { return };
    cx.observe(view, move |_, _| request_paint(hwnd)).detach();
}

pub fn redraw_after_delay(window: &Window) {
    if let Some(hwnd) = handle(window) {
        request_paint(hwnd);
    }
}

pub(super) fn request_paint(hwnd: HWND) {
    // SAFETY: only schedule paint for the owning window. No callback pointers or borrowed data.
    unsafe {
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_NOERASE);
    }
}

// Hover and scroll may only dirty a hitbox, without notifying an entity.
// Capture input once at the window root. Windows merges invalid regions and
// GPUI still decides whether a new frame needs drawing.
pub fn redraw_on_input() -> impl gpui_kit::IntoElement {
    use gpui_kit::{
        App, DispatchPhase, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
        ScrollEvent, Styled, canvas,
    };
    fn wake<E>(_: &E, phase: DispatchPhase, window: &mut Window, _: &mut App) {
        if phase == DispatchPhase::Capture
            && let Some(hwnd) = handle(window)
        {
            request_paint(hwnd)
        }
    }
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(wake::<MouseMoveEvent>);
            window.on_mouse_event(wake::<MouseDownEvent>);
            window.on_mouse_event(wake::<MouseUpEvent>);
            window.on_mouse_event(wake::<MouseExitEvent>);
            window.on_mouse_event(wake::<ScrollEvent>);
        },
    )
    .absolute()
}
