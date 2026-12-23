//! The editor belongs to one row. The operation always uses the original path,
//! even if an asynchronous listing or shell prompt changes the selection.
use super::*;
use crate::{filesystem::Transfer, platform, search::Hit};
use drift_core::v1::{
    DirectoryChange, DirectoryEntry, ItemKind, ItemTarget, RenameItem, directory_change::Change,
};
use gpui_kit::{PromptButton, PromptLevel, SharedString};

pub(crate) struct Edit {
    pub input: Entity<InputState>,
    pub path: PathBuf,
    pub tree_item: Option<SharedString>,
    item: ItemTarget,
    _events: Subscription,
}

pub(super) struct CreatedFolder {
    scan: ScanId,
    revision: Option<u64>,
    target: ItemTarget,
}

fn selection_end(name: &str, folder: bool) -> usize {
    if folder {
        return name.len();
    }
    Path::new(name)
        .file_stem()
        .map_or(name.len(), |stem| stem.len())
}

fn extension_changed(old: &Path, name: &str) -> bool {
    old.extension().is_some_and(|ext| {
        Path::new(name)
            .extension()
            .is_none_or(|next| !next.eq_ignore_ascii_case(ext))
    })
}

impl Explorer {
    pub(super) fn publish_created_folder(
        &mut self,
        target: &ItemTarget,
        record: Option<DirectoryEntry>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(record) = record else { return false };
        let Some(path) = platform::mutable_path(target) else {
            return false;
        };
        if !record.directory
            || !record.visible_in_folder()
            || record.identity.is_none()
            || record.identity.as_ref() != target.expected_identity.as_deref()
            || record.name.as_ref().and_then(platform::decode).as_deref() != path.file_name()
            || path.parent() != self.current_path().as_deref()
            || !matches!(
                self.session.active_tab().unwrap().directory_load(),
                Some(drift_core::v1::navigation_session::Load::Ready(_))
            )
        {
            return false;
        }
        self.update_directory(
            self.active().folder_key.clone(),
            Some(&[DirectoryChange {
                change: Some(Change::Inserted(record)),
            }]),
            cx,
        );
        true
    }

    pub(super) fn queue_folder_edit(&mut self, target: ItemTarget) {
        let view = self.active();
        self.created = view.scan_id.map(|scan| CreatedFolder {
            scan,
            revision: (view.displayed == SnapshotId::Scan(scan)).then_some(view.revision),
            target,
        });
    }

    pub(crate) fn edit_created(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.created.is_none()
            || !self.active().pending.current()
            || matches!(
                self.session.active_tab().unwrap().directory_load(),
                Some(drift_core::v1::navigation_session::Load::Pending(_))
            )
        {
            return;
        }
        let Some(CreatedFolder {
            scan,
            revision,
            target,
        }) = self.created.take()
        else {
            return;
        };
        if self.active().scan_id != Some(scan)
            || revision.is_some_and(|r| r != self.active().revision)
            || self.rename.is_some()
            || self.page.is_some()
            || self.active().filter().is_some()
            || self.address.read(cx).focus_handle(cx).is_focused(window)
            || cx.has_active_drag()
            || self.area.is_some()
        {
            return;
        }
        let Some(path) = platform::mutable_path(&target) else {
            return;
        };
        if path.parent() != self.current_path().as_deref() {
            return;
        }
        let Some((index, row)) = self.active().rows.iter().enumerate().find(|(_, r)| {
            r.directory
                && path.file_name() == Some(r.name.as_os_str())
                && target
                    .expected_identity
                    .as_deref()
                    .is_none_or(|expected| r.identity.as_deref() == Some(expected))
        }) else {
            return;
        };
        let id = row.ordinal;
        let item = row.target(&path);
        let listing = self.listings.get_mut(&self.session.active_tab_id).unwrap();
        listing.select(id, false, false);
        listing
            .scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        self.begin_rename(vec![item], None, window, cx);
    }

    pub(super) fn begin_rename(
        &mut self,
        items: Vec<ItemTarget>,
        tree_item: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let [item] = items.as_slice() else {
            return self.notify(Notice::Message(text::RENAME_ONE), cx);
        };
        if self.transfers_in_flight != 0 {
            return self.notify(Notice::Message(text::RENAME_BUSY), cx);
        }
        let Some(path) = platform::mutable_path(item) else {
            return;
        };
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            return self.notify(Notice::Message(text::RENAME_READ_ONLY), cx);
        };
        if let Some(id) = &tree_item {
            let Some(index) = self.tree.state.read(cx).index_of(id) else {
                return;
            };
            self.tree.select(index, cx);
        } else {
            let view = self.active();
            let index = view
                .selection
                .single()
                .and_then(|ordinal| view.row_order().position(ordinal));
            let Some(index) = index else { return };
            // The name editor starts in the first column, even after a click
            // on metadata at the far end of a wide table.
            let scroll = view.scroll.0.borrow().base_handle.clone();
            scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), scroll.offset().y));
            view.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        let input = cx.new(|cx| {
            let mut field = InputState::new(window, cx);
            field.set_value(name.to_owned(), window, cx);
            field
        });
        let events = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if this.rename.as_ref().is_none_or(|edit| &edit.input != input) {
                    return;
                }
                match event {
                    InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                        this.submit_rename(input.read(cx).value().to_string(), window, cx);
                    }
                    InputEvent::Blur => {
                        this.rename = None;
                        cx.notify();
                    }
                    _ => {}
                }
            },
        );
        input.update(cx, |field, cx| {
            field.focus(window, cx);
            field.set_selected_range(0..selection_end(name, item.kind() == ItemKind::Folder), cx);
        });
        self.pressed = None;
        self.rename = Some(Edit {
            item: item.clone(),
            input,
            path,
            tree_item,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .rename
            .take()
            .is_some_and(|edit| edit.tree_item.is_some())
        {
            self.tree
                .state
                .update(cx, |state, cx| state.focus(window, cx));
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn submit_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.rename else { return };
        if edit
            .path
            .file_name()
            .is_some_and(|old| old == name.as_str())
        {
            return self.finish_rename(window, cx);
        }
        if !platform::valid_name(&name) {
            return self.notify(Notice::Message(text::RENAME_INVALID), cx);
        }
        let warn = edit.item.kind() == ItemKind::File && extension_changed(&edit.path, &name);
        let request = Transfer::Rename(RenameItem {
            item: Some(edit.item.clone()),
            name,
        });
        self.finish_rename(window, cx);
        if !warn {
            return self.transfer(request, window, cx);
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            self.locale.text(text::RENAME_EXTENSION),
            Some(self.locale.text(text::RENAME_EXTENSION_WARNING)),
            &[
                PromptButton::cancel(self.locale.text(text::FILE_CANCEL)),
                PromptButton::new(self.locale.text(text::RENAME_CHANGE)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if matches!(answer.await, Ok(1)) {
                let _ = this.update_in(cx, |this, window, cx| this.transfer(request, window, cx));
            }
        })
        .detach();
    }

    pub(super) fn renamed(
        &mut self,
        origin: ListingOrigin,
        edit: RenameItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.listing_origin() != origin || !self.active().is_directory() {
            return;
        }
        let Some(item) = edit.item else { return };
        let Some(old) = platform::mutable_path(&item) else {
            return;
        };
        let path = old.with_file_name(edit.name);
        let directory = item.kind() == ItemKind::Folder;
        let Some(current) = self.current_path() else {
            return;
        };
        if directory && let Ok(tail) = current.strip_prefix(&old) {
            self.dispatch(Action::Navigate(location(&path.join(tail))), window, cx);
        } else if old.parent() == Some(current.as_path()) {
            let view = self.listings.get_mut(&origin.tab()).unwrap();
            if !view.selection.ordinals.is_empty()
                && view.selection.single().is_none_or(|ordinal| {
                    !view.rows.iter().any(|r| {
                        r.ordinal == ordinal && Some(r.name.as_os_str()) == old.file_name()
                    })
                })
            {
                return;
            }
            view.reveal = Some(Hit { path, directory });
            view.reveal_if_present();
        }
    }
}
