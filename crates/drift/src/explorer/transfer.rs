//! Capture file commands at the gesture. Only the host reads or writes files.
use super::{
    Explorer,
    clipboard::ClipboardEffect,
    files::{Direction, Refresh, TransferStatus},
};
use crate::{
    feedback::{Notice, action_message},
    filesystem::{self, ClipboardText, Transfer},
    listing::{ListingOrigin, ScanId},
    localization::text,
    platform,
};
use drift_core::v1::{
    ActionResult, CopyInto, ImportDrop, ItemCommand, ItemTarget, event::Action,
    item_command::Operation,
};
use gpui_kit::{Context, Window};
use std::{collections::HashSet, path::Path};

impl Explorer {
    pub(crate) fn transfer_status_data(&self) -> Option<TransferStatus> {
        self.files.status()
    }

    pub(crate) fn cancel_transfer(&self, id: u64, cx: &mut Context<Self>) {
        if self.files.request_cancel(id) {
            cx.notify();
        }
    }

    pub fn copy_text(&mut self, text: ClipboardText<'_>, cx: &mut Context<Self>) {
        self.copy_with_notice(text, Notice::Copied, cx);
    }

    pub fn copy_file_log(&mut self, cx: &mut Context<Self>) {
        let report = self.files.log.report();
        self.copy_with_notice(
            ClipboardText::Text(&report),
            Notice::Message(text::FILE_LOG_COPIED),
            cx,
        );
    }

    fn copy_with_notice(
        &mut self,
        text: ClipboardText<'_>,
        success: Notice,
        cx: &mut Context<Self>,
    ) {
        self.files.clipboard.supersede();
        let message = if (self.host.copy)(text) == ActionResult::completed() {
            success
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
        let request = ItemCommand {
            operation: operation.into(),
            items,
        };
        let started = self.files.clipboard.publish(operation, || {
            let reply = (self.host.item_command)(request)?;
            Ok(cx.spawn_in(window, async move |this, cx| {
                let write = reply.recv().await.unwrap_or_default();
                let _ = this.update_in(cx, |this, window, cx| {
                    let effect = this.files.clipboard.finish(write);
                    this.apply_clipboard(effect, window, cx);
                    cx.notify();
                });
            }))
        });
        if let Err(error) = started {
            return self.notify(Notice::Error(action_message(error)), cx);
        }
        self.feedback.dismiss();
        cx.notify();
    }

    pub(crate) fn can_paste(&self) -> bool {
        self.files.clipboard.pending() || (self.host.can_paste)()
    }

    pub(crate) fn paste_into(&mut self, folder: &Path, window: &Window, cx: &mut Context<Self>) {
        if self.page.is_some() || !folder.is_absolute() || platform::server(folder).is_some() {
            return;
        }
        let effect = self.files.clipboard.paste_into(folder, self.host.can_paste);
        self.apply_clipboard(effect, window, cx);
    }

    fn apply_clipboard(
        &mut self,
        effect: ClipboardEffect,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        match effect {
            ClipboardEffect::Paste(paste) => self.transfer(Transfer::PasteInto(paste), window, cx),
            ClipboardEffect::Notify(notice) => self.notify(notice, cx),
            ClipboardEffect::None => {}
        }
    }

    pub(super) fn replay(&mut self, direction: Direction, window: &Window, cx: &mut Context<Self>) {
        match self.files.replay(direction) {
            Ok(request) => {
                self.start_transfer(self.tabs.origin(), request, Some(direction), window, cx)
            }
            Err(message) => self.notify(Notice::Message(message), cx),
        }
    }

    pub fn copy_into(
        &mut self,
        destination: &Path,
        files: &gpui_kit::ExternalPaths,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.page.is_some() {
            return;
        }
        let destination = Some(platform::encode(destination.as_os_str()));
        let request = if files.paths().is_empty() {
            Transfer::ImportDrop(ImportDrop { destination })
        } else {
            Transfer::Drop(CopyInto {
                sources: files
                    .paths()
                    .iter()
                    .map(|p| platform::encode(p.as_os_str()))
                    .collect(),
                destination,
            })
        };
        self.transfer(request, window, cx);
    }

    pub(crate) fn transfer(&mut self, request: Transfer, window: &Window, cx: &mut Context<Self>) {
        self.transfer_from(self.tabs.origin(), request, window, cx);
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

    fn start_transfer(
        &mut self,
        origin: ListingOrigin,
        request: Transfer,
        replay: Option<Direction>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let deleting = matches!(request, Transfer::Delete(_));
        let (pending, reply) = match self.files.start(request, replay, &*self.host.transfer) {
            Ok(started) => started,
            Err(error) => {
                if deleting && let Some(list) = self.tabs.at_mut(origin) {
                    list.finish_delete(false);
                }
                return self.notify(Notice::Error(action_message(error)), cx);
            }
        };
        let initial = (self.active().scan_id, self.active().revision);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let reply = reply
                .wait(|progress| {
                    let _ = this.update(cx, |this, cx| {
                        if this.files.update_progress(&pending, progress) {
                            cx.notify();
                        }
                    });
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let outcome = this.files.finish(pending, reply);
                if outcome.trash_changed {
                    this.trash_changed(cx);
                }
                if let Some(completed) = outcome.deletion
                    && let Some(list) = this.tabs.at_mut(origin)
                {
                    list.finish_delete(completed);
                }
                if let Some(refresh) = outcome.refresh {
                    this.refresh_after_transfer(origin, initial, refresh, window, cx);
                }
                if let Some(edit) = outcome.renamed {
                    this.renamed(origin, edit, window, cx);
                }
                this.notify(outcome.notice, cx);
            });
        })
        .detach();
    }

    fn refresh_after_transfer(
        &mut self,
        origin: ListingOrigin,
        initial: (Option<ScanId>, u64),
        refresh: Refresh,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Refresh {
            mut folders,
            uncertain,
            search,
            created,
        } = refresh;
        let mut edit = created
            .and_then(|c| c.folder.map(|target| (target, c.entry)))
            .filter(|_| {
                self.tabs.active_id() == origin.tab()
                    && self.page.is_none()
                    && (self.active().scan_id, self.active().revision) == initial
                    && self.active().is_directory()
                    && folders.contains(&self.active().folder_key)
            });
        if let Some((target, entry)) = edit.as_mut() {
            // A filter can hide the newly assigned default name.
            let view = self.tabs.listing_mut(origin.tab()).unwrap();
            if view.filter().is_some() {
                view.end_filter();
            }
            if self.publish_created_folder(target, entry.take(), cx) {
                folders.remove(&self.active().folder_key);
            }
        } else if !uncertain && let Some(watches) = &self.host.watches {
            folders.retain(|key| !watches.covers(key));
        }
        if !folders.is_empty() {
            self.refresh_folders(&folders, window, cx);
        }
        if let Some((target, _)) = edit {
            self.queue_folder_edit(target, window, cx);
        }
        if search {
            self.refresh_search(origin, cx);
        }
    }

    fn refresh_folders(
        &mut self,
        changed: &HashSet<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs: Vec<_> = self
            .tabs
            .ordered()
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
