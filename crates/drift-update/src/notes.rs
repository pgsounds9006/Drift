//! The publisher owns the bilingual source. Installed clients and archives
//! continue to use the original per-language protobuf, including older feeds.
use drift_core::v1::ReleaseNotes;
use serde::Deserialize;
use std::{collections::BTreeMap, error::Error};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const RESOURCE: &str = include_str!("../resources/release-notes.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    ko: String,
    en: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Groups {
    features: Vec<Change>,
    improvements: Vec<Change>,
    fixes: Vec<Change>,
}

impl Groups {
    fn localized(&self, version: &str) -> Result<Vec<ReleaseNotes>> {
        let mut ko = ReleaseNotes {
            language: "ko".into(),
            ..Default::default()
        };
        let mut en = ReleaseNotes {
            language: "en".into(),
            ..Default::default()
        };
        for (kind, changes, korean, english) in [
            (
                "features",
                &self.features,
                &mut ko.features,
                &mut en.features,
            ),
            (
                "improvements",
                &self.improvements,
                &mut ko.improvements,
                &mut en.improvements,
            ),
            ("fixes", &self.fixes, &mut ko.fixes, &mut en.fixes),
        ] {
            for (i, change) in changes.iter().enumerate() {
                if change.ko.trim().is_empty() || change.en.trim().is_empty() {
                    return Err(
                        format!("{version}.{kind}[{i}]: both ko and en are required").into(),
                    );
                }
                korean.push(change.ko.clone());
                english.push(change.en.clone());
            }
        }
        if ko.features.is_empty() && ko.improvements.is_empty() && ko.fixes.is_empty() {
            return Err(format!("empty release notes for {version}").into());
        }
        // Preserve the original wire order.
        Ok(vec![en, ko])
    }
}

fn select(source: &str, version: &str, preview: bool) -> Result<Vec<ReleaseNotes>> {
    let releases: BTreeMap<String, Groups> = toml::from_str(source)?;
    if let Some(draft) = releases.get("unreleased") {
        if preview {
            return draft.localized("unreleased");
        }
        return Err(format!("unreleased changes remain in release-notes.toml; finalize the notes for {version} before publishing").into());
    }
    releases
        .get(version)
        .ok_or_else(|| format!("missing release-notes.toml entry for {version}"))?
        .localized(version)
}

pub fn for_version(
    version: &str,
    preview: bool,
    source: Option<std::ffi::OsString>,
) -> Result<Vec<ReleaseNotes>> {
    if let Some(path) = source
        && std::fs::read_to_string(path)?.replace("\r\n", "\n") != RESOURCE.replace("\r\n", "\n")
    {
        return Err("release-notes.toml changed since build; rebuild drift-update".into());
    }
    select(RESOURCE, version, preview)
}

pub fn markdown(notes: &[ReleaseNotes]) -> String {
    let mut body = String::new();
    for note in notes.iter().rev() {
        let titles = if note.language == "ko" {
            ["새 기능", "개선", "버그 수정"]
        } else {
            ["New features", "Improvements", "Fixes"]
        };
        for (title, lines) in
            titles
                .into_iter()
                .zip([&note.features, &note.improvements, &note.fixes])
        {
            if !lines.is_empty() {
                body.push_str(&format!("### {title}\n\n"));
                for line in lines {
                    body.push_str(&format!("- {line}\n"));
                }
                body.push('\n');
            }
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_core::v1::{InstallerDigest, SignedUpdate, UpdateManifest};
    use prost::Message;

    #[test]
    fn publication_requires_an_exact_version_and_complete_translations() {
        let entry = r#"fixes = [{ ko = "수정", en = "Fix" }]"#;
        let published = format!("[\"1.2.3\"]\n{entry}");
        let notes = select(&published, "1.2.3", false).unwrap();
        assert_eq!(notes[0].fixes, ["Fix"]);
        assert_eq!(notes[1].fixes, ["수정"]);
        assert!(select(&published, "1.2.4", false).is_err());
        for bad in [
            "",
            "fixes = []",
            "fix = []",
            "fixes = [{ ko = '수정' }]",
            "fixes = [{ ko = ' ', en = 'Fix' }]",
        ] {
            assert!(select(&format!("[\"1.2.3\"]\n{bad}"), "1.2.3", false).is_err());
        }
        let pending = format!("{published}\n[unreleased]\n{entry}");
        assert!(select(&pending, "1.2.3", false).is_err());
        assert_eq!(select(&pending, "1.2.3", true).unwrap(), notes);
    }

    #[test]
    fn every_release_and_draft_fits_the_legacy_signed_index() {
        let releases: BTreeMap<String, Groups> = toml::from_str(RESOURCE).unwrap();
        let app: toml::Table = toml::from_str(include_str!("../../drift/Cargo.toml")).unwrap();
        let version = app["package"]["version"].as_str().unwrap();
        assert!(releases.contains_key(version) || releases.contains_key("unreleased"));
        for (key, groups) in releases {
            let manifest = UpdateManifest {
                format_version: 1,
                package_id: drift_update::PACKAGE.into(),
                version: if key == "unreleased" {
                    "65535.65535.65535".into()
                } else {
                    key.clone()
                },
                installer: Some(InstallerDigest {
                    size_bytes: u64::MAX,
                    sha256: vec![0; 32],
                }),
                notes: groups.localized(&key).unwrap(),
            };
            let index = SignedUpdate {
                manifest: manifest.encode_to_vec(),
                signature: vec![0; 64],
            };
            assert!(index.encoded_len() <= 4096, "oversized notes for {key}");
        }
    }
}
