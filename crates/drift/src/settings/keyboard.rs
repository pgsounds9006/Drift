//! Only validated maps reach application dispatch and hints.
mod editor;
use drift_core::v1::{
    ActivationKey, ControlBinding, Keymap,
    control_binding::{Command, Target},
};
pub(crate) use editor::{Editor, Slot};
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
    pub editor: Option<Editor>,
    pub saving: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            map: Rc::new(DEFAULT_MAP.clone()),
            path: None,
            error: None,
            editor: None,
            saving: false,
        }
    }
}

impl Keyboard {
    pub(crate) fn activation(&self) -> Option<&ActivationKey> {
        self.map
            .activation
            .as_ref()
            .filter(|_| self.error.is_none())
    }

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
    let mut overrides: Entries = doc
        .get("keybindings")
        .cloned()
        .map(toml::Value::try_into)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    // The original Ctrl+Z binding only supported delete.
    if let Some(keys) = overrides.remove("undo_delete") {
        overrides.entry("undo".into()).or_insert(keys);
    }
    with_defaults(overrides)
}

fn with_defaults(overrides: Entries) -> Result<Keymap, String> {
    let mut entries = toml::from_str::<Entries>(DEFAULTS).map_err(|e| e.to_string())?;
    // Older profiles could already use Alt+1..9 or Ctrl+D. Only inherit these
    // new shortcuts when free. Two explicit assignments still conflict.
    let assigned = |key: &str| {
        overrides
            .values()
            .flatten()
            .any(|k| k.eq_ignore_ascii_case(key))
    };
    entries.retain(|name, keys| {
        !name.starts_with("location_") || overrides.contains_key(name) || !assigned(&keys[0])
    });
    if let Some(delete) = entries.get_mut("delete") {
        delete.retain(|key| key != "Ctrl+D" || !assigned(key));
    }
    for (name, keys) in overrides {
        let slot = entries.get_mut(&name).ok_or_else(|| name.clone())?;
        *slot = keys;
    }
    compile(entries)
}

const LAUNCH: &str = "launch";

fn activation(keys: &[String]) -> Result<Option<ActivationKey>, String> {
    let [chord] = keys else {
        return if keys.is_empty() {
            Ok(None)
        } else {
            Err(LAUNCH.into())
        };
    };
    let invalid = || format!("{LAUNCH} = {chord}");
    let spec = chord.to_ascii_lowercase().replace('+', "-");
    let stroke =
        Keystroke::parse_with_os(&spec, OperatingSystem::Unknown).map_err(|_| invalid())?;
    let m = stroke.modifiers;
    let extras = usize::from(m.control) + usize::from(m.alt) + usize::from(m.shift);
    if !m.platform
        || m.function
        || extras == 0
        || chord.matches('+').count() != extras + 1
        || !matches!(stroke.key.as_bytes(), [k] if k.is_ascii_alphanumeric())
    {
        return Err(invalid());
    }
    Ok(Some(ActivationKey {
        key: stroke.key.to_ascii_uppercase(),
        control: m.control,
        alt: m.alt,
        shift: m.shift,
    }))
}

fn activation_chord(binding: &ActivationKey) -> String {
    let modifiers = ControlBinding {
        key: binding.key.clone(),
        control: Some(binding.control),
        alt: binding.alt,
        shift: binding.shift,
        ..Default::default()
    };
    format!(
        "{}+{}",
        crate::platform::launch::SYSTEM_KEY,
        modifiers.chord()
    )
}

// A login launch can run without ever constructing an Explorer or migrating
// its settings. Read only the keyboard map and fail closed on unreadable data.
pub(crate) fn background_activation() -> Option<ActivationKey> {
    let file = crate::shortcuts::Store::user_file()?.with_file_name(super::config::FILE);
    activation_from_file(&file)
}

fn activation_from_file(file: &std::path::Path) -> Option<ActivationKey> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return DEFAULT_MAP.activation.clone();
        }
        Err(_) => return None,
    };
    let doc = super::config::text(&bytes).ok()?.parse().ok()?;
    bindings(&doc).ok()?.activation
}

fn compile(entries: Entries) -> Result<Keymap, String> {
    let mut map = Keymap::default();
    for (name, keys) in entries {
        if name == LAUNCH {
            map.activation = activation(&keys)?;
            continue;
        }
        let index = |number: &str| {
            number
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=9).contains(n))
                .map(|n| n - 1)
                .ok_or_else(|| name.clone())
        };
        let (command, target) = match name.split_once('_') {
            Some(("tab", n)) => (Command::ActivateTab, Some(Target::TabIndex(index(n)?))),
            Some(("location", n)) => (
                Command::OpenCustomLocation,
                Some(Target::LocationIndex(index(n)?)),
            ),
            _ => {
                let command =
                    Command::from_str_name(&format!("COMMAND_{}", name.to_ascii_uppercase()))
                        .ok_or_else(|| name.clone())?;
                (command, None)
            }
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
                "insert" | "delete" | "backspace" => true,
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
                target,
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
    fn numbered_commands_retain_v1_targets_and_reject_crossed_bindings() {
        // A Ctrl+1 tab binding from before the optional modifiers and locations.
        let old = ControlBinding::decode(&b"\x08\x04\x12\x011\x18\x00"[..]).unwrap();
        assert_eq!(old.target, Some(Target::TabIndex(0)));
        assert_eq!(old.chord(), "Ctrl+1");
        let mut map = Keymap {
            bindings: vec![old],
            ..Default::default()
        };
        for target in [None, Some(Target::LocationIndex(0))] {
            map.bindings[0].target = target;
            assert!(map.lookup("1", true, false, false).is_none());
            assert!(map.primary(Command::ActivateTab).is_none());
            assert!(
                map.position_badge(Command::ActivateTab, 0, true, false)
                    .is_none()
            );
        }
    }

    #[test]
    fn a_windowless_launch_uses_the_same_binding_and_respects_explicit_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let read = || activation_from_file(&path).as_ref().map(activation_chord);
        assert_eq!(read().as_deref(), Some("Win+Alt+E"));
        for (entry, expected) in [
            ("['Win+Shift+E']", Some("Win+Shift+E")),
            ("[]", None),
            ("['Win+E']", None),
            ("['Win+Shift+E', 'Win+Alt+E']", None),
            ("[", None),
        ] {
            std::fs::write(&path, format!("[keybindings]\nlaunch = {entry}")).unwrap();
            assert_eq!(read().as_deref(), expected, "{entry}");
        }
    }

    fn parse(input: &str) -> Result<Keymap, String> {
        bindings(&format!("[keybindings]\n{input}").parse().unwrap())
    }

    #[test]
    fn delete_alias_yields_to_existing_bindings_without_hiding_explicit_conflicts() {
        let map = parse("new_tab = ['ctrl+d']").unwrap();
        assert_eq!(
            map.lookup("d", true, false, false).unwrap().command(),
            Command::NewTab
        );
        assert_eq!(map.primary(Command::Delete).unwrap().chord(), "Delete");
        let map = parse("delete = ['Delete']").unwrap();
        assert!(map.lookup("d", true, false, false).is_none());
        assert!(parse("new_tab = ['Ctrl+D']\ndelete = ['Delete', 'Ctrl+D']").is_err());
    }

    #[test]
    fn aliases_round_trip_and_invalid_overrides_are_rejected() {
        assert_eq!(
            bindings(&template().parse().unwrap()).unwrap(),
            *DEFAULT_MAP
        );
        assert_eq!(
            parse(r#"undo_delete = ["Ctrl+K"]"#),
            parse(r#"undo = ["Ctrl+K"]"#)
        );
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
        let legacy = parse(r#"new_tab = ["alt+1"]"#).unwrap();
        assert_eq!(
            legacy.lookup("1", false, true, false).unwrap().command(),
            Command::NewTab
        );
        assert_eq!(
            legacy.lookup("2", false, true, false).unwrap().target,
            Some(Target::LocationIndex(1))
        );
        assert!(parse("new_tab = ['Alt+1']\nshortcut_1 = ['Alt+1']").is_err());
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
