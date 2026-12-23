use super::Explorer;
use crate::{feedback::Notice, localization::text, shortcuts::Store};
use drift_core::v1::{
    ActionError, Empty, Shortcut, ShortcutEdit, ShortcutOutcome, Shortcuts,
    shortcut_edit::Operation,
};
use gpui_kit::Context;
use std::path::Path;

pub(super) fn load(store: Option<&mut Store>) -> Result<Shortcuts, Notice> {
    let Some(store) = store else {
        return Ok(Shortcuts::default());
    };
    store.load().map_err(|error| match error {
        ActionError::InvalidData | ActionError::AccessDenied => storage_notice(error),
        _ => Notice::Error(text::SHORTCUTS_READ_FAILED),
    })
}

fn storage_notice(error: ActionError) -> Notice {
    let message = match error {
        ActionError::InvalidData => text::SHORTCUTS_INVALID_DATA,
        ActionError::AccessDenied => text::SHORTCUTS_DENIED,
        ActionError::Conflict => text::SHORTCUTS_CONFLICT,
        _ => text::SHORTCUTS_SAVE_FAILED,
    };
    Notice::Error(message)
}

impl Explorer {
    pub fn put_shortcut(&mut self, path: &Path, gap: usize, cx: &mut Context<Self>) {
        self.apply_shortcut(
            ShortcutEdit {
                target: Some(crate::tree::shortcut(path)),
                operation: Some(Operation::Put(gap as u64)),
            },
            cx,
        );
    }

    pub fn unpin(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.apply_shortcut(
            ShortcutEdit {
                target: Some(crate::tree::shortcut(path)),
                operation: Some(Operation::Remove(Empty {})),
            },
            cx,
        );
    }

    pub fn apply_shortcut(&mut self, edit: ShortcutEdit, cx: &mut Context<Self>) {
        let pin = match edit.operation {
            Some(Operation::Put(_)) if self.settings.values.pin_in_system_favorites => {
                edit.target.clone()
            }
            _ => None,
        };
        let Some(outcome) = self.edit_shortcut(edit, cx) else {
            return;
        };
        self.save_with_pin(pin.filter(|_| outcome == ShortcutOutcome::Added), cx);
    }

    pub fn edit_shortcut(
        &mut self,
        edit: ShortcutEdit,
        cx: &mut Context<Self>,
    ) -> Option<ShortcutOutcome> {
        let outcome = self.tree.edit(edit, &self.host.places, cx);
        let message = match outcome {
            ShortcutOutcome::Added => text::SHORTCUT_ADDED,
            ShortcutOutcome::Moved => text::SHORTCUT_MOVED,
            ShortcutOutcome::Removed => text::SHORTCUT_REMOVED,
            _ => return None,
        };
        self.notify(Notice::Message(message), cx);
        Some(outcome)
    }

    #[cfg(feature = "onboarding")]
    pub fn save_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.save_with_pin(None, cx);
    }

    fn save_with_pin(&mut self, pin: Option<Shortcut>, cx: &mut Context<Self>) {
        let Some(store) = self.host.shortcuts.as_mut() else {
            return;
        };
        let reply = match store.save(self.tree.snapshot()) {
            Ok(reply) => reply,
            Err(error) => return self.notify(storage_notice(error), cx),
        };
        // Each successful edit owns its reply. Immediately adding a second
        // folder must not cancel the first one's pending pin.
        cx.spawn(async move |view, cx| {
            if let Some(error) = reply.recv().await.unwrap_or_default().failure() {
                let _ = view.update(cx, |this, cx| this.notify(storage_notice(error), cx));
                return;
            }
            let Some(Shortcut {
                folder: Some(folder),
                key,
            }) = pin
            else {
                return;
            };
            let task = view.read_with(cx, |this, _| {
                (this.settings.values.pin_in_system_favorites
                    && this.tree.shortcut_state().pinned(&key))
                .then(|| (this.host.pin_favorite)(folder))
            });
            if let Ok(Some(task)) = task
                && task.await.is_err()
            {
                let _ = view.update(cx, |this, cx| {
                    this.notify(Notice::Error(text::PIN_FAVORITE_FAILED), cx)
                });
            }
        })
        .detach();
    }
}
