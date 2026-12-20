//! Capture file commands at the gesture. Only the host reads or writes files.
use super::*;
use crate::{
    filesystem::{ClipboardText, Transfer},
    platform,
};
use drift_core::v1::{CopyInto, ItemCommand, ItemTarget, item_command::Operation};

impl Explorer {
    pub fn copy_text(&mut self, text: ClipboardText<'_>, cx: &mut Context<Self>) {
        self.clipboard_reply = None;
        self.queued_paste = None;
        let message = if (self.host.copy)(text) == ActionResult::completed() {
            Notice::Copied
        } else {
            Notice::Error(text::CLIPBOARD_UNAVAILABLE)
        };
        self.notify(message, cx);
    }

    pub(super) fn write_items(
        &mut self,
        operation: Operation,
        items: Vec<ItemTarget>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.clipboard_reply = None;
        self.queued_paste = None;
        let request = ItemCommand {
            operation: operation.into(),
            items,
        };
        let reply = match (self.host.item_command)(request) {
            Ok(reply) => reply,
            Err(error) => return self.notify(Notice::Error(action_message(error)), cx),
        };
        // The system clipboard observer owns cut feedback. The address bar
        // checkmark is reserved for path text.
        self.notice = None;
        self.clipboard_reply = Some(cx.spawn_in(window, async move |this, cx| {
            let write = reply.recv().await.unwrap_or_default();
            let result = write.result.unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                this.clipboard_reply = None;
                let queued = this.queued_paste.take();
                if let Some(error) = result.failure() {
                    let message = match error {
                        ActionError::Io => text::CLIPBOARD_UNAVAILABLE,
                        _ => action_message(error),
                    };
                    this.notify(Notice::Error(message), cx);
                } else if result == ActionResult::completed()
                    && let Some(target) = queued
                {
                    if let Some(revision) = write.revision {
                        this.submit_paste(&target, Some(revision), window, cx);
                    } else {
                        this.notify(Notice::Message(text::PASTE_UNCONFIRMED), cx);
                    }
                } else if result == ActionResult::completed() {
                    this.notify(
                        Notice::Message(if operation == Operation::Cut {
                            text::CUT_READY
                        } else {
                            text::COPY_DONE
                        }),
                        cx,
                    );
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn can_paste(&self) -> bool {
        self.clipboard_reply.is_some() || (self.host.can_paste)()
    }

    pub(crate) fn paste_into(&mut self, folder: &Path, window: &Window, cx: &mut Context<Self>) {
        if self.page.is_some() || !folder.is_absolute() || platform::server(folder).is_some() {
            return;
        }
        if self.clipboard_reply.is_some() {
            // Fast Ctrl+X, Ctrl+V must never paste the previous clipboard.
            self.queued_paste = Some(folder.to_owned());
            return;
        }
        if !(self.host.can_paste)() {
            return self.notify(Notice::Message(text::PASTE_EMPTY), cx);
        }
        self.submit_paste(folder, None, window, cx);
    }

    fn submit_paste(
        &mut self,
        folder: &Path,
        expected_revision: Option<u64>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.transfer(
            Transfer::PasteInto(drift_core::v1::PasteInto {
                destination: Some(platform::encode(folder.as_os_str())),
                expected_revision,
            }),
            window,
            cx,
        );
    }

    pub fn copy_into(
        &mut self,
        destination: &Path,
        files: &gpui_kit::ExternalPaths,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.page.is_some() || files.paths().is_empty() {
            return;
        }
        let request = CopyInto {
            sources: files
                .paths()
                .iter()
                .map(|p| platform::encode(p.as_os_str()))
                .collect(),
            destination: Some(platform::encode(destination.as_os_str())),
        };
        self.transfer(Transfer::Drop(request), window, cx);
    }

    pub(crate) fn transfer(&mut self, request: Transfer, window: &Window, cx: &mut Context<Self>) {
        let destination = match &request {
            Transfer::PasteInto(paste) => paste.destination.as_ref(),
            Transfer::Drop(drop) => drop.destination.as_ref(),
            Transfer::CreateFolder(folder) => folder.destination.as_ref(),
            Transfer::Delete(_) | Transfer::Rename(_) => None,
        };
        let mut changed = HashSet::new();
        if let Some(path) = destination.and_then(platform::decode) {
            changed.insert(platform::path_key(Path::new(&path)));
        }
        let deleting = matches!(request, Transfer::Delete(_));
        let creating = matches!(request, Transfer::CreateFolder(_));
        let rename = match &request {
            Transfer::Rename(edit) => Some((
                self.session.active_tab_id,
                self.active().displayed_request,
                edit.clone(),
            )),
            _ => None,
        };
        let search = ((deleting || rename.is_some()) && self.active().search.is_some())
            .then(|| (self.session.active_tab_id, self.active().displayed_request));
        let reply = match (self.host.transfer)(request) {
            Ok(reply) => reply,
            Err(error) => return self.notify(Notice::Error(action_message(error)), cx),
        };
        self.deleting |= deleting;
        self.transfers_in_flight += 1;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let reply = reply.recv().await.unwrap_or_default();
            let result = reply.result.unwrap_or_default();
            let moving = !reply.source_folders.is_empty();
            for parent in reply.source_folders {
                if let Some(path) = platform::decode(&parent) {
                    changed.insert(platform::path_key(Path::new(&path)));
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.transfers_in_flight -= 1;
                if deleting {
                    this.deleting = false;
                }
                let notice = match result.failure() {
                    Some(ActionError::Conflict) if rename.is_some() => {
                        Notice::Message(text::RENAME_CONFLICT)
                    }
                    Some(ActionError::Conflict) if deleting => Notice::Error(text::DELETE_CONFLICT),
                    Some(ActionError::AccessDenied) if rename.is_some() => {
                        Notice::Message(text::RENAME_DENIED)
                    }
                    Some(ActionError::Conflict) => Notice::Message(text::PASTE_CLIPBOARD_CHANGED),
                    Some(ActionError::Disabled) => Notice::Message(text::PASTE_EMPTY),
                    Some(error) => Notice::Error(action_message(error)),
                    None if rename.is_some() => {
                        Notice::Message(if result == ActionResult::cancelled() {
                            text::RENAME_CANCELLED
                        } else {
                            text::RENAME_DONE
                        })
                    }
                    None if deleting => Notice::Message(if result == ActionResult::cancelled() {
                        text::DELETE_CANCELLED
                    } else {
                        text::DELETE_DONE
                    }),
                    None if creating && result == ActionResult::completed() => {
                        Notice::Message(text::FOLDER_CREATED)
                    }
                    None if result == ActionResult::cancelled() => Notice::Message(if moving {
                        text::MOVE_CANCELLED
                    } else {
                        text::COPY_CANCELLED
                    }),
                    None => Notice::Message(if moving {
                        text::MOVE_DONE
                    } else {
                        text::COPY_OPERATION_DONE
                    }),
                };
                // A cancelled batch may already have transferred some items.
                if !matches!(
                    result.failure(),
                    Some(
                        ActionError::Conflict
                            | ActionError::Disabled
                            | ActionError::InvalidData
                            | ActionError::InvalidInput
                    )
                ) {
                    // Watched locations follow the same path for local and external writes.
                    if let Some(watches) = &this.host.watches {
                        changed.retain(|key| !watches.covers(key));
                    }
                    if !changed.is_empty() {
                        this.refresh_folders(&changed, window, cx);
                    }
                    if let Some((id, request)) = search {
                        this.refresh_search(id, request, cx);
                    }
                }
                if result == ActionResult::completed()
                    && let Some((id, request, edit)) = rename
                {
                    this.renamed(id, request, edit, window, cx);
                }
                this.notify(notice, cx);
            });
        })
        .detach();
    }

    fn refresh_folders(
        &mut self,
        changed: &HashSet<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs: Vec<_> = self
            .session
            .tabs
            .iter()
            .filter(|t| !t.is_virtual())
            .filter(|t| {
                t.location()
                    .and_then(filesystem::path)
                    .is_some_and(|p| changed.contains(&platform::path_key(&p)))
            })
            .map(|t| t.id)
            .collect();
        self.tree.refresh_folders(changed, &self.host, cx);
        for id in tabs {
            self.dispatch(Action::RefreshTab(id), window, cx);
        }
    }
}
