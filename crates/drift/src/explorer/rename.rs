//! The editor belongs to one row. The operation always uses the original path,
//! even if an asynchronous listing or shell prompt changes the selection.
use super::*;
use crate::{filesystem::Transfer, platform, search::Hit};
use drift_core::v1::{ItemKind, ItemTarget, RenameItem};
use gpui_kit::{PromptButton, PromptLevel, SharedString};

pub(crate) struct Edit {
    pub input: Entity<InputState>,
    pub path: PathBuf,
    pub tree_item: Option<SharedString>,
    item: ItemTarget,
    _events: Subscription,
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
            let index = if let Some(search) = &view.search {
                search.selected.keys().next().copied()
            } else {
                view.selection
                    .single()
                    .and_then(|n| view.rows.iter().position(|row| row.ordinal == n))
            };
            let Some(index) = index else { return };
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
        id: u64,
        generation: u64,
        edit: RenameItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.active_tab_id != id
            || self.active().search.is_some()
            || self.active().displayed_request != generation
        {
            return;
        }
        let Some(item) = edit.item else { return };
        let Some(old) = platform::mutable_path(&item) else {
            return;
        };
        let path = old.with_file_name(edit.name);
        let directory = item.kind() == ItemKind::Folder;
        let current = self.path();
        if directory && let Ok(tail) = current.strip_prefix(&old) {
            self.dispatch(Action::Navigate(location(&path.join(tail))), window, cx);
        } else if old.parent() == Some(current.as_path()) {
            let view = self.listings.get_mut(&id).unwrap();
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
