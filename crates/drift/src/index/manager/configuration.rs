//! Only the owner reads and upgrades the machine-local registration file.
//! Keep the original for recovery. A staged configuration is the migration
//! marker, so a crash at either rename cannot silently broaden collection.
use super::{
    Location, Problem,
    catalog::{contains, path},
};
use crate::storage;
use drift_core::v1::{
    IndexConfiguration, IndexProfile, IndexRefreshPolicy, IndexRules,
    index_profile::location::Schedule as Legacy, index_refresh_policy::Schedule,
};
use drift_index::NameFilter;
use prost::Message;
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

pub(super) const CURRENT: &str = "configuration.pb";
const STAGED: &str = "configuration.pending";
const BACKUP: &str = "locations.backup.pb";
const LEGACY: &str = "locations.pb";
const FORMAT: u32 = 1;

pub(super) fn empty() -> IndexConfiguration {
    IndexConfiguration {
        format_version: FORMAT,
        ..Default::default()
    }
}

pub(super) fn automatic() -> IndexRefreshPolicy {
    IndexRefreshPolicy {
        watch_changes: true,
        schedule: Some(Schedule::IntervalMinutes(1440)),
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, Problem> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn upgrade(bytes: &[u8]) -> Result<IndexConfiguration, Problem> {
    let old = IndexProfile::decode(bytes).map_err(|_| Problem::Storage)?;
    let mut next = IndexConfiguration {
        format_version: FORMAT,
        revision: 1,
        paused: old.paused,
        storage: old.storage,
        ..Default::default()
    };
    for loc in old.locations {
        let refresh = match Legacy::try_from(loc.schedule).map_err(|_| Problem::Storage)? {
            Legacy::Automatic => automatic(),
            Legacy::Hourly => IndexRefreshPolicy {
                watch_changes: false,
                schedule: Some(Schedule::IntervalMinutes(60)),
            },
            Legacy::Manual => IndexRefreshPolicy {
                watch_changes: false,
                schedule: Some(Schedule::NoSchedule(Default::default())),
            },
        };
        next.registrations.push(Location {
            id: loc.id,
            root: loc.root,
            root_identity: loc.root_identity,
            enabled: !loc.disabled,
            recursive: true,
            retain_when_disconnected: true,
            refresh: Some(refresh),
            excluded: loc.excluded,
            ..Default::default()
        });
    }
    Ok(next)
}

pub(super) fn exists(base: &Path) -> bool {
    [CURRENT, STAGED, LEGACY, BACKUP]
        .iter()
        .any(|name| base.join(name).try_exists().unwrap_or(true))
}

pub(super) fn load(base: &Path) -> Result<(IndexConfiguration, Option<Vec<u8>>), Problem> {
    let current = base.join(CURRENT);
    let staged = base.join(STAGED);
    let mut legacy = read(&base.join(LEGACY))?;
    let disabled = IndexProfile {
        paused: true,
        ..Default::default()
    }
    .encode_to_vec();
    if let Some(bytes) = read(&current)? {
        if legacy.as_ref().is_some_and(|old| *old != disabled) || staged.try_exists()? {
            return Err(Problem::Storage);
        }
        let config = IndexConfiguration::decode(bytes.as_slice()).map_err(|_| Problem::Storage)?;
        if config.revision == 0 {
            return Err(Problem::Storage);
        }
        return Ok((config, Some(bytes)));
    }
    let backup = base.join(BACKUP);
    let mut previous = read(&backup)?;
    let mut pending = read(&staged)?;
    let Some(old) = legacy.as_ref() else {
        if previous.is_some() || pending.is_some() {
            return Err(Problem::Storage);
        }
        return Ok((empty(), None));
    };
    let source = previous.as_ref().unwrap_or(old);
    if source != old && (*old != disabled || pending.is_none()) {
        return Err(Problem::Storage);
    }
    let config = upgrade(source)?;
    validate(&config, base)?;
    let bytes = config.encode_to_vec();
    if pending.as_ref().is_some_and(|b| *b != bytes) {
        return Err(Problem::Storage);
    }
    if previous.is_none() {
        storage::write(&backup, &mut previous, old.clone()).map_err(|_| Problem::Storage)?;
    }
    storage::write(&staged, &mut pending, bytes.clone()).map_err(|_| Problem::Storage)?;
    if fs::read(&staged)? != bytes {
        return Err(Problem::Storage);
    }
    storage::write(&base.join(LEGACY), &mut legacy, disabled).map_err(|_| Problem::Storage)?;
    fs::rename(staged, current)?;
    Ok((config, Some(bytes)))
}

fn validate_rules(rules: Option<&IndexRules>) -> Result<(), Problem> {
    if let Some(rules) = rules {
        for layer in [rules.collection.as_ref(), rules.search.as_ref()]
            .into_iter()
            .flatten()
        {
            NameFilter::new(layer, Some(false)).map_err(|_| Problem::Invalid)?;
        }
    }
    Ok(())
}

pub(super) fn validate(config: &IndexConfiguration, base: &Path) -> Result<PathBuf, Problem> {
    if config.format_version != FORMAT {
        return Err(Problem::Storage);
    }
    let data = config
        .storage
        .as_ref()
        .map(path)
        .transpose()?
        .unwrap_or_else(|| base.to_owned());
    if data != base && data.file_name().and_then(|s| s.to_str()) != Some("Drift-Index") {
        return Err(Problem::Storage);
    }
    validate_rules(config.common.as_ref())?;
    let mut seen = HashSet::new();
    let mut identities = HashSet::new();
    let mut roots: Vec<PathBuf> = Vec::new();
    for loc in &config.registrations {
        let folder = path(loc.root.as_ref().ok_or(Problem::Invalid)?)?;
        if !seen.insert(&loc.id)
            || loc.id.len() != 16
            || loc.root_identity.is_empty()
            || contains(base, &folder)
            || contains(&data, &folder)
        {
            return Err(Problem::Invalid);
        }
        if !identities.insert(&loc.root_identity)
            || roots
                .iter()
                .any(|other| contains(other, &folder) || contains(&folder, other))
        {
            return Err(Problem::Overlap);
        }
        match loc.refresh.as_ref().and_then(|r| r.schedule.as_ref()) {
            Some(
                Schedule::IntervalMinutes(1..)
                | Schedule::DailyLocalMinute(0..=1439)
                | Schedule::NoSchedule(_),
            ) => {}
            _ => return Err(Problem::Invalid),
        }
        validate_rules(loc.rules.as_ref())?;
        for paths in [&loc.excluded, &loc.hidden] {
            let mut accepted: Vec<PathBuf> = Vec::new();
            for value in paths {
                let sub = path(value)?;
                if !contains(&folder, &sub) || contains(&sub, &folder) {
                    return Err(Problem::Invalid);
                }
                if accepted
                    .iter()
                    .any(|other| contains(other, &sub) || contains(&sub, other))
                {
                    return Err(Problem::Overlap);
                }
                accepted.push(sub);
            }
        }
        roots.push(folder);
    }
    Ok(data)
}
