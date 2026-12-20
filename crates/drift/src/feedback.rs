//! Launches get immediate feedback. Routine reads only show it after a delay.
use crate::{explorer::Explorer, platform};
use gpui_kit::{Context, Task, Window};
use std::time::Duration;

pub const LAUNCH_MINIMUM: Duration = Duration::from_millis(350);
const READ_DELAY: Duration = Duration::from_millis(180);

#[derive(Default)]
pub struct Progress {
    delay: Option<Task<()>>,
    pub(super) visible: bool,
}

impl Progress {
    pub fn show(&mut self, window: &Window) {
        self.delay = None;
        if !self.visible {
            self.visible = true;
            platform::set_busy(window, true);
        }
    }

    pub fn update(&mut self, pending: bool, window: &mut Window, cx: &mut Context<Explorer>) {
        if !pending {
            self.delay = None;
            if self.visible {
                self.visible = false;
                platform::set_busy(window, false);
            }
        } else if !self.visible && self.delay.is_none() {
            self.delay = Some(cx.spawn_in(window, async move |view, cx| {
                cx.background_executor().timer(READ_DELAY).await;
                let _ = view.update_in(cx, |view, window, _| {
                    if view.pending() {
                        view.progress.show(window);
                    }
                });
            }));
        }
    }
}
