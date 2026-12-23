//! Each location owns its listing. Undo belongs to the window.
use super::Explorer;
use crate::{
    feedback::{Notice, action_message},
    filesystem::Transfer,
    listing::{self, ScanId, SnapshotId, Trash},
    localization::text,
};
use drift_core::v1::{
    DirectoryEntry, DirectoryError, DirectoryEvent, ItemKind, TrashItems, directory_event::Update,
};
use gpui_kit::{Context, Window};

impl Explorer {
    pub(super) fn load_trash(&mut self, id: u64, request_id: ScanId, cx: &mut Context<Self>) {
        let listing = self.tabs.listing_mut(id).unwrap();
        let listing::ListingSource::Trash(trash) = &mut listing.source else {
            return;
        };
        *trash = Trash::default();
        listing.begin_snapshot(SnapshotId::Scan(request_id));
        listing.details.entries.clear();
        listing.cancel_restore();
        let request = (self.host.trash)();
        listing.scan = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                let update = match &result {
                    Ok(snapshot) => Update::Completed(this.tabs.snapshot(snapshot.entries.len())),
                    Err(_) => Update::Failed(DirectoryError::Io.into()),
                };
                let event = DirectoryEvent {
                    request_id: request_id.0,
                    sequence: 1,
                    update: Some(update),
                };
                // Use the same request ownership and cancellation as a folder scan.
                if !this.tabs.accept_directory(event) {
                    return;
                }
                let listing = this.tabs.listing_mut(id).unwrap();
                listing.scan = None;
                let mut trash = Trash::default();
                match result {
                    Ok(snapshot) => {
                        trash.incomplete = snapshot.incomplete;
                        let entries = snapshot.entries.into_iter().filter_map(|entry| {
                            let Some(original) = entry
                                .original_path
                                .as_ref()
                                .and_then(crate::platform::decode)
                            else {
                                trash.incomplete = true;
                                return None;
                            };
                            let data = DirectoryEntry {
                                directory: entry.kind() == ItemKind::Folder,
                                size_bytes: entry.size_bytes,
                                modified_unix_ms: entry.modified_unix_ms,
                                ..Default::default()
                            };
                            trash.ids.push(entry.id);
                            Some((original.into(), entry.removed_unix_ms, data))
                        });
                        listing.set_details(SnapshotId::Scan(request_id), entries);
                    }
                    Err(error) => trash.error = Some(action_message(error)),
                }
                if let listing::ListingSource::Trash(state) = &mut listing.source {
                    *state = trash;
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn trash_changed(&mut self, cx: &mut Context<Self>) {
        let open: Vec<_> = self
            .tabs
            .entries()
            .filter_map(|(id, listing)| listing.trash().is_some().then_some(id))
            .collect();
        for id in open {
            self.reload_tab(id, cx);
        }
    }

    fn selected_trash_ids(&self) -> Option<Vec<Vec<u8>>> {
        let trash = self.active().trash()?;
        let selected = &self.active().selection.ordinals;
        if self.page.is_some() || selected.is_empty() {
            return None;
        }
        let ids: Vec<_> = self
            .active()
            .rows
            .iter()
            .filter(|row| self.active().selection.contains(row.ordinal))
            .map(|row| trash.ids.get(row.ordinal as usize).cloned())
            .collect::<Option<_>>()?;
        (ids.len() == selected.len()).then_some(ids)
    }

    pub(crate) fn restore_selected(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(ids) = self.selected_trash_ids() {
            self.restore(ids, window, cx);
        }
    }

    pub(crate) fn purge_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ids) = self.selected_trash_ids() else {
            return;
        };
        if self.transferring() {
            return self.notify(Notice::Message(text::TRASH_BUSY), cx);
        }
        self.transfer(Transfer::Purge(TrashItems { ids }), window, cx);
    }

    fn restore(&mut self, ids: Vec<Vec<u8>>, window: &Window, cx: &mut Context<Self>) {
        if self.transferring() {
            return self.notify(Notice::Message(text::TRASH_BUSY), cx);
        }
        self.transfer(Transfer::Restore(TrashItems { ids }), window, cx);
    }
}
