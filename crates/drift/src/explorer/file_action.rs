//! File shortcuts, menu captions and the settings page share the same bindings.
use super::*;
use crate::{
    filesystem::{ClipboardText, Transfer},
    platform,
};
use drift_core::v1::control_binding::Command as Key;
use drift_core::v1::{
    CopyPaths, DeleteItems, ItemTarget, delete_items::Mode, item_command::Operation,
};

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
    pub(super) fn file_key(
        &mut self,
        command: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_recent() {
            match command {
                FileAction::Delete => self.remove_recents(cx),
                FileAction::Copy | FileAction::CopyPath => {
                    if let Some(items) = self.active().selected_targets(|| self.path(), false) {
                        self.run_items(command, items, None, window, cx);
                    }
                }
                _ => {}
            }
            return;
        }
        let mut tree_item = None;
        let items = if self.focus.is_focused(window) {
            let listing = self.active();
            if command == FileAction::Paste {
                // Search has no implicit destination, even when its originating
                // tab or a single search result happens to be a directory.
                if listing.search.is_none() {
                    self.paste_into(&self.path(), window, cx);
                }
                return;
            }
            if listing.search.is_none() && listing.selection.ordinals.is_empty() {
                if matches!(command, FileAction::Copy | FileAction::CopyPath) {
                    self.dispatch(Action::CopyPath(Empty {}), window, cx);
                }
                return;
            }
            let Some(items) = listing.selected_targets(|| self.path(), command.changes_entry())
            else {
                return;
            };
            items
        } else {
            let tree = self.tree.state.read(cx);
            if !tree.focus_handle(cx).is_focused(window) {
                return;
            }
            if command.changes_entry()
                && tree
                    .selected_index()
                    .and_then(|i| tree.entry(i))
                    .is_none_or(|row| row.is_root())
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
            tree_item = Some(item.id.clone());
            vec![self.tree.target(&item.id, path)]
        };
        self.run_items(command, items, tree_item, window, cx);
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
            FileAction::Delete => return self.delete_items(items, Mode::Recycle, window, cx),
            FileAction::DeletePermanently => {
                return self.delete_items(items, Mode::Permanent, window, cx);
            }
            FileAction::Paste => return,
        };
        self.write_items(operation, items, window, cx);
    }

    fn delete_items(
        &mut self,
        items: Vec<ItemTarget>,
        mode: Mode,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.deleting || items.is_empty() || self.area.is_some() || cx.has_active_drag() {
            return;
        }
        if !platform::mutable_items(&items) {
            return self.notify(Notice::Message(text::FILE_DELETE_LOCATION), cx);
        }
        if self.transfers_in_flight != 0 {
            return self.notify(Notice::Message(text::FILE_DELETE_BUSY), cx);
        }
        let request = DeleteItems {
            items,
            mode: mode.into(),
        };
        self.transfer(Transfer::Delete(request), window, cx);
    }
}
