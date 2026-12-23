//! The editor belongs to one row. The operation always uses the original path,
//! even if an asynchronous listing or shell prompt changes the selection.
use super::Explorer;
use crate::{
    feedback::Notice,
    filesystem::{Transfer, location},
    listing::{Listing, ListingOrigin, ScanId, SnapshotId},
    localization::{Message, text},
    platform,
    search::Hit,
};
use drift_core::v1::{
    DirectoryChange, DirectoryEntry, ItemKind, ItemTarget, RenameItem, directory_change::Change,
    event::Action,
};
use gpui_kit::{
    AppContext, Context, Entity, Focusable, PromptButton, PromptLevel, ScrollStrategy,
    SharedString, Subscription, Window,
    component::input::{InputEvent, InputState},
};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) enum Rename {
    #[default]
    Idle,
    Waiting {
        scan: ScanId,
        revision: Option<u64>,
        target: ItemTarget,
    },
    Editing(Edit),
}

pub(crate) struct Edit {
    pub input: Entity<InputState>,
    pub path: PathBuf,
    source: Source,
    item: ItemTarget,
    _events: Subscription,
}

enum Source {
    Row(u64),
    Tree(SharedString),
}

enum Proposal {
    Unchanged,
    Apply(RenameItem),
    ConfirmExtension(RenameItem),
}

impl Edit {
    fn propose(&self, name: String) -> Result<Proposal, Message> {
        if self
            .path
            .file_name()
            .is_some_and(|old| old == name.as_str())
        {
            return Ok(Proposal::Unchanged);
        }
        if !platform::valid_name(&name) {
            return Err(text::RENAME_INVALID);
        }
        let warn = self.item.kind() == ItemKind::File && extension_changed(&self.path, &name);
        let request = RenameItem {
            item: Some(self.item.clone()),
            name,
        };
        Ok(if warn {
            Proposal::ConfirmExtension(request)
        } else {
            Proposal::Apply(request)
        })
    }
}

impl Rename {
    pub(crate) fn edit(&self) -> Option<&Edit> {
        match self {
            Self::Editing(edit) => Some(edit),
            _ => None,
        }
    }

    pub(crate) fn row_input(&self, path: &Path, ordinal: u64) -> Option<&Entity<InputState>> {
        let edit = self.edit()?;
        (matches!(edit.source, Source::Row(id) if id == ordinal) && edit.path == path)
            .then_some(&edit.input)
    }

    pub(crate) fn tree_input(&self, path: &Path, id: &SharedString) -> Option<&Entity<InputState>> {
        let edit = self.edit()?;
        (matches!(&edit.source, Source::Tree(key) if key == id) && edit.path == path)
            .then_some(&edit.input)
    }

    pub(super) fn cancel(&mut self) {
        *self = Self::Idle;
    }

    // Use the row captured at F2, even if selection changed before the
    // watcher reported its removal. A pending creation awaits the new scan.
    pub(crate) fn retire_rows(&mut self, retired: impl FnOnce(u64) -> bool) {
        if let Self::Editing(Edit {
            source: Source::Row(id),
            ..
        }) = self
            && retired(*id)
        {
            self.cancel();
        }
    }

    fn queue(&mut self, target: ItemTarget, listing: &Listing) {
        if let Some(scan) = listing.scan_id
            && self.edit().is_none()
        {
            *self = Self::Waiting {
                scan,
                revision: (listing.displayed == SnapshotId::Scan(scan)).then_some(listing.revision),
                target,
            };
        }
    }

    // Only called when the scan and queued changes have settled. Consume
    // the request once, including when the user has moved to another row.
    fn select_created(&mut self, listing: &mut Listing, folder: &Path) -> Option<ItemTarget> {
        let Self::Waiting {
            scan,
            revision,
            target,
        } = std::mem::take(self)
        else {
            return None;
        };
        if listing.scan_id != Some(scan)
            || revision.is_some_and(|r| r != listing.revision)
            || listing.filter().is_some()
        {
            return None;
        }
        let path = platform::mutable_path(&target)?;
        if path.parent() != Some(folder) {
            return None;
        }
        let (index, row) = listing.rows.iter().enumerate().find(|(_, r)| {
            r.directory
                && path.file_name() == Some(r.name.as_os_str())
                && target
                    .expected_identity
                    .as_deref()
                    .is_none_or(|expected| r.identity.as_deref() == Some(expected))
        })?;
        let item = row.target(&path);
        listing.select(row.ordinal, false, false);
        listing
            .scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        Some(item)
    }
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
                self.tabs.active_tab().unwrap().directory_load(),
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
        self.rename.queue(target, self.tabs.active());
    }

    pub(crate) fn edit_created(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.rename, Rename::Waiting { .. })
            || !self.active().pending.current()
            || matches!(
                self.tabs.active_tab().unwrap().directory_load(),
                Some(drift_core::v1::navigation_session::Load::Pending(_))
            )
        {
            return;
        }
        if self.page.is_some()
            || self.address.read(cx).focus_handle(cx).is_focused(window)
            || cx.has_active_drag()
            || self.gesture.selecting()
        {
            return self.rename.cancel();
        }
        let Some(folder) = self.current_path() else {
            return self.rename.cancel();
        };
        if let Some(item) = self.rename.select_created(self.tabs.active_mut(), &folder) {
            self.begin_rename(vec![item], None, window, cx);
        }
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
        if self.files.transferring() {
            return self.notify(Notice::Message(text::RENAME_BUSY), cx);
        }
        let Some(path) = platform::mutable_path(item) else {
            return;
        };
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            return self.notify(Notice::Message(text::RENAME_READ_ONLY), cx);
        };
        let source = if let Some(id) = tree_item {
            let Some(index) = self.tree.state.read(cx).index_of(&id) else {
                return;
            };
            self.tree.select(index, cx);
            Source::Tree(id)
        } else {
            let view = self.active();
            let Some(ordinal) = view.selection.single() else {
                return;
            };
            let Some(index) = view.row_order().position(ordinal) else {
                return;
            };
            // The name editor starts in the first column, even after a click
            // on metadata at the far end of a wide table.
            let scroll = view.scroll.0.borrow().base_handle.clone();
            scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), scroll.offset().y));
            view.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            Source::Row(ordinal)
        };
        let input = cx.new(|cx| {
            let mut field = InputState::new(window, cx);
            field.set_value(name.to_owned(), window, cx);
            field
        });
        let events = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if this.rename.edit().is_none_or(|edit| &edit.input != input) {
                    return;
                }
                match event {
                    InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                        this.submit_rename(input.read(cx).value().to_string(), window, cx);
                    }
                    InputEvent::Blur => {
                        this.rename.cancel();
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
        self.gesture.cancel_press();
        self.rename = Rename::Editing(Edit {
            item: item.clone(),
            input,
            path,
            source,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tree = self
            .rename
            .edit()
            .is_some_and(|edit| matches!(edit.source, Source::Tree(_)));
        self.rename.cancel();
        if tree {
            self.tree
                .state
                .update(cx, |state, cx| state.focus(window, cx));
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn submit_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.rename.edit() else {
            return;
        };
        let proposal = match edit.propose(name) {
            Ok(proposal) => proposal,
            Err(message) => return self.notify(Notice::Message(message), cx),
        };
        self.finish_rename(window, cx);
        let request = match proposal {
            Proposal::Unchanged => return,
            Proposal::Apply(item) => return self.transfer(Transfer::Rename(item), window, cx),
            Proposal::ConfirmExtension(item) => Transfer::Rename(item),
        };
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
        if self.tabs.origin() != origin || !self.active().is_directory() {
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
            let view = self.tabs.listing_mut(origin.tab()).unwrap();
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
