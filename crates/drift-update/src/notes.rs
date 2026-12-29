//! The publisher owns the bilingual source. Installed clients and archives
//! continue to use the original per-language protobuf, including older feeds.
use drift_core::{
    update_version,
    v1::{NotesHistory, ReleaseNotes, VersionNotes},
};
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

fn select(source: &str, version: &str, preview: bool) -> Result<(Vec<ReleaseNotes>, NotesHistory)> {
    let mut releases: BTreeMap<String, Groups> = toml::from_str(source)?;
    let latest = update_version(version).ok_or("invalid release version")?;
    let draft = releases.remove("unreleased");
    if draft.is_some() && !preview {
        return Err(format!("unreleased changes remain in release-notes.toml; finalize the notes for {version} before publishing").into());
    }
    let notes = draft
        .or_else(|| releases.remove(version))
        .ok_or_else(|| format!("missing release-notes.toml entry for {version}"))?
        .localized(version)?;
    let mut earlier = BTreeMap::new();
    for (version, groups) in releases {
        let number =
            update_version(&version).ok_or_else(|| format!("invalid release version {version}"))?;
        if number < latest {
            earlier.insert(
                number,
                VersionNotes {
                    notes: groups.localized(&version)?,
                    version,
                },
            );
        }
    }
    Ok((
        notes,
        NotesHistory {
            releases: earlier.into_values().rev().collect(),
        },
    ))
}

pub fn for_version(
    version: &str,
    preview: bool,
    source: Option<std::ffi::OsString>,
) -> Result<(Vec<ReleaseNotes>, NotesHistory)> {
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
        let (notes, _) = select(&published, "1.2.3", false).unwrap();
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
        assert_eq!(select(&pending, "1.2.3", true).unwrap().0, notes);
    }

    #[test]
    fn skipped_versions_are_ordered_numerically_and_bound_to_the_offer() {
        use drift_update::{Feed, NOTES, encode_history};
        let source = ["1.9.0", "1.12.0", "1.8.0", "1.10.0", "1.11.0"]
            .map(|v| {
                format!(
                    r#"["{v}"]
fixes = [{{ ko = "수정 {v}", en = "Fix {v}" }}]"#
                )
            })
            .join("\n");
        let (notes, history) = select(&source, "1.11.0", false).unwrap();
        let (bytes, previous_notes) = encode_history(&history).unwrap();
        let offer = UpdateManifest {
            version: "1.11.0".into(),
            notes,
            previous_notes,
            ..Default::default()
        };
        let folder = tempfile::tempdir().unwrap();
        let feed = Feed {
            root: folder.path().to_owned(),
            public_key: vec![],
        };
        let file = feed.root.join(NOTES);
        std::fs::write(&file, &bytes).unwrap();
        let changes = feed.changes_since("1.8.0", offer.clone());
        assert_eq!(changes.latest.notes[1].fixes, ["수정 1.11.0"]);
        assert_eq!(
            changes
                .earlier
                .iter()
                .map(|r| r.version.as_str())
                .collect::<Vec<_>>(),
            ["1.10.0", "1.9.0"]
        );
        assert_eq!(changes.earlier[1].notes[0].fixes, ["Fix 1.9.0"]);
        assert!(
            feed.changes_since("1.10.0", offer.clone())
                .earlier
                .is_empty()
        );
        std::fs::write(&file, &bytes[1..]).unwrap();
        assert!(feed.history(&offer).is_err());
        let fallback = feed.changes_since("1.8.0", offer);
        assert!(fallback.earlier.is_empty());
        assert_eq!(fallback.latest.notes[1].fixes, ["수정 1.11.0"]);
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
                // Archived versions keep their original envelope. Reserve room
                // for the extra field on the build being prepared and the draft.
                previous_notes: (key == version || key == "unreleased").then(|| {
                    drift_core::v1::PreviousNotes {
                        newest_version: "65535.65535.65534".into(),
                        sha256: vec![0; 32],
                    }
                }),
            };
            let index = SignedUpdate {
                manifest: manifest.encode_to_vec(),
                signature: vec![0; 64],
            };
            assert!(index.encoded_len() <= 4096, "oversized notes for {key}");
        }
    }
}
