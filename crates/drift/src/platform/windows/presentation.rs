//! Per-window presentation for the Windows message loop. No global hooks.
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{RDW_INVALIDATE, RDW_NOERASE, RDW_UPDATENOW, RedrawWindow},
    UI::{
        Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const BUSY: usize = 1;
const SIZING: usize = 2;
const PAINTED: usize = 4;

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

// A left/top drag changes the window origin. If Windows moves the previous
// surface first, controls anchored to the opposite edge jump or get clipped.
fn anchored_resize(previous: RECT, next: RECT) -> Option<LPARAM> {
    let left = next.left != previous.left && next.right == previous.right;
    let top = next.top != previous.top && next.bottom == previous.bottom;
    if !left && !top {
        return None;
    }
    let width = u16::try_from(next.right.checked_sub(next.left)?).ok()?;
    let height = u16::try_from(next.bottom.checked_sub(next.top)?).ok()?;
    (width != 0 && height != 0).then_some(LPARAM((width as isize) | ((height as isize) << 16)))
}

#[test]
fn only_resizing_from_a_moving_origin_prepares_a_new_drawable() {
    let rect = |left, top, right, bottom| RECT {
        left,
        top,
        right,
        bottom,
    };
    let old = rect(-1200, -100, -200, 500);
    let size = |next| anchored_resize(old, next).map(|lp| (lp.0 as u16, (lp.0 >> 16) as u16));
    assert_eq!(size(rect(-1152, -100, -200, 500)), Some((952, 600)));
    assert_eq!(size(rect(-1200, -148, -200, 500)), Some((1000, 648)));
    assert_eq!(size(rect(-1248, -52, -200, 500)), Some((1048, 552)));
    assert_eq!(size(rect(-1152, -100, -200, 420)), Some((952, 520)));
    assert_eq!(size(rect(-1200, -52, -152, 500)), Some((1048, 552)));
    assert_eq!(size(rect(-1200, -100, -152, 420)), None);
    assert_eq!(size(rect(-1152, -100, -152, 500)), None);
    assert_eq!(size(rect(-1200, -52, -200, 548)), None);
    assert_eq!(size(old), None);
    assert_eq!(size(rect(-200, -100, -200, 500)), None);
    assert_eq!(size(rect(-1200, -70000, -200, 500)), None);
}

unsafe extern "system" fn presentation(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    state: usize,
) -> LRESULT {
    // SAFETY: WM_NCCALCSIZE with a nonzero wParam provides NCCALCSIZE_PARAMS
    // for this synchronous call. Copy the old client rect before GPUI replaces
    // it, then use GPUI's new client rect (including the custom frame insets).
    unsafe {
        match msg {
            WM_ENTERSIZEMOVE => {
                let _ = SetWindowSubclass(hwnd, Some(presentation), id, state | SIZING);
            }
            WM_EXITSIZEMOVE => {
                let _ =
                    SetWindowSubclass(hwnd, Some(presentation), id, state & !(SIZING | PAINTED));
            }
            WM_SIZE if state & PAINTED != 0 => {
                let _ = SetWindowSubclass(hwnd, Some(presentation), id, state & !PAINTED);
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(presentation), id);
            }
            _ => {}
        }
        let previous = (state & SIZING != 0 && msg == WM_NCCALCSIZE && wp.0 != 0 && lp.0 != 0)
            .then(|| (*(lp.0 as *const NCCALCSIZE_PARAMS)).rgrc[2]);
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        let mut paint = state & SIZING != 0
            && (msg == WM_EXITSIZEMOVE
                || (msg == WM_SIZE && state & PAINTED == 0 && wp.0 != SIZE_MINIMIZED as usize));
        if let Some(previous) = previous
            && let Some(size) =
                anchored_resize(previous, (*(lp.0 as *const NCCALCSIZE_PARAMS)).rgrc[0])
            && !IsZoomed(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
        {
            // Let GPUI prepare the new frame before Windows moves the old
            // one. Still forward the real WM_SIZE, but don't force a second
            // synchronous paint for the same change.
            let _ = SetWindowSubclass(hwnd, Some(presentation), id, state | PAINTED);
            DefSubclassProc(hwnd, WM_SIZE, WPARAM(SIZE_RESTORED as usize), size);
            paint = true;
        }
        if matches!(
            msg,
            WM_KEYDOWN | WM_KEYUP | WM_CHAR | WM_SETFOCUS | WM_KILLFOCUS
        ) {
            request_paint(hwnd);
        }
        if msg == WM_SETCURSOR && state & BUSY != 0 && (lp.0 as u32 & 0xffff) == HTCLIENT {
            progress_cursor(true);
        }
        if paint {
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
