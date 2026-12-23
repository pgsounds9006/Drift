//! Capture file commands at the gesture. Only the host reads or writes files.
use super::{file_history::Change, *};
use crate::{
    filesystem::{ClipboardText, Transfer},
    platform,
};
use drift_core::v1::{
    CopyInto, ItemCommand, ItemTarget, clipboard_write::Outcome as Write, item_command::Operation,
    transfer_result::Receipt,
};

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
            let _ = this.update_in(cx, |this, window, cx| {
                this.clipboard_reply = None;
                let queued = this.queued_paste.take();
                if let Some(error) = write.failure() {
                    let message = match error {
                        ActionError::Io => text::CLIPBOARD_UNAVAILABLE,
                        _ => action_message(error),
                    };
                    this.notify(Notice::Error(message), cx);
                } else {
                    match (write.outcome, queued) {
                        (Some(Write::Published(revision)), Some(target)) => {
                            this.submit_paste(&target, Some(revision), window, cx)
                        }
                        (Some(Write::Unversioned(_)), Some(_)) => {
                            this.notify(Notice::Message(text::PASTE_UNCONFIRMED), cx)
                        }
                        (Some(Write::Unversioned(_) | Write::Published(_)), None) => {
                            this.notify(
                                Notice::Message(if operation == Operation::Cut {
                                    text::CUT_READY
                                } else {
                                    text::COPY_DONE
                                }),
                                cx,
                            );
                        }
                        _ => {}
                    }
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
        self.transfer_from(self.listing_origin(), request, window, cx);
    }

    // Hovering a folder tab can activate it before release. Refresh the
    // listing that supplied the original items, including a background search.
    pub(crate) fn transfer_from(
        &mut self,
        origin: ListingOrigin,
        request: Transfer,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.start_transfer(origin, request, None, window, cx);
    }

    pub(super) fn start_transfer(
        &mut self,
        origin: ListingOrigin,
        request: Transfer,
        replay: Option<Direction>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let destination = match &request {
            Transfer::PasteInto(paste) => paste.destination.as_ref(),
            Transfer::Drop(drop) => drop.destination.as_ref(),
            Transfer::InternalDrop(drop) => drop.destination.as_ref(),
            Transfer::CreateFolder(folder) => folder.destination.as_ref(),
            Transfer::Delete(_)
            | Transfer::Rename(_)
            | Transfer::Restore(_)
            | Transfer::Purge(_)
            | Transfer::ReturnItems(_) => None,
        };
        let mut changed = HashSet::new();
        if let Some(path) = destination.and_then(platform::decode) {
            changed.insert(platform::path_key(Path::new(&path)));
        }
        let change = Change::from(&request);
        let deleting = matches!(request, Transfer::Delete(_));
        let returning = matches!(request, Transfer::ReturnItems(_));
        let recycle_count = match &request {
            Transfer::Delete(batch)
                if batch.mode() != drift_core::v1::delete_items::Mode::Permanent =>
            {
                Some(batch.items.len())
            }
            _ => None,
        };
        let recycling = recycle_count.is_some();
        let restoring = matches!(request, Transfer::Restore(_));
        let purging = matches!(request, Transfer::Purge(_));
        let creating = matches!(request, Transfer::CreateFolder(_));
        let initial = self.active().scan_id;
        let revision = self.active().revision;
        let rename = match &request {
            Transfer::Rename(edit) => Some((self.listing_origin(), edit.clone())),
            _ => None,
        };
        let internal = matches!(request, Transfer::InternalDrop(_));
        // If the reply vanishes, the current tab and current selection may
        // already refer to something else. Retain only the affected parents.
        let sources: &[ItemTarget] = match &request {
            Transfer::InternalDrop(drop)
                if drop.effect() == drift_core::v1::drop_items::Effect::Move =>
            {
                &drop.items
            }
            Transfer::Delete(delete) => &delete.items,
            Transfer::Rename(rename) => rename.item.as_slice(),
            _ => &[],
        };
        let source_keys: HashSet<_> = sources
            .iter()
            .filter_map(platform::mutable_path)
            .filter_map(|path| path.parent().map(platform::path_key))
            .collect();
        let reply = match (self.host.transfer)(request) {
            Ok(reply) => reply,
            Err(error) => {
                if deleting && let Some(list) = self.listing_at_mut(origin) {
                    list.finish_delete(false);
                }
                return self.notify(Notice::Error(action_message(error)), cx);
            }
        };
        self.deleting |= deleting;
        self.transfers_in_flight += 1;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut reply = reply.recv().await.unwrap_or_default();
            let result = reply.result.unwrap_or_default();
            let uncertain = matches!(
                result.failure(),
                Some(ActionError::Interrupted | ActionError::Partial)
            );
            let moving = !reply.source_folders.is_empty() || (uncertain && !source_keys.is_empty());
            if uncertain {
                changed.extend(source_keys);
            }
            for parent in &reply.source_folders {
                if let Some(path) = platform::decode(parent) {
                    changed.insert(platform::path_key(Path::new(&path)));
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.transfers_in_flight -= 1;
                let cancelled = result == ActionResult::cancelled();
                let recycled = match &reply.receipt {
                    Some(Receipt::Recycled(items)) => items.ids.len(),
                    _ => 0,
                };
                let recycled_all = recycle_count == Some(recycled);
                let recycled_some = recycling && recycled != 0;
                let creation = match &reply.receipt {
                    Some(Receipt::Creation(created)) if creating && created.valid() => {
                        Some(created.clone())
                    }
                    _ => None,
                };
                this.file_history.finish(replay, &mut reply, change);
                if !cancelled && (recycling || restoring || purging) {
                    this.trash_changed(cx);
                }
                if deleting {
                    this.deleting = false;
                    if let Some(list) = this.listing_at_mut(origin) {
                        list.finish_delete(result == ActionResult::completed());
                    }
                }
                let notice = if let Some(direction) = replay
                    && result == ActionResult::completed()
                {
                    Notice::Message(direction.done())
                } else {
                    match result.failure() {
                        Some(ActionError::TrashUnavailable) if recycling => {
                            Notice::Error(text::TRASH_REFUSED)
                        }
                        Some(ActionError::Partial) if recycled_some => {
                            Notice::Error(text::TRASH_DELETE_PARTIAL)
                        }
                        Some(ActionError::Partial) if restoring => {
                            Notice::Error(text::TRASH_RESTORE_PARTIAL)
                        }
                        Some(ActionError::Conflict) if restoring => {
                            Notice::Error(text::TRASH_CONFLICT)
                        }
                        Some(ActionError::NotFound) if restoring || purging => {
                            Notice::Error(text::TRASH_NOT_FOUND)
                        }
                        None if returning && cancelled => Notice::Message(text::MOVE_CANCELLED),
                        None if (purging || deleting || restoring) && cancelled => {
                            Notice::Message(text::DELETE_CANCELLED)
                        }
                        None if restoring && result == ActionResult::completed() => {
                            Notice::Message(text::TRASH_RESTORED)
                        }
                        None if purging && result == ActionResult::completed() => {
                            Notice::Message(text::DELETE_DONE)
                        }
                        None if recycled_all && result == ActionResult::completed() => {
                            Notice::Message(text::TRASH_RECYCLED)
                        }
                        Some(ActionError::Conflict) if returning => {
                            Notice::Error(text::FILE_HISTORY_CONFLICT)
                        }
                        Some(ActionError::Conflict) if rename.is_some() => {
                            Notice::Message(text::RENAME_CONFLICT)
                        }
                        Some(ActionError::Conflict) if deleting => {
                            Notice::Error(text::DELETE_CONFLICT)
                        }
                        Some(ActionError::AccessDenied) if rename.is_some() => {
                            Notice::Message(text::RENAME_DENIED)
                        }
                        Some(ActionError::Conflict) if internal => {
                            Notice::Error(text::DROP_CONFLICT)
                        }
                        Some(ActionError::Conflict) => {
                            Notice::Message(text::PASTE_CLIPBOARD_CHANGED)
                        }
                        Some(ActionError::Disabled) => Notice::Message(text::PASTE_EMPTY),
                        Some(ActionError::Partial) => Notice::Error(text::TRANSFER_PARTIAL),
                        Some(ActionError::Skipped) => Notice::Message(text::TRANSFER_SKIPPED),
                        Some(ActionError::Interrupted) => Notice::Error(text::TRANSFER_INTERRUPTED),
                        Some(error) => Notice::Error(action_message(error)),
                        None if rename.is_some() => {
                            Notice::Message(if result == ActionResult::cancelled() {
                                text::RENAME_CANCELLED
                            } else {
                                text::RENAME_DONE
                            })
                        }
                        None if deleting => Notice::Message(text::DELETE_DONE),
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
                    }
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
                    let mut edit = creation
                        .and_then(|c| c.folder.map(|target| (target, c.entry)))
                        .filter(|_| {
                            result == ActionResult::completed()
                                && this.session.active_tab_id == origin.tab()
                                && this.page.is_none()
                                && this.active().scan_id == initial
                                && this.active().revision == revision
                                && this.active().is_directory()
                                && changed.contains(&this.active().folder_key)
                        });
                    if let Some((target, entry)) = edit.as_mut() {
                        // A filter can hide the newly assigned default name.
                        let view = this.listings.get_mut(&origin.tab()).unwrap();
                        if view.filter().is_some() {
                            view.end_filter();
                        }
                        if this.publish_created_folder(target, entry.take(), cx) {
                            changed.remove(&this.active().folder_key);
                        }
                    } else if !uncertain && let Some(watches) = &this.host.watches {
                        changed.retain(|key| !watches.covers(key));
                    }
                    if !changed.is_empty() {
                        this.refresh_folders(&changed, window, cx);
                    }
                    if let Some((target, _)) = edit {
                        this.queue_folder_edit(target);
                    }
                    if deleting
                        || returning
                        || rename.is_some()
                        || ((internal || restoring) && moving)
                    {
                        this.refresh_search(origin, cx);
                    }
                }
                if result == ActionResult::completed()
                    && let Some((origin, edit)) = rename
                {
                    this.renamed(origin, edit, window, cx);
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
