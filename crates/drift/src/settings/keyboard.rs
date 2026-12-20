//! Read the bundled map and merge per-command overrides once, never during input.
use drift_core::v1::{ControlBinding, Keymap, control_binding::Command};
use gpui_kit::{Keystroke, OperatingSystem};
use std::{collections::BTreeMap, path::PathBuf, rc::Rc, sync::LazyLock};

const DEFAULTS: &str = include_str!("../../resources/keybindings.toml");
type Entries = BTreeMap<String, Vec<String>>;

static DEFAULT_MAP: LazyLock<Keymap> =
    LazyLock::new(|| bindings(&toml::Table::new()).expect("bundled keyboard shortcuts"));

pub(crate) struct Keyboard {
    pub map: Rc<Keymap>,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            map: Rc::new(DEFAULT_MAP.clone()),
            path: None,
            error: None,
        }
    }
}

impl Keyboard {
    pub fn edit(&mut self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = crate::platform::edit_keybindings(path) {
            self.error = Some(error.to_string());
        }
    }

    pub fn chord(&self, command: Command) -> String {
        self.map
            .primary(command)
            .map(ControlBinding::chord)
            .unwrap_or_default()
    }
}

pub(super) fn template() -> String {
    let mut example = String::from("[general]\n# folders_first = true\n\n[keybindings]\n");
    for line in DEFAULTS.lines() {
        if !line.starts_with('#') {
            example.push_str("# ");
        }
        example.push_str(line);
        example.push('\n');
    }
    example
}

pub(super) fn bindings(doc: &toml::Table) -> Result<Keymap, String> {
    let mut entries = toml::from_str::<Entries>(DEFAULTS).map_err(|e| e.to_string())?;
    let overrides: Entries = doc
        .get("keybindings")
        .cloned()
        .map(toml::Value::try_into)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    for (name, keys) in overrides {
        let slot = entries.get_mut(&name).ok_or_else(|| name.clone())?;
        *slot = keys;
    }
    let mut map = Keymap::default();
    for (name, keys) in entries {
        let (command, tab_index) = if let Some(number) = name.strip_prefix("tab_") {
            let index = number
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=9).contains(n))
                .ok_or_else(|| name.clone())?;
            (Command::ActivateTab, Some(index - 1))
        } else {
            let command = Command::from_str_name(&format!("COMMAND_{}", name.to_ascii_uppercase()))
                .ok_or_else(|| name.clone())?;
            (command, None)
        };
        if keys.is_empty() {
            return Err(name);
        }
        for chord in keys {
            let invalid = || format!("{name} = {chord}");
            let spec = chord.to_ascii_lowercase().replace('+', "-");
            let stroke =
                Keystroke::parse_with_os(&spec, OperatingSystem::Unknown).map_err(|_| invalid())?;
            let m = stroke.modifiers;
            let key = stroke.key.as_str();
            let modifier_count = usize::from(m.control) + usize::from(m.alt) + usize::from(m.shift);
            let modified = m.control || m.alt;
            let valid = match key {
                "insert" | "delete" => true,
                "left" | "right" | "up" | "down" | "home" | "end" | "enter" | "space" => modified,
                _ if key.len() == 1 => modified && key.as_bytes()[0].is_ascii_graphic(),
                _ => key
                    .strip_prefix('f')
                    .and_then(|n| n.parse::<u8>().ok())
                    .is_some_and(|n| (1..=24).contains(&n) && key == format!("f{n}")),
            };
            if !valid
                || m.platform
                || m.function
                || stroke.key_char.is_some()
                || chord.matches('+').count() != modifier_count
                || map.lookup(key, m.control, m.alt, m.shift).is_some()
                || (m.alt && key == "f4")
                || (m.control && m.alt && key == "delete")
            {
                return Err(invalid());
            }
            let mut key = key.to_owned();
            key[..1].make_ascii_uppercase();
            map.bindings.push(ControlBinding {
                command: command.into(),
                key,
                tab_index,
                control: Some(m.control),
                alt: m.alt,
                shift: m.shift,
            });
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn aliases_round_trip_and_invalid_overrides_are_rejected() {
        assert_eq!(
            bindings(&template().parse().unwrap()).unwrap(),
            *DEFAULT_MAP
        );
        let parse = |input: &str| bindings(&format!("[keybindings]\n{input}").parse().unwrap());
        let map = parse(r#"copy = ["Ctrl+K", "Ctrl+Insert"]"#).unwrap();
        let decoded = Keymap::decode(map.encode_to_vec().as_slice()).unwrap();
        for binding in &decoded.bindings {
            assert_eq!(
                decoded.lookup(
                    &binding.key,
                    binding.control.unwrap(),
                    binding.alt,
                    binding.shift
                ),
                Some(binding)
            );
        }
        for invalid in [
            r#"copy = ["ctrl+x"]"#,
            r#"copy = ["Crtl+K"]"#,
            r#"copy = []"#,
            r#"typo = ["F6"]"#,
            r#"delete = ["a"]"#,
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }
}
