//! Release tooling only. This binary is never installed.
mod history;
mod notes;

use std::{env, fs, path::PathBuf};

use drift_core::v1::{SignedUpdate, UpdateManifest};
use drift_update::{Feed, INDEX, PACKAGE, SETUP, measure};
use prost::Message;

// Rechecking an archive must work with the original signed notes, even
// after the publisher's local translation resources change.
fn matches_installer(signed: &UpdateManifest, installer: &UpdateManifest) -> bool {
    signed.format_version == installer.format_version
        && signed.version == installer.version
        && signed.package_id == installer.package_id
        && signed.installer == installer.installer
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mode = args.next().ok_or("missing command")?;
    let root = PathBuf::from(args.next().ok_or("expected release folder")?);
    if mode == "config" {
        let mut config = String::from("[general]\n");
        if let Some(value) = args.next() {
            let source = value.into_string().map_err(|_| "invalid update source")?;
            drift_update::Source::parse(&source)?;
            // The validated path excludes control characters and quotes.
            let path = source.replace('\\', "\\\\").replace('"', "\\\"");
            config.push_str(&format!("update_source = \"{path}\"\n"));
        }
        fs::write(root.join("config.toml"), config)?;
        return Ok(());
    }
    let version = args
        .next()
        .ok_or("expected application version")?
        .into_string()
        .map_err(|_| "invalid version")?;
    let manifest = root.join("manifest.pb");
    let mut release = UpdateManifest {
        format_version: 1,
        notes: Vec::new(),
        previous_notes: None,
        package_id: PACKAGE.into(),
        version,
        installer: Some(measure(&mut fs::File::open(root.join(SETUP))?)?),
    };
    if mode == "prepare" || mode == "prepare-test" {
        let (latest, earlier) =
            notes::for_version(&release.version, mode == "prepare-test", args.next())?;
        let (history, reference) = drift_update::encode_history(&earlier)?;
        release.notes = latest;
        release.previous_notes = reference;
        let bytes = release.encode_to_vec();
        // Reserve space for the envelope and fixed-size signature. Legacy
        // installations accept signed indices of at most 4096 bytes.
        if bytes.len() > 4027 {
            return Err("release notes exceed the update index size limit".into());
        }
        fs::write(root.join(drift_update::NOTES), history)?;
        fs::write(manifest, bytes)?;
        return Ok(());
    }
    let public_key = fs::read(args.next().ok_or("expected local public key")?)?;
    if mode == "inspect" || mode == "export" {
        let record = history::verify(&root, &release, &public_key)?;
        if mode == "export" {
            let output = PathBuf::from(args.next().ok_or("expected new output folder")?);
            fs::create_dir(&output)?;
            history::copy_installer(&root, &output, &release)?;
            history::copy_notes(&root, &output, &record, &public_key)?;
            fs::write(output.join(INDEX), &record.signed_update)?;
        } else if let Some(expected) = args.next() {
            history::compare_index(&record, &PathBuf::from(expected))?;
        }
        println!(
            "{}  {}  {}  {}",
            release.version, record.published_utc, record.git_commit, record.changes
        );
        return Ok(());
    }
    if mode == "seal" {
        let signed = SignedUpdate {
            manifest: fs::read(manifest)?,
            signature: fs::read(root.join("signature.bin"))?,
        };
        fs::write(root.join(INDEX), signed.encode_to_vec())?;
    } else if mode != "verify" && mode != "record" && mode != "archive" {
        return Err("unknown command".into());
    }
    let feed = Feed { root, public_key };
    let signed = feed.check("0.0.0")?.ok_or("missing signed release")?;
    if !matches_installer(&signed, &release) {
        return Err("release does not match installer".into());
    }
    feed.history(&signed)?;
    if mode == "seal" {
        // The public release body and internal history default to the same
        // verified content as the in-app update offer.
        fs::write(feed.root.join("notes.md"), notes::markdown(&signed.notes))?;
    }
    if mode == "record" {
        let mut text = || {
            args.next()
                .and_then(|s| s.into_string().ok())
                .ok_or("missing release metadata")
        };
        history::prepare(&feed, &release, text()?, text()?, text()?)?;
    } else if mode == "archive" {
        let destination = PathBuf::from(args.next().ok_or("expected feed directory")?);
        history::archive(&feed, &release, &destination)?;
    }
    println!("Verified {PACKAGE} installer and signed manifest");
    Ok(())
}
