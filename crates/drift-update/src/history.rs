//! The publisher writes a complete release directory before replacing the live pair.
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

use drift_core::v1::{ReleaseRecord, SignedRelease, UpdateManifest};
use drift_update::{Feed, INDEX, NOTES, SETUP, measure, signed_manifest, verify_signature};
use prost::Message;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const ARCHIVE: &str = "release.pb";

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("release metadata exceeds size limit".into());
    }
    Ok(bytes)
}

fn validate(
    record: &ReleaseRecord,
    release: &UpdateManifest,
    key: &[u8],
) -> Result<UpdateManifest> {
    let offer = signed_manifest(key, &record.signed_update)?;
    if !matches!(record.git_commit.len(), 40 | 64)
        || !record.git_commit.bytes().all(|b| b.is_ascii_hexdigit())
        || record.published_utc.len() != 20
        || !record.published_utc.ends_with('Z')
        || record.changes.trim().is_empty()
        || !super::matches_installer(&offer, release)
    {
        return Err("invalid release metadata or mismatched installer".into());
    }
    Ok(offer)
}

pub fn prepare(
    feed: &Feed,
    release: &UpdateManifest,
    git_commit: String,
    published_utc: String,
    changes: String,
) -> Result<()> {
    let record = ReleaseRecord {
        signed_update: read_limited(&feed.root.join(INDEX), 4096)?,
        git_commit,
        published_utc,
        changes,
    };
    validate(&record, release, &feed.public_key)?;
    fs::write(feed.root.join("record.pb"), record.encode_to_vec())?;
    Ok(())
}

pub fn verify(root: &Path, release: &UpdateManifest, key: &[u8]) -> Result<ReleaseRecord> {
    let data = read_limited(&root.join(ARCHIVE), 65536)?;
    let signed = SignedRelease::decode(data.as_slice())?;
    verify_signature(key, &signed.record, &signed.signature)?;
    let record = ReleaseRecord::decode(signed.record.as_slice())?;
    let offer = validate(&record, release, key)?;
    let feed = Feed {
        root: root.to_owned(),
        public_key: key.to_vec(),
    };
    feed.history(&offer)?;
    Ok(record)
}

pub fn compare_index(record: &ReleaseRecord, index: &Path) -> Result<()> {
    if record.signed_update != read_limited(index, 4096)? {
        return Err("archived update differs from latest.pb".into());
    }
    Ok(())
}

pub fn copy_installer(from: &Path, to: &Path, release: &UpdateManifest) -> Result<()> {
    let target = to.join(SETUP);
    fs::copy(from.join(SETUP), &target)?;
    if release.installer.as_ref() != Some(&measure(&mut File::open(target)?)?) {
        return Err("installer copy failed verification".into());
    }
    Ok(())
}

pub fn copy_notes(from: &Path, to: &Path, record: &ReleaseRecord, key: &[u8]) -> Result<()> {
    let offer = signed_manifest(key, &record.signed_update)?;
    if offer.previous_notes.is_some() {
        fs::copy(from.join(NOTES), to.join(NOTES))?;
        let feed = Feed {
            root: to.to_owned(),
            public_key: key.to_vec(),
        };
        feed.history(&offer)?;
    }
    Ok(())
}

pub fn archive(feed: &Feed, release: &UpdateManifest, destination: &Path) -> Result<()> {
    // The caller has validated the version with Feed::check before using it as a path.
    let parent = destination.join("releases");
    let final_dir = parent.join(&release.version);
    let signed = SignedRelease {
        record: read_limited(&feed.root.join("record.pb"), 65536)?,
        signature: read_limited(&feed.root.join("record.sig"), 64)?,
    };
    verify_signature(&feed.public_key, &signed.record, &signed.signature)?;
    let proposed = ReleaseRecord::decode(signed.record.as_slice())?;
    validate(&proposed, release, &feed.public_key)?;
    compare_index(&proposed, &feed.root.join(INDEX))?;
    if final_dir.try_exists()? {
        // A retry can reuse an intact record, but cannot rewrite even its timestamp.
        let saved = verify(&final_dir, release, &feed.public_key)?;
        if saved.signed_update != proposed.signed_update
            || saved.git_commit != proposed.git_commit
            || saved.changes != proposed.changes
            || release.installer.as_ref()
                != Some(&measure(&mut File::open(final_dir.join(SETUP))?)?)
        {
            return Err("version already archived with different content".into());
        }
        return Ok(());
    }
    fs::create_dir_all(&parent)?;
    let temp = tempfile::Builder::new()
        .prefix(".upload-")
        .tempdir_in(&parent)?;
    copy_installer(&feed.root, temp.path(), release)?;
    copy_notes(&feed.root, temp.path(), &proposed, &feed.public_key)?;
    fs::write(temp.path().join(ARCHIVE), signed.encode_to_vec())?;
    if verify(temp.path(), release, &feed.public_key)? != proposed {
        return Err("archived record differs from source".into());
    }
    fs::rename(temp.path(), final_dir)?;
    // The temporary name is no longer ours after the rename.
    let _ = temp.keep();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_core::v1::SignedUpdate;
    use drift_update::PACKAGE;
    use ring::{
        rand::SystemRandom,
        signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
    };

    #[test]
    fn archive_is_write_once_and_preserves_the_exact_signed_index() -> Result<()> {
        let rng = SystemRandom::new();
        let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(algorithm, pkcs8.as_ref(), &rng).unwrap();
        let sign = |bytes: &[u8]| key.sign(&rng, bytes).unwrap().as_ref().to_vec();
        let staging = tempfile::tempdir()?;
        let feed = Feed {
            root: staging.path().to_owned(),
            public_key: key.public_key().as_ref().to_vec(),
        };
        let setup = feed.root.join(SETUP);
        fs::write(&setup, b"first build")?;
        let release = UpdateManifest {
            format_version: 1,
            notes: vec![],
            previous_notes: None,
            package_id: PACKAGE.into(),
            version: "0.2.0".into(),
            installer: Some(measure(&mut File::open(&setup)?)?),
        };
        let mut publication = release.clone();
        publication.notes.push(drift_core::v1::ReleaseNotes {
            language: "ko".into(),
            features: vec!["첫 배포".into()],
            ..Default::default()
        });
        let (bytes, reference) = drift_update::encode_history(&drift_core::v1::NotesHistory {
            releases: vec![drift_core::v1::VersionNotes {
                version: "0.1.0".into(),
                notes: publication.notes.clone(),
            }],
        })?;
        fs::write(feed.root.join(NOTES), &bytes)?;
        publication.previous_notes = reference;
        let manifest = publication.encode_to_vec();
        let index = SignedUpdate {
            signature: sign(&manifest),
            manifest,
        }
        .encode_to_vec();
        fs::write(feed.root.join(INDEX), &index)?;
        let server = tempfile::tempdir()?;
        let saved = server.path().join("releases/0.2.0");
        let publish = |time: &str, notes: &str| -> Result<()> {
            prepare(&feed, &release, "a".repeat(40), time.into(), notes.into())?;
            fs::write(
                feed.root.join("record.sig"),
                sign(&fs::read(feed.root.join("record.pb"))?),
            )?;
            archive(&feed, &release, server.path())
        };
        let time = "2026-12-18T02:52:03Z";
        let notes = "첫 배포";
        publish(time, notes)?;
        let first = fs::read(saved.join(ARCHIVE))?;
        let record = verify(&saved, &release, &feed.public_key)?;
        assert_eq!(record.signed_update, index);
        assert_eq!(record.changes, notes);
        assert_eq!(fs::read(saved.join(NOTES))?, bytes);
        fs::write(saved.join(NOTES), b"wrong notes")?;
        assert!(verify(&saved, &release, &feed.public_key).is_err());
        fs::write(saved.join(NOTES), bytes)?;
        assert!(!server.path().join(INDEX).exists());
        publish("2026-12-19T00:00:00Z", notes)?;
        assert!(publish(time, "different notes").is_err());
        assert_eq!(fs::read(saved.join(ARCHIVE))?, first);

        fs::write(saved.join(SETUP), b"replacement")?;
        assert!(publish(time, notes).is_err());
        assert_eq!(fs::read(saved.join(SETUP))?, b"replacement");
        let mut tampered = first;
        *tampered.last_mut().unwrap() ^= 1;
        fs::write(saved.join(ARCHIVE), tampered)?;
        assert!(verify(&saved, &release, &feed.public_key).is_err());
        Ok(())
    }
}
