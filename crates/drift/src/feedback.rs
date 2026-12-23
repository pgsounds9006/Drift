//! Launches get immediate feedback. Routine reads only show it after a delay.
use crate::{
    explorer::Explorer,
    filesystem,
    localization::{Message, text},
    platform,
};
use drift_core::v1::{ActionError, ActionResult};
use gpui_kit::{Context, Task, Window};
use std::time::Duration;

const LAUNCH_MINIMUM: Duration = Duration::from_millis(350);
const READ_DELAY: Duration = Duration::from_millis(180);

#[derive(Clone, Copy)]
pub enum Notice {
    SearchHint,
    Copied,
    Message(Message),
    Error(Message),
}

pub(crate) fn action_message(error: ActionError) -> Message {
    match error {
        ActionError::InvalidInput => text::ACTION_INVALID,
        ActionError::NotFound => text::ACTION_NOT_FOUND,
        ActionError::AccessDenied => text::ACTION_DENIED,
        ActionError::NoAssociation => text::ACTION_NO_ASSOCIATION,
        ActionError::Unavailable => text::ACTION_UNAVAILABLE,
        ActionError::TrashUnavailable => text::TRASH_UNAVAILABLE,
        ActionError::ExpiredChoice => text::ACTION_EXPIRED,
        ActionError::Disabled => text::ACTION_DISABLED,
        ActionError::NoSubmenu => text::ACTION_NO_SUBMENU,
        ActionError::Interrupted => text::ACTION_INTERRUPTED,
        _ => text::ACTION_FAILED,
    }
}

// Dropping or replacing the notice cancels its own deadline. A lesson
// supplies its own clock and keeps its hint until the next gesture.
struct Displayed {
    value: Notice,
    _expiry: Option<Task<()>>,
}

#[derive(Default)]
pub(crate) struct Feedback {
    notice: Option<Displayed>,
    open_reply: Option<Task<()>>,
    delay: Option<Task<()>>,
    visible: bool,
}

impl Feedback {
    pub(crate) fn notice(&self) -> Option<Notice> {
        self.notice.as_ref().map(|n| n.value)
    }

    pub(crate) fn dismiss(&mut self) {
        self.notice = None;
    }

    pub(crate) fn reset(&mut self) {
        self.dismiss();
        self.open_reply = None;
    }

    pub(crate) fn launching(&self) -> bool {
        self.open_reply.is_some()
    }

    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        self.visible
    }

    #[cfg(feature = "onboarding")]
    pub(crate) fn hint(&mut self, message: Message) {
        self.notice = Some(Displayed {
            value: Notice::Message(message),
            _expiry: None,
        });
    }

    pub(crate) fn notify(&mut self, notice: Notice, cx: &mut Context<Explorer>) {
        let duration = match notice {
            Notice::Copied | Notice::Message(_) => Duration::from_millis(1800),
            Notice::SearchHint => Duration::from_secs(4),
            Notice::Error(_) => Duration::from_secs(5),
        };
        let expiry = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                this.feedback.dismiss();
                cx.notify();
            });
        });
        self.notice = Some(Displayed {
            value: notice,
            _expiry: Some(expiry),
        });
        cx.notify();
    }

    pub(crate) fn watch_action(
        &mut self,
        reply: Result<filesystem::OpenReply, ActionError>,
        window: &Window,
        cx: &mut Context<Explorer>,
    ) {
        self.reset();
        cx.notify();
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => return self.notify(Notice::Error(action_message(error)), cx),
        };
        // Start the timer alongside the shell request. Only successful, fast
        // handoffs need extra time on screen. Never delay errors or input.
        self.show(window);
        let minimum = cx.background_executor().timer(LAUNCH_MINIMUM);
        self.open_reply = Some(cx.spawn(async move |this, cx| {
            let result = reply.recv().await.unwrap_or_default();
            if result == ActionResult::completed() {
                minimum.await;
            }
            let _ = this.update(cx, |this, cx| {
                this.feedback.open_reply = None;
                if let Some(error) = result.failure() {
                    this.notify(Notice::Error(action_message(error)), cx);
                }
                cx.notify();
            });
        }));
    }

    fn show(&mut self, window: &Window) {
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
                        view.feedback.show(window);
                    }
                });
            }));
        }
    }
}
