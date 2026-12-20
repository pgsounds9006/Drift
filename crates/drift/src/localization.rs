//! Language files are loaded once from beside the executable.
mod validation;

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs, io,
    path::Path,
    sync::{Once, OnceLock},
};

use fluent_bundle::{FluentArgs, FluentValue};
use unic_langid::LanguageIdentifier;

use crate::platform::region;
use validation::{Bundle, Messages};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Locale(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message(usize);

impl Message {
    pub fn id(self) -> &'static str {
        STATIC_IDS[self.0]
    }
}

include!(concat!(env!("OUT_DIR"), "/locales.rs"));

static CATALOGS: OnceLock<Catalogs> = OnceLock::new();

pub fn load() -> io::Result<()> {
    let directory = std::env::current_exe()?.with_file_name("locales");
    let catalogs = Catalogs::load(&directory)?;
    let _ = CATALOGS.set(catalogs);
    Ok(())
}

fn catalogs() -> &'static Catalogs {
    #[cfg(test)]
    return CATALOGS.get_or_init(|| {
        Catalogs::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("locales"))
            .expect("valid test language files")
    });

    #[cfg(not(test))]
    CATALOGS.get().expect("language files loaded at startup")
}

struct Catalogs(Vec<Catalog>);

impl Catalogs {
    fn load(directory: &Path) -> io::Result<Self> {
        let expected: Messages<'_> = SCHEMA
            .iter()
            .map(|&(id, args)| (id, args.iter().copied().collect()))
            .collect();
        let english = Catalog::read("en".parse().unwrap(), &directory.join("en.ftl"), &expected)?;
        let mut translations = BTreeMap::new();
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ftl"))
            {
                continue;
            }
            let Some(tag) = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.parse::<LanguageIdentifier>().ok())
            else {
                continue;
            };
            let name = tag.to_string();
            if name == "en" || translations.contains_key(&name) {
                continue;
            }
            match Catalog::read(tag, &path, &expected) {
                Ok(catalog) => {
                    translations.insert(name, catalog);
                }
                Err(error) => eprintln!("Drift: {error}"),
            }
        }
        Ok(Self(
            std::iter::once(english)
                .chain(translations.into_values())
                .collect(),
        ))
    }

    fn exact(&self, tag: &str) -> Option<Locale> {
        self.0
            .iter()
            .position(|catalog| catalog.tag.eq_ignore_ascii_case(tag))
            .map(Locale)
    }
}

struct Catalog {
    tag: String,
    bundle: Bundle,
    labels: Box<[String]>,
}

impl Catalog {
    fn read(tag: LanguageIdentifier, path: &Path, expected: &Messages<'_>) -> io::Result<Self> {
        let source = fs::read_to_string(path).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        let invalid = |error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {error}", path.display()),
            )
        };
        let resource = validation::parse(source).map_err(invalid)?;
        let name = tag.to_string();
        let (mut bundle, labels) = validation::prepare(tag, resource, expected).map_err(invalid)?;
        bundle.set_formatter(Some(|value, _| match value {
            FluentValue::Number(number) => Some(region::number(
                &number.as_string(),
                number.options.use_grouping,
            )),
            _ => None,
        }));
        Ok(Self {
            tag: name,
            bundle,
            labels,
        })
    }

    fn format(&self, id: &str, args: &FluentArgs<'_>) -> Option<String> {
        let pattern = self.bundle.get_message(id)?.value()?;
        let mut errors = Vec::new();
        let result = self.bundle.format_pattern(pattern, Some(args), &mut errors);
        errors.is_empty().then(|| result.into_owned())
    }
}

impl Locale {
    pub fn english() -> Self {
        Self(0)
    }

    fn exact(tag: &str) -> Option<Self> {
        catalogs().exact(tag)
    }

    fn from_language_tag(mut tag: &str) -> Self {
        loop {
            if let Some(locale) = Self::exact(tag) {
                return locale;
            }
            let Some((parent, _)) = tag.rsplit_once('-') else {
                return Self::english();
            };
            tag = parent;
        }
    }

    pub fn from_preference(tag: &str) -> Self {
        if tag.is_empty() {
            return region::display_language()
                .as_deref()
                .map_or_else(Self::english, Self::from_language_tag);
        }
        Self::from_language_tag(tag)
    }

    pub fn all() -> impl Iterator<Item = Self> {
        (0..catalogs().0.len()).map(Self)
    }

    pub fn tag(self) -> &'static str {
        &catalogs().0[self.0].tag
    }

    pub fn text(self, message: Message) -> &'static str {
        &catalogs().0[self.0].labels[message.0]
    }

    pub fn text_id(self, id: &str) -> Option<&'static str> {
        STATIC_IDS
            .binary_search(&id)
            .ok()
            .map(|index| self.text(Message(index)))
    }

    pub fn activate_components(self) {
        static REGISTER: Once = Once::new();
        REGISTER.call_once(|| gpui_kit::component::_rust_i18n_extend(&ComponentLabels, "drift"));
        gpui_kit::component::set_locale(self.tag());
    }

    fn format(self, id: &str, args: &FluentArgs<'_>) -> String {
        let catalogs = catalogs();
        catalogs.0[self.0]
            .format(id, args)
            .or_else(|| catalogs.0[Self::english().0].format(id, args))
            .unwrap_or_else(|| id.to_owned())
    }
}

// Keep GPUI's native caption behavior and supply labels for its window controls.
struct ComponentLabels;

const COMPONENT_LABELS: [(&str, Message); 4] = [
    ("drift.TitleBar.minimize", text::WINDOW_MINIMIZE),
    ("drift.TitleBar.maximize", text::WINDOW_MAXIMIZE),
    ("drift.TitleBar.restore", text::WINDOW_RESTORE),
    ("drift.TitleBar.close", text::WINDOW_CLOSE),
];

impl rust_i18n::Backend for ComponentLabels {
    fn available_locales(&self) -> Vec<Cow<'_, str>> {
        Locale::all().map(|locale| locale.tag().into()).collect()
    }

    fn translate(&self, locale: &str, key: &str) -> Option<Cow<'_, str>> {
        let locale = Locale::exact(locale)?;
        let (_, message) = COMPONENT_LABELS.iter().find(|(id, _)| *id == key)?;
        Some(locale.text(*message).into())
    }

    fn messages_for_locale(&self, locale: &str) -> Option<Vec<(Cow<'_, str>, Cow<'_, str>)>> {
        let locale = Locale::exact(locale)?;
        Some(
            COMPONENT_LABELS
                .iter()
                .map(|&(key, msg)| (key.into(), locale.text(msg).into()))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_edited_and_new_translations_from_disk() {
        let directory = tempfile::tempdir().unwrap();
        let english =
            fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("locales/en.ftl"))
                .unwrap();
        let english_file = directory.path().join("en.ftl");
        fs::write(&english_file, &english).unwrap();
        let original = Catalogs::load(directory.path()).unwrap();

        fs::write(
            &english_file,
            format!(
                "\u{feff}{}",
                english.replace("tabs-new = New tab", "tabs-new = Edited tab")
            ),
        )
        .unwrap();
        fs::write(
            directory.path().join("de-DE.ftl"),
            english.replace("language-name = English", "language-name = Deutsch"),
        )
        .unwrap();
        fs::write(directory.path().join("fr.ftl"), "language-name = Français").unwrap();
        let changed = Catalogs::load(directory.path()).unwrap();

        assert_eq!(original.0[0].labels[text::TABS_NEW.0], "New tab");
        assert_eq!(changed.0[0].labels[text::TABS_NEW.0], "Edited tab");
        let de = changed.exact("de-DE").unwrap();
        assert_eq!(changed.0[de.0].labels[text::LANGUAGE_NAME.0], "Deutsch");
        assert!(changed.exact("fr").is_none());
    }
}
