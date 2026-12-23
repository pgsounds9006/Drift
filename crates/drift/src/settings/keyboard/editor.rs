use super::{DEFAULT_MAP, Entries, compile};
use crate::{
    explorer::{Explorer, control_name},
    localization::{Locale, text},
    settings::config,
};
use drift_core::v1::{ActionError, ControlBinding, Keymap, control_binding::Command};
use gpui_kit::{
    AppContext, Context, Entity, Focusable, KeyDownEvent, Subscription, Window,
    component::input::{InputEvent, InputState},
};
use std::{collections::BTreeMap, rc::Rc};
use toml_edit::{Array, DocumentMut, Item, Table};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Slot(Command, Option<u32>);

impl Slot {
    pub(crate) fn of(binding: &ControlBinding) -> Self {
        Self(binding.command(), binding.position())
    }

    pub fn name(self) -> String {
        match self.1 {
            Some(index) if self.0 == Command::OpenCustomLocation => {
                format!("location_{}", index + 1)
            }
            Some(index) => format!("tab_{}", index + 1),
            None => self
                .0
                .as_str_name()
                .trim_start_matches("COMMAND_")
                .to_ascii_lowercase(),
        }
    }

    pub fn label(self, locale: Locale) -> String {
        let name = control_name(locale, self.0);
        match self.1 {
            Some(index) => format!("{name} {}", index + 1),
            None => name.to_owned(),
        }
    }

    pub fn groups(map: &Keymap) -> BTreeMap<Self, Vec<String>> {
        let mut rows = BTreeMap::<Self, Vec<String>>::new();
        for binding in &map.bindings {
            rows.entry(Self::of(binding))
                .or_default()
                .push(binding.chord());
        }
        rows
    }

    pub fn command(self) -> Command {
        self.0
    }

    pub fn numbered(self) -> bool {
        self.1.is_some()
    }

    pub fn number_range(map: &Keymap, command: Command, alt: bool) -> bool {
        (1..=9).all(|n| {
            map.lookup(&n.to_string(), !alt, alt, false)
                .is_some_and(|binding| Self::of(binding) == Self(command, Some(n - 1)))
        })
    }

    fn defaults(self) -> Vec<String> {
        DEFAULT_MAP
            .bindings
            .iter()
            .filter(|b| Self::of(b) == self)
            .map(ControlBinding::chord)
            .collect()
    }

    pub fn customized(self, keys: &[String]) -> bool {
        self.defaults() != keys
    }
}

pub(crate) struct Editor {
    pub input: Entity<InputState>,
    _subscription: Subscription,
    pub recording: Option<(Slot, usize)>,
    pub candidate: Option<(String, Keymap)>,
    pub problem: Option<(Slot, String)>,
    pub reset_all: bool,
}

impl Editor {
    pub fn cancel(&mut self) {
        self.recording = None;
        self.candidate = None;
        self.problem = None;
        self.reset_all = false;
    }
}

fn entries(map: &Keymap) -> Entries {
    Slot::groups(map)
        .into_iter()
        .map(|(slot, keys)| (slot.name(), keys))
        .collect()
}

fn number_keys(map: &Keymap, tabs_alt: bool, locale: Locale) -> Result<Keymap, String> {
    let mut all = Entries::new();
    for binding in &map.bindings {
        let slot = Slot::of(binding);
        let number = matches!(binding.key.as_bytes(), [b'1'..=b'9'])
            && !binding.shift
            && (binding.control.unwrap_or(true) != binding.alt);
        if number {
            if !slot.numbered() {
                let conflict = text::keyboard_conflict(locale, slot.label(locale));
                return Err(format!("{} · {conflict}", binding.chord()));
            }
        } else {
            // Preserve nonnumeric aliases from older per-position settings.
            all.entry(slot.name()).or_default().push(binding.chord());
        }
    }
    for (target, alt) in [
        (Command::ActivateTab, tabs_alt),
        (Command::OpenCustomLocation, !tabs_alt),
    ] {
        let prefix = if alt { "Alt" } else { "Ctrl" };
        for n in 1..=9 {
            all.entry(Slot(target, Some(n - 1)).name())
                .or_default()
                .insert(0, format!("{prefix}+{n}"));
        }
    }
    compile(all)
}

// Update only the edited commands. Removing the override restores inheritance
// from future bundled defaults. Preserve unknown sections and inline comments.
fn encode(source: Option<&[u8]>, before: &Keymap, next: &Keymap) -> Result<Vec<u8>, ActionError> {
    let invalid = ActionError::InvalidData;
    let mut doc = config::text(source.unwrap_or_default())?
        .parse::<DocumentMut>()
        .map_err(|_| invalid)?;
    let dest = doc
        .entry("keybindings")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or(invalid)?;
    let old = entries(before);
    for (slot, keys) in Slot::groups(next) {
        let name = slot.name();
        if old.get(&name) == Some(&keys) {
            continue;
        }
        if slot.0 == Command::Undo {
            dest.remove("undo_delete");
        }
        if !slot.customized(&keys) {
            dest.remove(&name);
        } else {
            let mut value = toml_edit::Value::Array(Array::from_iter(keys));
            if let Some(original) = dest.get_mut(&name).and_then(Item::as_value_mut) {
                *value.decor_mut() = original.decor().clone();
                *original = value;
            } else {
                dest.insert(&name, Item::Value(value));
            }
        }
    }
    let raw = doc.to_string();
    if super::bindings(&raw.parse().map_err(|_| invalid)?).as_ref() != Ok(next) {
        return Err(invalid);
    }
    Ok(raw.into_bytes())
}

impl Explorer {
    pub(crate) fn mount_keyboard(
        &mut self,
        visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keyboard = &mut self.settings.keyboard;
        if !visible {
            keyboard.editor = None;
        } else if keyboard.editor.is_none() {
            let label = self.locale.text(text::KEYBOARD_SEARCH);
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(label));
            crate::platform::redraw_on_change(&input, window, cx);
            let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(
                    event,
                    InputEvent::Focus | InputEvent::Change | InputEvent::Blur
                ) {
                    if matches!(event, InputEvent::Focus)
                        && let Some(editor) = &mut this.settings.keyboard.editor
                    {
                        editor.cancel();
                    }
                    cx.notify();
                }
            });
            keyboard.editor = Some(Editor {
                input,
                _subscription: subscription,
                recording: None,
                candidate: None,
                problem: None,
                reset_all: false,
            });
        }
    }

    pub(crate) fn begin_binding(
        &mut self,
        target: Option<(Slot, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.settings.keyboard.editor else {
            return;
        };
        editor.cancel();
        editor.recording = target;
        editor.reset_all = target.is_none();
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn cancel_binding(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.settings.keyboard.editor {
            editor.cancel();
            cx.notify();
        }
    }

    pub(crate) fn keyboard_editor_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = &self.settings.keyboard.editor else {
            return false;
        };
        let stroke = &event.keystroke;
        let plain = stroke.modifiers == Default::default();
        let escape = plain && stroke.key == "escape";
        let input = editor.input.read(cx);
        if input.focus_handle(cx).is_focused(window) {
            if escape && !input.is_composing() {
                self.focus.focus(window, cx);
                cx.stop_propagation();
            }
            return true;
        }
        if editor.recording.is_none() && !editor.reset_all {
            return false;
        }
        if !self.focus.is_focused(window) {
            self.cancel_binding(cx);
            return false;
        }
        cx.stop_propagation();
        window.prevent_default();
        if event.is_held {
            return true;
        }
        if escape {
            self.cancel_binding(cx);
        } else if plain && stroke.key == "enter" && (editor.candidate.is_some() || editor.reset_all)
        {
            self.apply_binding(cx);
        } else if let Some((slot, index)) = editor.recording {
            let m = stroke.modifiers;
            let binding = ControlBinding {
                key: stroke.key.clone(),
                control: Some(m.control),
                alt: m.alt,
                shift: m.shift,
                ..Default::default()
            };
            let mut list = Slot::groups(&self.settings.keyboard.map)
                .remove(&slot)
                .unwrap();
            let chord = binding.chord();
            if index == list.len() {
                list.push(chord.clone());
            } else {
                list[index] = chord.clone();
            }
            let next = self.changed_bindings(slot, list);
            let editor = self.settings.keyboard.editor.as_mut().unwrap();
            editor.candidate = None;
            editor.problem = None;
            match next {
                Ok(map) if !m.platform && !m.function => {
                    let label = Slot::groups(&map)[&slot][index].clone();
                    editor.candidate = Some((label, map));
                }
                result => {
                    let reason = result
                        .err()
                        .unwrap_or_else(|| self.locale.text(text::KEYBOARD_INVALID).to_owned());
                    editor.problem = Some((slot, format!("{chord} · {reason}")));
                }
            }
            cx.notify();
        }
        true
    }

    fn changed_bindings(&self, slot: Slot, keys: Vec<String>) -> Result<Keymap, String> {
        let mut all = entries(&self.settings.keyboard.map);
        all.insert(slot.name(), keys.clone());
        super::with_defaults(all).map_err(|_| {
            for key in &keys {
                if let Some(existing) = self
                    .settings
                    .keyboard
                    .map
                    .bindings
                    .iter()
                    .find(|b| b.chord().eq_ignore_ascii_case(key))
                {
                    let other = Slot::of(existing);
                    if other != slot
                        || keys.iter().filter(|k| k.eq_ignore_ascii_case(key)).count() > 1
                    {
                        return text::keyboard_conflict(self.locale, other.label(self.locale));
                    }
                }
            }
            self.locale.text(text::KEYBOARD_INVALID).to_owned()
        })
    }

    pub(crate) fn reset_or_remove_binding(
        &mut self,
        slot: Slot,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.cancel_binding(cx);
        let keys = if let Some(i) = index {
            let mut keys = Slot::groups(&self.settings.keyboard.map)
                .remove(&slot)
                .unwrap();
            keys.remove(i);
            keys
        } else {
            slot.defaults()
        };
        match self.changed_bindings(slot, keys) {
            Ok(map) => self.save_bindings(map, cx),
            Err(message) => {
                if let Some(editor) = &mut self.settings.keyboard.editor {
                    editor.problem = Some((slot, message));
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn set_number_keys(&mut self, command: Command, alt: bool, cx: &mut Context<Self>) {
        self.cancel_binding(cx);
        let tabs_alt = if command == Command::ActivateTab {
            alt
        } else {
            !alt
        };
        match number_keys(&self.settings.keyboard.map, tabs_alt, self.locale) {
            Ok(next) => self.save_bindings(next, cx),
            Err(message) => {
                if let Some(editor) = &mut self.settings.keyboard.editor {
                    editor.problem = Some((Slot(command, Some(0)), message));
                }
            }
        }
    }

    pub(crate) fn apply_binding(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.settings.keyboard.editor else {
            return;
        };
        let next = if editor.reset_all {
            DEFAULT_MAP.clone()
        } else if let Some((_, map)) = editor.candidate.take() {
            map
        } else {
            return;
        };
        self.cancel_binding(cx);
        self.save_bindings(next, cx);
    }

    fn save_bindings(&mut self, next: Keymap, cx: &mut Context<Self>) {
        let keyboard = &mut self.settings.keyboard;
        if keyboard.saving || *keyboard.map == next {
            return;
        }
        let Some(files) = &mut self.settings.files else {
            self.settings.warning = Some(text::KEYBOARD_FAILED);
            cx.notify();
            return;
        };
        let before = (*keyboard.map).clone();
        let save = next.clone();
        let Ok(reply) = files
            .config
            .patch(move |source| encode(source, &before, &save))
        else {
            self.settings.warning = Some(text::KEYBOARD_FAILED);
            cx.notify();
            return;
        };
        keyboard.saving = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let failure = reply
                .recv()
                .await
                .map_or(Some(ActionError::Interrupted), |reply| reply.failure());
            let _ = view.update(cx, |view, cx| {
                let keyboard = &mut view.settings.keyboard;
                keyboard.saving = false;
                view.settings.warning = match failure {
                    Some(ActionError::Conflict) => Some(text::SETTINGS_SAVE_CONFLICT),
                    Some(_) => Some(text::KEYBOARD_FAILED),
                    None => {
                        keyboard.map = Rc::new(next);
                        None
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }
}
