use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    thread,
};

use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::{
        Registry::{
            HKEY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, RegNotifyChangeKeyValue,
        },
        Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    },
};
use windows_registry::Key;

fn event() -> Option<OwnedHandle> {
    // SAFETY: a successful call transfers one unnamed auto-reset event to us.
    unsafe {
        Some(OwnedHandle::from_raw_handle(
            CreateEventW(None, false, false, None).ok()?.0,
        ))
    }
}

pub(super) struct RegistryWatch {
    stop: OwnedHandle,
    worker: Option<thread::JoinHandle<()>>,
}

impl RegistryWatch {
    pub(super) fn start(
        name: &'static str,
        keys: impl Fn() -> Vec<(Key, bool)> + Send + 'static,
        mut notify: impl FnMut() -> bool + Send + 'static,
    ) -> Option<Self> {
        let stop = event()?;
        let cancel = stop.try_clone().ok()?;
        let worker = thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                loop {
                    // Reopen on each signal, including deletion of a watched key.
                    // Closing a sibling key signals its pending wait, so use a new
                    // event for the next round and arm every key before reading.
                    let Some(changed) = event() else { return };
                    let keys = keys();
                    let handles = [
                        HANDLE(cancel.as_raw_handle()),
                        HANDLE(changed.as_raw_handle()),
                    ];
                    let mut armed = false;
                    for (key, subtree) in &keys {
                        let mut filter = REG_NOTIFY_CHANGE_LAST_SET;
                        if *subtree {
                            filter |= REG_NOTIFY_CHANGE_NAME;
                        }
                        // SAFETY: keys and the event live through the wait.
                        armed |= unsafe {
                            RegNotifyChangeKeyValue(
                                HKEY(key.as_raw()),
                                *subtree,
                                filter,
                                Some(handles[1]),
                                true,
                            )
                        }
                        .is_ok();
                    }
                    if !notify() || !armed {
                        break;
                    }
                    // SAFETY: cancellation is first so shutdown wins simultaneous signals.
                    if unsafe { WaitForMultipleObjects(&handles, false, INFINITE) }.0
                        != WAIT_OBJECT_0.0 + 1
                    {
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

impl Drop for RegistryWatch {
    fn drop(&mut self) {
        // SAFETY: stop and the worker's cancel handle refer to the same event.
        if unsafe { SetEvent(HANDLE(self.stop.as_raw_handle())) }.is_ok()
            && let Some(worker) = self.worker.take()
        {
            let _ = worker.join();
        }
    }
}
