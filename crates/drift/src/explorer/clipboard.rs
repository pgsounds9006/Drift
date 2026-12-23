//! A queued paste belongs to exactly one write. Replacing the write drops
//! its waiter and destination together. Cut feedback follows OS observations.
use crate::{
    feedback::{Notice, action_message},
    localization::text,
    platform,
};
use drift_core::v1::{
    ActionError, ClipboardWrite, CutItems, PasteInto, clipboard_write::Outcome as Write,
    item_command::Operation,
};
use gpui_kit::Task;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Clipboard {
    cut: HashSet<Vec<u8>>,
    writing: Option<Publication>,
}

struct Publication {
    operation: Operation,
    _waiter: Task<()>,
    destination: Option<PathBuf>,
}

pub(super) enum ClipboardEffect {
    Paste(PasteInto),
    Notify(Notice),
    None,
}

fn paste(folder: &Path, expected_revision: Option<u64>) -> ClipboardEffect {
    ClipboardEffect::Paste(PasteInto {
        destination: Some(platform::encode(folder.as_os_str())),
        expected_revision,
    })
}

impl Clipboard {
    pub(super) fn observe(&mut self, items: CutItems) -> bool {
        let keys = items.keys.into_iter().collect();
        if self.cut == keys {
            return false;
        }
        self.cut = keys;
        true
    }

    pub(super) fn is_cut(&self, path: &Path) -> bool {
        !self.cut.is_empty() && self.cut.contains(&platform::path_key(path))
    }

    pub(super) fn pending(&self) -> bool {
        self.writing.is_some()
    }

    pub(super) fn supersede(&mut self) {
        self.writing = None;
    }

    pub(super) fn publish(
        &mut self,
        operation: Operation,
        start: impl FnOnce() -> Result<Task<()>, ActionError>,
    ) -> Result<(), ActionError> {
        self.supersede();
        self.writing = Some(Publication {
            operation,
            _waiter: start()?,
            destination: None,
        });
        Ok(())
    }

    pub(super) fn paste_into(&mut self, folder: &Path, available: fn() -> bool) -> ClipboardEffect {
        if let Some(write) = &mut self.writing {
            write.destination = Some(folder.to_owned());
            ClipboardEffect::None
        } else if available() {
            paste(folder, None)
        } else {
            ClipboardEffect::Notify(Notice::Message(text::PASTE_EMPTY))
        }
    }

    pub(super) fn finish(&mut self, write: ClipboardWrite) -> ClipboardEffect {
        let Some(publication) = self.writing.take() else {
            return ClipboardEffect::None;
        };
        if let Some(error) = write.failure() {
            return ClipboardEffect::Notify(Notice::Error(match error {
                ActionError::Io => text::CLIPBOARD_UNAVAILABLE,
                _ => action_message(error),
            }));
        }
        match (write.outcome, publication.destination) {
            (Some(Write::Published(revision)), Some(target)) => paste(&target, Some(revision)),
            (Some(Write::Unversioned(_)), Some(_)) => {
                ClipboardEffect::Notify(Notice::Message(text::PASTE_UNCONFIRMED))
            }
            (Some(Write::Unversioned(_) | Write::Published(_)), None) => ClipboardEffect::Notify(
                Notice::Message(if publication.operation == Operation::Cut {
                    text::CUT_READY
                } else {
                    text::COPY_DONE
                }),
            ),
            _ => ClipboardEffect::None,
        }
    }
}
