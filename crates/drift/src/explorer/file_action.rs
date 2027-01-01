//! File shortcuts, menu captions and the settings page share the same bindings.
use super::{Explorer, ListInput, files::DeleteBlock};
use crate::{
    feedback::Notice,
    filesystem::{ClipboardText, Transfer},
    listing::ListingOrigin,
    localization::{Message, text},
    platform,
};
use drift_core::v1::{
    CopyPaths, DeleteItems, Empty, ItemTarget, control_binding::Command as Key, delete_items::Mode,
    event::Action, item_command::Operation,
};
use gpui_kit::{Context, Focusable, Window};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileAction {
    Cut,
    Copy,
    Paste,
    CopyPath,
    Rename,
    Delete,
    DeletePermanently,
}

impl FileAction {
    pub const ALL: [Self; 7] = [
        Self::Cut,
        Self::Copy,
        Self::Paste,
        Self::CopyPath,
        Self::Rename,
        Self::Delete,
        Self::DeletePermanently,
    ];

    pub fn binding(self) -> (Message, Key) {
        match self {
            Self::Cut => (text::FILE_CUT, Key::Cut),
            Self::Copy => (text::FILE_COPY, Key::Copy),
            Self::Paste => (text::FILE_PASTE, Key::Paste),
            Self::CopyPath => (text::FILE_COPY_PATH, Key::CopyPath),
            Self::Rename => (text::FILE_RENAME, Key::Rename),
            Self::Delete => (text::FILE_DELETE, Key::Delete),
            Self::DeletePermanently => (text::FILE_DELETE_PERMANENTLY, Key::DeletePermanently),
        }
    }

    pub(crate) fn for_command(command: Key) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|action| action.binding().1 == command)
    }

    fn changes_entry(self) -> bool {
        matches!(self, Self::Rename | Self::Delete | Self::DeletePermanently)
    }
}

impl Explorer {
    pub(crate) fn create_folder(&mut self, path: &Path, window: &Window, cx: &mut Context<Self>) {
        if !path.is_absolute()
            || platform::server(path).is_some()
            || self.files.transferring()
            || self.rename.edit().is_some()
        {
            return;
        }
        self.transfer(
            Transfer::CreateFolder(drift_core::v1::CreateFolder {
                destination: Some(platform::encode(path.as_os_str())),
                name: self.locale.text(text::MENU_NEW_FOLDER).into(),
            }),
            window,
            cx,
        );
    }

    pub(crate) fn file_key(
        &mut self,
        command: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focus.is_focused(window) || self.is_recent() {
            self.invoke_selection(ListInput::File(command), window, cx);
            return;
        }
        let tree = self.tree.state.read(cx);
        if !tree.focus_handle(cx).is_focused(window) {
            return;
        }
        if command.changes_entry()
            && tree
                .selected_index()
                .and_then(|i| tree.entry(i))
                .is_none_or(|row| row.is_root() || self.tree.shortcut_id(&row.item().id).is_some())
        {
            return;
        }
        let Some(item) = tree.selected_item() else {
            return;
        };
        let Some(path) = self.tree.paths.get(&item.id) else {
            return;
        };
        if command == FileAction::Paste {
            return self.paste_into(&path.clone(), window, cx);
        }
        let items = vec![self.tree.target(&item.id, path)];
        self.run_items(command, items, Some(item.id.clone()), window, cx);
    }

    pub(super) fn run_file_selection(
        &mut self,
        command: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let listing = self.active();
        if command == FileAction::Paste {
            // Search has no implicit destination, even when its originating
            // tab or a single search result happens to be a directory.
            if listing.is_directory()
                && let Some(folder) = self.current_path()
            {
                self.paste_into(&folder, window, cx);
            }
            return;
        }
        if listing.is_directory() && listing.selection.ordinals.is_empty() {
            if matches!(command, FileAction::Copy | FileAction::CopyPath) {
                self.dispatch(Action::CopyPath(Empty {}), window, cx);
            } else if matches!(command, FileAction::Delete | FileAction::DeletePermanently) {
                self.files.log.blocked_delete(DeleteBlock::NoSelection);
            }
            return;
        }
        let Some(items) = listing.selected_targets(|| self.current_path(), command.changes_entry())
        else {
            if matches!(command, FileAction::Delete | FileAction::DeletePermanently) {
                self.files.log.blocked_delete(DeleteBlock::InvalidTarget);
            }
            return;
        };
        self.run_items(command, items, None, window, cx);
    }

    pub(crate) fn run_items(
        &mut self,
        command: FileAction,
        items: Vec<ItemTarget>,
        tree_item: Option<gpui_kit::SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let operation = match command {
            FileAction::Rename => return self.begin_rename(items, tree_item, window, cx),
            FileAction::Copy => Operation::Copy,
            FileAction::Cut if !platform::mutable_items(&items) => return,
            FileAction::Cut => Operation::Cut,
            FileAction::CopyPath => {
                let Some(paths) = items.into_iter().map(|item| item.path).collect() else {
                    return;
                };
                return self.copy_text(ClipboardText::Paths(&CopyPaths { paths }), cx);
            }
            FileAction::Delete | FileAction::DeletePermanently => {
                let mode = if command == FileAction::DeletePermanently {
                    Mode::Permanent
                } else {
                    Mode::ConfirmIfPermanent
                };
                let origin = tree_item.is_none().then(|| self.tabs.origin());
                return self.delete_items(items, mode, origin, window, cx);
            }
            FileAction::Paste => return,
        };
        self.write_items(operation, items, window, cx);
    }

    pub(crate) fn recycle_drop(
        &mut self,
        items: Vec<ItemTarget>,
        origin: ListingOrigin,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_items(items, Mode::Recycle, Some(origin), window, cx);
    }

    fn delete_items(
        &mut self,
        items: Vec<ItemTarget>,
        mode: Mode,
        origin: Option<ListingOrigin>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.deleting() {
            return self.files.log.blocked_delete(DeleteBlock::AlreadyDeleting);
        }
        if items.is_empty() {
            return self.files.log.blocked_delete(DeleteBlock::NoSelection);
        }
        if self.gesture.selecting() || cx.has_active_drag() {
            return self
                .files
                .log
                .blocked_delete(DeleteBlock::SelectingOrDragging);
        }
        if !platform::mutable_items(&items) {
            self.files.log.blocked_delete(DeleteBlock::InvalidTarget);
            return self.notify(Notice::Message(text::FILE_DELETE_LOCATION), cx);
        }
        if !self.files.allows_delete() {
            self.files.log.blocked_delete(DeleteBlock::OtherOperation);
            return self.notify(Notice::Message(text::FILE_OPERATION_BUSY), cx);
        }
        if let Some(origin) = origin
            && let Some(list) = self.tabs.at_mut(origin)
        {
            list.prepare_delete();
        }
        let request = DeleteItems {
            items,
            mode: mode.into(),
        };
        self.transfer_from(
            origin.unwrap_or_else(|| self.tabs.origin()),
            Transfer::Delete(request),
            window,
            cx,
        );
    }
}
