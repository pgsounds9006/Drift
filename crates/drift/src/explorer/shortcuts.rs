use super::Explorer;
use crate::{feedback::Notice, localization::text, shortcuts::Store, tree::GroupEdit};
use drift_core::v1::{
    ActionError, CreateLocationGroup, Empty, LocationGroup, Shortcut, ShortcutEdit,
    ShortcutOutcome, Shortcuts, shortcut_edit::Operation,
};
use gpui_kit::{
    AppContext, Context, Focusable, SharedString, Window,
    component::input::{InputEvent, InputState},
};
use std::path::Path;

pub(super) fn load(store: Option<&mut Store>) -> Result<Shortcuts, Notice> {
    let Some(store) = store else {
        return Ok(Shortcuts::default());
    };
    store.load().map_err(|error| match error {
        ActionError::InvalidData | ActionError::AccessDenied => storage_notice(error),
        _ => Notice::Error(text::SHORTCUTS_READ_FAILED),
    })
}

fn storage_notice(error: ActionError) -> Notice {
    let message = match error {
        ActionError::InvalidData => text::SHORTCUTS_INVALID_DATA,
        ActionError::AccessDenied => text::SHORTCUTS_DENIED,
        ActionError::Conflict => text::SHORTCUTS_CONFLICT,
        _ => text::SHORTCUTS_SAVE_FAILED,
    };
    Notice::Error(message)
}

impl Explorer {
    pub fn put_shortcut(&mut self, path: &Path, gap: usize, cx: &mut Context<Self>) {
        self.apply_shortcut(
            ShortcutEdit {
                target: Some(crate::tree::shortcut(path)),
                operation: Some(Operation::Put(gap as u64)),
                ..Default::default()
            },
            cx,
        );
    }

    pub fn unpin(&mut self, id: u64, cx: &mut Context<Self>) {
        self.apply_shortcut(
            ShortcutEdit {
                target: self.tree.shortcut_state().entry(id).cloned(),
                operation: Some(Operation::Remove(Empty {})),
                ..Default::default()
            },
            cx,
        );
    }

    pub fn apply_shortcut(&mut self, edit: ShortcutEdit, cx: &mut Context<Self>) {
        let pin = match edit.operation {
            Some(Operation::Put(_)) if self.settings.values.pin_in_system_favorites => edit
                .target
                .as_ref()
                .filter(|s| s.id == 0 && !self.tree.shortcut_state().pinned(&s.key))
                .cloned(),
            _ => None,
        };
        let Some(outcome) = self.edit_shortcut(edit, cx) else {
            return;
        };
        self.save_with_pin(pin.filter(|_| outcome == ShortcutOutcome::Added), cx);
    }

    pub fn edit_shortcut(
        &mut self,
        edit: ShortcutEdit,
        cx: &mut Context<Self>,
    ) -> Option<ShortcutOutcome> {
        let group = matches!(edit.operation, Some(Operation::Create(_)))
            || edit.target.as_ref().is_some_and(|s| s.group.is_some());
        let outcome = self.tree.edit(edit, &self.host.places, cx);
        let message = match outcome {
            ShortcutOutcome::Updated | ShortcutOutcome::Added | ShortcutOutcome::Removed
                if group =>
            {
                return Some(outcome);
            }
            ShortcutOutcome::Added => text::SHORTCUT_ADDED,
            ShortcutOutcome::Moved => text::SHORTCUT_MOVED,
            ShortcutOutcome::Removed => text::SHORTCUT_REMOVED,
            _ => return None,
        };
        self.notify(Notice::Message(message), cx);
        Some(outcome)
    }

    pub fn save_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.save_with_pin(None, cx);
    }

    fn save_with_pin(&mut self, pin: Option<Shortcut>, cx: &mut Context<Self>) {
        let Some(store) = self.host.shortcuts.as_mut() else {
            return;
        };
        let reply = match store.save(self.tree.snapshot()) {
            Ok(reply) => reply,
            Err(error) => return self.notify(storage_notice(error), cx),
        };
        // Each successful edit owns its reply. Immediately adding a second
        // folder must not cancel the first one's pending pin.
        cx.spawn(async move |view, cx| {
            if let Some(error) = reply.recv().await.unwrap_or_default().failure() {
                let _ = view.update(cx, |this, cx| this.notify(storage_notice(error), cx));
                return;
            }
            let Some(Shortcut {
                folder: Some(folder),
                key,
                ..
            }) = pin
            else {
                return;
            };
            let task = view.read_with(cx, |this, _| {
                (this.settings.values.pin_in_system_favorites
                    && this.tree.shortcut_state().pinned(&key))
                .then(|| (this.host.pin_favorite)(folder))
            });
            if let Ok(Some(task)) = task
                && task.await.is_err()
            {
                let _ = view.update(cx, |this, cx| {
                    this.notify(Notice::Error(text::PIN_FAVORITE_FAILED), cx)
                });
            }
        })
        .detach();
    }

    pub(crate) fn create_group(
        &mut self,
        parent: u64,
        section: bool,
        members: Vec<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.locale.text(if section {
            text::NEW_SECTION
        } else {
            text::NEW_GROUP
        });
        let sections = self
            .tree
            .shortcut_state()
            .children(0)
            .filter(|s| s.group.as_ref().is_some_and(|g| g.section))
            .count();
        let group = LocationGroup {
            name: name.into(),
            section,
            color: (sections % crate::theme::tokens::SECTION_COLORS.len()) as u32,
            collapsed: false,
        };
        let edit = ShortcutEdit {
            operation: Some(Operation::Create(CreateLocationGroup {
                group: Some(group),
                members,
            })),
            parent,
            ..Default::default()
        };
        if self.edit_shortcut(edit, cx).is_some() {
            let id = self.tree.shortcut_state().last_id;
            self.save_shortcuts(cx);
            self.rename_group(id, window, cx);
        }
    }

    pub(crate) fn update_group(
        &mut self,
        id: u64,
        change: impl FnOnce(&mut LocationGroup),
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.tree.shortcut_state().entry(id).cloned() else {
            return;
        };
        let Some(mut group) = target.group.clone() else {
            return;
        };
        change(&mut group);
        self.apply_shortcut(
            ShortcutEdit {
                target: Some(target),
                operation: Some(Operation::Update(group)),
                ..Default::default()
            },
            cx,
        );
    }

    pub(crate) fn ungroup(&mut self, id: u64, cx: &mut Context<Self>) {
        self.apply_shortcut(
            ShortcutEdit {
                target: self.tree.shortcut_state().entry(id).cloned(),
                operation: Some(Operation::Ungroup(Empty {})),
                ..Default::default()
            },
            cx,
        );
    }

    pub(crate) fn toggle_group(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(group) = self
            .tree
            .shortcut_state()
            .entry(id)
            .and_then(|s| s.group.as_ref())
        else {
            return;
        };
        let section = group.section;
        if self.tree.shortcut_state().children(id).next().is_some() {
            self.update_group(id, |g| g.collapsed = !g.collapsed, cx);
        }
        if !section {
            self.tree.mark(id, false, false);
        }
        self.tree.reveal_shortcut(id, cx);
    }

    pub(crate) fn toggle_location(&mut self, item: &SharedString, cx: &mut Context<Self>) {
        if let Some(id) = self.tree.shortcut_id(item)
            && self
                .tree
                .shortcut_state()
                .entry(id)
                .is_some_and(|s| s.group.is_some())
        {
            self.toggle_group(id, cx);
        } else {
            self.tree.clear_marks();
            self.tree.toggle(item, &self.host, cx);
        }
    }

    pub(crate) fn rename_group(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self
            .tree
            .shortcut_state()
            .entry(id)
            .and_then(|s| s.group.as_ref())
        else {
            return;
        };
        let name = group.name.clone();
        let input = cx.new(|cx| {
            let mut field = InputState::new(window, cx);
            field.set_value(name.clone(), window, cx);
            field
        });
        let events = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if this
                    .tree
                    .group_edit
                    .as_ref()
                    .is_none_or(|edit| &edit.input != input)
                {
                    return;
                }
                match event {
                    InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                        this.finish_group_name(true, true, window, cx);
                    }
                    InputEvent::Blur => this.finish_group_name(true, false, window, cx),
                    _ => {}
                }
            },
        );
        self.tree.group_edit = Some(GroupEdit {
            id,
            input: input.clone(),
            _events: events,
        });
        self.tree.replace_places(&self.host.places, cx);
        self.tree.reveal_shortcut(id, cx);
        input.update(cx, |field, cx| {
            field.focus(window, cx);
            field.set_selected_range(0..name.len(), cx);
        });
        cx.notify();
    }

    pub(crate) fn finish_group_name(
        &mut self,
        commit: bool,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.tree.group_edit.take() else {
            return;
        };
        let name = edit.input.read(cx).value().trim().to_owned();
        if commit
            && !name.is_empty()
            && !name.contains(['\n', '\r', '\0'])
            && self
                .tree
                .shortcut_state()
                .entry(edit.id)
                .and_then(|s| s.group.as_ref())
                .is_some_and(|g| g.name != name)
        {
            self.update_group(edit.id, |g| g.name = name, cx);
        } else {
            self.tree.replace_places(&self.host.places, cx);
        }
        if focus {
            self.tree.state.read(cx).focus_handle(cx).focus(window, cx);
            self.tree.reveal_shortcut(edit.id, cx);
        }
        cx.notify();
    }

    pub(crate) fn sync_location_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An input scrolled out of the virtual list loses its mouse and
        // Blur listeners before focus moves to the next control.
        if self
            .tree
            .group_edit
            .as_ref()
            .is_some_and(|edit| !edit.input.read(cx).focus_handle(cx).is_focused(window))
        {
            self.finish_group_name(true, false, window, cx);
        }
        if self.menu_session.is_none()
            && !self.tree.state.read(cx).focus_handle(cx).is_focused(window)
        {
            self.tree.clear_marks();
        }
    }
}
