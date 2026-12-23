//! Fixed STA workers. Futures are created and polled only on the receiving
//! thread. Idle sessions can share a worker while waiting for user input.
use drift_core::v1::ActionError;
use futures_util::{StreamExt, future::LocalBoxFuture};
use std::{
    future::Future,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    task::{Context, Wake, Waker},
};
use std::{sync::Arc, thread};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_FAILED},
    System::Threading::{CreateEventW, INFINITE, SetEvent},
};
use windows::Win32::{
    System::Ole::{OleInitialize, OleUninitialize},
    UI::WindowsAndMessaging::*,
};

type Task = Box<dyn FnOnce() -> LocalBoxFuture<'static, ()> + Send>;

#[derive(Clone)]
pub(super) struct Pool(async_channel::Sender<Task>);

impl Pool {
    pub(super) fn new(name: &'static str, workers: usize) -> Self {
        let (tx, rx) = async_channel::bounded::<Task>(64);
        for _ in 0..workers {
            let queue = rx.clone();
            let _ = thread::Builder::new().name(name.into()).spawn(move || {
                let Ok(_sta) = Apartment::new() else { return };
                // Awaiting expansion/invocation yields this STA to other sessions.
                // A blocked third-party call occupies only its own worker.
                run(queue.for_each_concurrent(None, |start| start()));
            });
        }
        Self(tx)
    }

    pub(super) fn submit<F>(
        &self,
        start: impl FnOnce() -> F + Send + 'static,
    ) -> Result<(), ActionError>
    where
        F: Future<Output = ()> + 'static,
    {
        self.0
            .try_send(Box::new(move || Box::pin(start())))
            .map_err(|_| ActionError::Unavailable)
    }

    pub(super) async fn request<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, ActionError> + Send + 'static,
    ) -> Result<T, ActionError> {
        let (tx, rx) = async_channel::bounded(1);
        self.submit(move || async move {
            if !tx.is_closed() {
                let _ = tx.try_send(work());
            }
        })?;
        rx.recv().await.map_err(|_| ActionError::Unavailable)?
    }
}

struct Signal(OwnedHandle);
impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        // SAFETY: OwnedHandle keeps the auto-reset event alive even for a late wake.
        let _ = unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) };
    }
}

pub(super) fn run(work: impl Future<Output = ()>) {
    // SAFETY: unnamed, initially clear event with a single owning handle.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return;
    };
    // SAFETY: CreateEventW returned a new handle; ownership moves to the waker.
    let signal = Arc::new(Signal(unsafe { OwnedHandle::from_raw_handle(event.0) }));
    let waker = Waker::from(signal);
    let mut context = Context::from_waker(&waker);
    let mut work = std::pin::pin!(work);
    loop {
        if work.as_mut().poll(&mut context).is_ready() {
            return;
        }
        // SAFETY: waker owns the live event. Always dispatch on the owning STA,
        // with no query, menu, or cache lock held across reentrant COM calls.
        let wait = unsafe {
            MsgWaitForMultipleObjectsEx(Some(&[event]), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if wait == WAIT_FAILED {
            return;
        }
        let mut msg = MSG::default();
        // Limit bursts so a busy message queue also makes progress on requests.
        for _ in 0..64 {
            // SAFETY: the local MSG is initialized by PeekMessageW before dispatch.
            unsafe {
                if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

pub(super) struct Apartment;
impl Apartment {
    pub(super) fn new() -> windows::core::Result<Self> {
        // SAFETY: created and dropped on the same dedicated STA.
        unsafe { OleInitialize(None)? };
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances the successful OleInitialize on this same thread.
        unsafe { OleUninitialize() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::core::w;

    #[test]
    fn stalled_handler_does_not_block_a_second_session_or_its_window_messages() {
        let pool = Pool::new("drift-sta-test", 2);
        let (started, busy) = mpsc::channel();
        let (release, stall) = mpsc::channel();
        let (ready, window) = mpsc::channel();
        let (close, closing) = async_channel::bounded::<()>(1);
        let (done, finished) = mpsc::channel();
        let guard = Duration::from_secs(5);
        pool.submit(move || async move {
            started.send(()).unwrap();
            let _ = stall.recv();
        })
        .unwrap();
        busy.recv_timeout(guard).unwrap();
        pool.submit(move || async move {
            // SAFETY: a message-only STATIC control with no user-visible UI,
            // created and destroyed by this same worker.
            let hwnd = unsafe {
                CreateWindowExW(
                    Default::default(),
                    w!("STATIC"),
                    w!("Drift"),
                    Default::default(),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            ready.send(hwnd.0 as isize).unwrap();
            let _ = closing.recv().await;
            // SAFETY: the async session stays on the thread that owns hwnd.
            done.send(unsafe { DestroyWindow(hwnd) }.is_ok()).unwrap();
        })
        .unwrap();
        let hwnd = HWND(window.recv_timeout(guard).unwrap() as _);
        let mut len = 0;
        // SAFETY: the worker retains its control until we signal close.
        let status = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETTEXTLENGTH,
                WPARAM(0),
                LPARAM(0),
                SMTO_BLOCK | SMTO_ERRORONEXIT,
                3000,
                Some(&mut len),
            )
        };
        assert_ne!(status.0, 0);
        assert_eq!(len, 5);
        close.try_send(()).unwrap();
        assert!(finished.recv_timeout(guard).unwrap());
        release.send(()).unwrap();
    }
}
