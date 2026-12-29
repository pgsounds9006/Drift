//! Optional presentation data, authenticated by the already verified offer.
use super::{Assets, Feed, invalid};
use drift_core::{
    update_version,
    v1::{NotesHistory, PreviousNotes, UpdateManifest, VersionNotes},
};
use prost::Message;
use ring::digest::{SHA256, digest};
use std::io::{self, Read};

pub const NOTES: &str = "notes.pb";
const LIMIT: usize = 1024 * 1024;

pub struct Changelog {
    pub latest: VersionNotes,
    pub earlier: Vec<VersionNotes>,
}

pub fn encode_history(history: &NotesHistory) -> io::Result<(Vec<u8>, Option<PreviousNotes>)> {
    let bytes = history.encode_to_vec();
    if bytes.len() > LIMIT {
        return Err(invalid());
    }
    let reference = history.releases.first().map(|first| PreviousNotes {
        newest_version: first.version.clone(),
        sha256: digest(&SHA256, &bytes).as_ref().to_vec(),
    });
    Ok((bytes, reference))
}

impl<R: Assets> Feed<R> {
    /// Publishing and archive verification require the complete asset.
    pub fn history(&self, offer: &UpdateManifest) -> io::Result<NotesHistory> {
        let Some(reference) = &offer.previous_notes else {
            return Ok(NotesHistory::default());
        };
        let mut bytes = Vec::new();
        self.root
            .open(NOTES)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > LIMIT || digest(&SHA256, &bytes).as_ref() != reference.sha256 {
            return Err(invalid());
        }
        let history = NotesHistory::decode(bytes.as_slice()).map_err(|_| invalid())?;
        if history.releases.first().map(|r| &r.version) != Some(&reference.newest_version) {
            return Err(invalid());
        }
        let mut upper = update_version(&offer.version).ok_or_else(invalid)?;
        for release in &history.releases {
            let version = update_version(&release.version).ok_or_else(invalid)?;
            if version >= upper || release.notes.is_empty() {
                return Err(invalid());
            }
            upper = version;
        }
        Ok(history)
    }

    /// Keep the current release visible even on older feeds or a failed notes read.
    pub fn changes_since(&self, installed: &str, offer: UpdateManifest) -> Changelog {
        let mut changes = Vec::new();
        if let Some(current) = update_version(installed)
            && let Some(previous) = &offer.previous_notes
            && update_version(&previous.newest_version).is_some_and(|v| v > current)
            && let Ok(history) = self.history(&offer)
        {
            changes = history.releases;
            changes.retain(|r| update_version(&r.version) > Some(current));
        }
        Changelog {
            latest: VersionNotes {
                version: offer.version,
                notes: offer.notes,
            },
            earlier: changes,
        }
    }
}
