//! Portable settings. Only keys changed in the UI are patched into the original
//! document. The store compares its snapshot under lock before replacing it.
use super::keyboard;
use crate::storage::Store;
use drift_core::v1::{
    ActionError, Keymap, Preferences, ProfileState,
    preferences::{ColorMode, TabBackdrop},
};
use prost::Message;
use std::path::Path;
use toml::{Table, Value};
use toml_edit::{DocumentMut, Item};

pub(super) const FILE: &str = "config.toml";
const BAD: ActionError = ActionError::InvalidData;

pub(super) fn defaults() -> Preferences {
    Preferences {
        tab_backdrop: TabBackdrop::Mica.into(),
        ..Preferences::default()
    }
}

fn text(bytes: &[u8]) -> Result<&str, ActionError> {
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| BAD)?
        .trim_start_matches('\u{feff}'))
}

fn table(raw: &str) -> Result<Table, ActionError> {
    toml::from_str(raw).map_err(|_| BAD)
}

pub(super) fn source(bytes: &[u8]) -> Result<Option<drift_update::Source>, ActionError> {
    let doc = table(text(bytes)?)?;
    preferences(&doc)?
        .update_source
        .as_deref()
        .map(drift_update::Source::parse)
        .transpose()
        .map_err(|_| BAD)
}

fn preferences(doc: &Table) -> Result<Preferences, ActionError> {
    let mut prefs = defaults();
    let empty = Table::new();
    let group = |key: &str| match doc.get(key) {
        Some(v) => v.as_table().ok_or(BAD),
        None => Ok(&empty),
    };
    let general = group("general")?;
    let appearance = group("appearance")?;
    let tabs = group("tabs")?;
    macro_rules! read {
        ($section:ident, $key:literal, $field:ident) => {
            if let Some(value) = $section.get($key) {
                prefs.$field = value.clone().try_into().map_err(|_| BAD)?;
            }
        };
    }
    read!(general, "language", ui_language);
    read!(general, "folders_first", folders_first);
    read!(general, "hide_tree_paths", hide_tree_paths);
    read!(appearance, "ui_scale", ui_scale);
    if prefs.ui_scale.is_some_and(|v| !super::SCALES.contains(&v)) {
        return Err(BAD);
    }
    read!(general, "pin_in_system_favorites", pin_in_system_favorites);
    read!(general, "skip_import_demo", skip_import_demo);
    if let Some(source) = general.get("update_source") {
        let s = source.as_str().ok_or(BAD)?.trim();
        if !s.is_empty() {
            drift_update::Source::parse(s).map_err(|_| BAD)?;
            prefs.update_source = Some(s.to_owned());
        }
    }
    read!(tabs, "always_show_numbers", always_show_tab_numbers);
    read!(tabs, "always_show_close_buttons", always_show_close_buttons);
    if let Some(mode) = appearance.get("color_mode") {
        prefs.color_mode = match mode.as_str().ok_or(BAD)? {
            "system" => ColorMode::System,
            "light" => ColorMode::Light,
            "dark" => ColorMode::Dark,
            _ => return Err(BAD),
        }
        .into();
    }
    if let Some(backdrop) = appearance.get("tab_backdrop") {
        prefs.tab_backdrop = match backdrop.as_str().ok_or(BAD)? {
            "solid" => TabBackdrop::Solid,
            "acrylic" => TabBackdrop::Acrylic,
            "mica" => TabBackdrop::Mica,
            "mica_alt" => TabBackdrop::MicaAlt,
            _ => return Err(BAD),
        }
        .into();
    }
    if let Some(n) = appearance.get("acrylic_strength") {
        prefs.acrylic_strength = Some(
            n.as_integer()
                .filter(|n| (0..=100).contains(n))
                .ok_or(BAD)? as u32,
        );
    }
    if let Some(color) = appearance.get("accent_color") {
        let hex = color
            .as_str()
            .and_then(|s| s.strip_prefix('#'))
            .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or(BAD)?;
        prefs.accent_color = Some(u32::from_str_radix(hex, 16).map_err(|_| BAD)?);
    }
    read!(doc, "design", design);
    read!(doc, "file_columns", file_columns);
    Ok(prefs)
}

fn fields(p: &Preferences) -> Result<Table, ActionError> {
    let mut sections = Table::new();
    let mut general = Table::new();
    general.insert("hide_tree_paths".into(), p.hide_tree_paths.into());
    general.insert("language".into(), p.ui_language.as_str().into());
    general.insert("folders_first".into(), p.folders_first.into());
    general.insert(
        "pin_in_system_favorites".into(),
        p.pin_in_system_favorites.into(),
    );
    general.insert("skip_import_demo".into(), p.skip_import_demo.into());
    if let Some(source) = &p.update_source {
        general.insert("update_source".into(), source.as_str().into());
    }
    sections.insert("general".into(), Value::Table(general));
    let mut appearance = Table::new();
    if let Some(scale) = p.ui_scale {
        appearance.insert("ui_scale".into(), (scale as i64).into());
    }
    let mode = p
        .color_mode()
        .as_str_name()
        .trim_start_matches("COLOR_MODE_")
        .to_ascii_lowercase();
    let backdrop = p
        .tab_backdrop()
        .as_str_name()
        .trim_start_matches("TAB_BACKDROP_")
        .to_ascii_lowercase();
    appearance.insert("color_mode".into(), mode.into());
    appearance.insert("tab_backdrop".into(), backdrop.into());
    if let Some(n) = p.acrylic_strength {
        appearance.insert("acrylic_strength".into(), (n as i64).into());
    }
    if let Some(rgb) = p.accent_color {
        appearance.insert("accent_color".into(), format!("#{rgb:06X}").into());
    }
    sections.insert("appearance".into(), Value::Table(appearance));
    let mut tabs = Table::new();
    tabs.insert(
        "always_show_numbers".into(),
        p.always_show_tab_numbers.into(),
    );
    tabs.insert(
        "always_show_close_buttons".into(),
        p.always_show_close_buttons.into(),
    );
    sections.insert("tabs".into(), Value::Table(tabs));
    sections.insert(
        "design".into(),
        Value::try_from(p.design.unwrap_or_default()).map_err(|_| BAD)?,
    );
    sections.insert(
        "file_columns".into(),
        Value::try_from(p.file_columns.unwrap_or_default()).map_err(|_| BAD)?,
    );
    Ok(sections)
}

fn patch(
    raw: &str,
    before: &Preferences,
    after: &Preferences,
    fill: bool,
) -> Result<Vec<u8>, ActionError> {
    let mut doc = raw.parse::<DocumentMut>().map_err(|_| BAD)?;
    let old = fields(before)?;
    for (section, next) in fields(after)? {
        let previous = old[&section].as_table().ok_or(BAD)?;
        let next = next.as_table().ok_or(BAD)?;
        if previous == next {
            continue;
        }
        let dest = doc
            .entry(&section)
            .or_insert(Item::Table(toml_edit::Table::new()))
            .as_table_like_mut()
            .ok_or(BAD)?;
        for key in previous.keys().filter(|k| !next.contains_key(*k)) {
            dest.remove(key);
        }
        for (key, val) in next {
            if previous.get(key) == Some(val) || (fill && dest.contains_key(key)) {
                continue;
            }
            let mut value = match val {
                Value::String(v) => toml_edit::Value::from(v.as_str()),
                Value::Boolean(v) => (*v).into(),
                Value::Integer(v) => (*v).into(),
                _ => return Err(BAD),
            };
            if let Some(original) = dest.get_mut(key).and_then(Item::as_value_mut) {
                *value.decor_mut() = original.decor().clone();
                *original = value;
            } else {
                dest.insert(key, Item::Value(value));
            }
        }
    }
    Ok(doc.to_string().into_bytes())
}

pub(super) fn encode(p: &Preferences, source: Option<&[u8]>) -> Result<Vec<u8>, ActionError> {
    let raw = text(source.unwrap_or_default())?;
    patch(raw, &preferences(&table(raw)?)?, p, false)
}

pub(super) struct Files {
    pub config: Store<Preferences>,
    pub state: Store<ProfileState>,
}

pub(super) struct Loaded {
    pub values: Preferences,
    pub keys: Keymap,
    pub files: Files,
}

fn legacy(path: &Path) -> Result<Option<Vec<u8>>, ActionError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(ActionError::Io),
    }
}

pub(super) fn load(path: &Path, seed: Option<String>) -> Result<Loaded, String> {
    let load = || -> Result<_, ActionError> {
        let mut config = Store::<Preferences>::new(path.to_owned());
        let mut state = config.sibling::<ProfileState>("state.pb");
        let mut profile = state.read(|_| true)?;
        let snapshot = config.snapshot()?.map(<[u8]>::to_owned);
        let raw = text(snapshot.as_deref().unwrap_or_default())?;
        let mut contents = raw.to_string();
        let mut migrate = false;
        if !profile.config_migrated {
            let old = legacy(&path.with_file_name("preferences.pb"))?;
            let keys = legacy(&path.with_file_name("keybindings.toml"))?;
            if old.is_some() || keys.is_some() || seed.is_some() {
                let mut prefs = match old {
                    Some(bytes) => Preferences::decode(&*bytes).map_err(|_| BAD)?,
                    None => defaults(),
                };
                if ColorMode::try_from(prefs.color_mode).is_err()
                    || TabBackdrop::try_from(prefs.tab_backdrop).is_err()
                    || prefs.acrylic_strength.is_some_and(|n| n > 100)
                    || prefs.accent_color.is_some_and(|n| n > 0xffffff)
                {
                    return Err(BAD);
                }
                profile.favorites_import_accepted = prefs.favorites_import_accepted;
                prefs.update_source = seed;
                contents =
                    String::from_utf8(patch(raw, &defaults(), &prefs, true)?).map_err(|_| BAD)?;
                if let Some(keys) = keys
                    && !table(raw)?.contains_key("keybindings")
                {
                    contents.push_str("\n[keybindings]\n");
                    contents.push_str(text(&keys)?);
                }
                migrate = true;
            }
        }
        Ok((config, state, profile, contents, migrate, snapshot))
    };
    let (mut config, mut state, mut profile, raw, migrate, mut snapshot) =
        load().map_err(|e| format!("{e:?}"))?;
    let doc = toml::from_str::<Table>(&raw).map_err(|e| e.to_string())?;
    let keys = keyboard::bindings(&doc)?;
    let mut values = preferences(&doc).map_err(|_| "config.toml".to_string())?;
    values.favorites_import_accepted = profile.favorites_import_accepted;
    if migrate {
        crate::storage::write(path, &mut snapshot, raw.as_bytes().to_vec())
            .map_err(|e| format!("{e:?}"))?;
        if config.snapshot().map_err(|e| format!("{e:?}"))? != Some(raw.as_bytes()) {
            return Err("config.toml changed".into());
        }
        profile.config_migrated = true;
        let reply = state.save(profile).map_err(|e| format!("{e:?}"))?;
        if reply
            .recv_blocking()
            .unwrap_or_default()
            .failure()
            .is_some()
        {
            return Err("state.pb".into());
        }
    }
    Ok(Loaded {
        values,
        keys,
        files: Files { config, state },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_core::v1::preferences::{Design, FileColumns};

    #[test]
    fn migrate_once_then_preserve_user_layout_and_detect_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let original = Preferences {
            ui_language: "ko-KR".into(),
            acrylic_strength: Some(0),
            accent_color: Some(0x010203),
            design: Some(Design {
                row_gap: Some(0),
                ..Default::default()
            }),
            file_columns: Some(FileColumns {
                hide_size: true,
                ..Default::default()
            }),
            favorites_import_accepted: Some(false),
            ..Default::default()
        };
        std::fs::write(
            path.with_file_name("preferences.pb"),
            original.encode_to_vec(),
        )
        .unwrap();
        std::fs::write(
            path.with_file_name("keybindings.toml"),
            "copy = ['Ctrl+K']\n",
        )
        .unwrap();
        let seed = r#" # user notes
[general]
update_source = '\\server\share\Drift'
folders_first = false # order
[other]
feature = 1
"#;
        std::fs::write(&path, seed).unwrap();
        let mut loaded = load(&path, Some(r"\\old\share".into())).unwrap();
        let mut expected = original;
        expected.update_source = Some(r"\\server\share\Drift".into());
        assert_eq!(loaded.values, expected);
        expected.folders_first = true;
        let save = |file: &mut Store<Preferences>| {
            file.save_with(expected.clone(), encode)
                .unwrap()
                .recv_blocking()
                .unwrap()
                .failure()
        };
        assert_eq!(save(&mut loaded.files.config), None);
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(updated.contains("folders_first = true # order"));
        assert!(updated.contains("feature = 1"));
        assert!(updated.contains("copy = ['Ctrl+K']"));
        assert!(!updated.contains("favorites_import_accepted"));
        std::fs::write(&path, "[general\n").unwrap();
        assert_eq!(save(&mut loaded.files.config), Some(ActionError::Conflict));
        assert!(load(&path, None).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[general\n");
        std::fs::write(&path, "[general]\n").unwrap();
        let reset = load(&path, Some(r"\\old\share".into())).unwrap();
        assert_eq!(reset.values.update_source, None);
        assert_eq!(reset.values.design, None);
        assert_eq!(reset.values.favorites_import_accepted, Some(false));
    }
}
