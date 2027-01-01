//! Per-scan counters live with progress, never in the checkpoint or search results.
//! Only the profile owner writes a line, after all of this scan's readers stop.
use super::{Id, Progress};
use drift_core::v1::{IndexCoverage, IndexOmission};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Write},
    path::Path,
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

const LIMIT: u64 = 1024 * 1024;
const KEEP: Duration = Duration::from_secs(7 * 86400);
const MAX_FAILURES: usize = 4;

pub(super) struct Diagnostics {
    started: Instant,
    details: bool,
    data: Mutex<Data>,
}

#[derive(Default)]
struct Data {
    // A watch notification may re-read a folder before the scan ends.
    // Keep only the latest non-empty report for each such folder.
    folders: HashMap<Id, Vec<(IndexOmission, usize)>>,
    failures: BTreeMap<Id, Value>,
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            details: std::env::var_os("DRIFT_INDEX_LOG_DETAILS").as_deref() == Some("1".as_ref()),
            data: Mutex::default(),
        }
    }
}

impl Diagnostics {
    pub(super) fn observe(
        &self,
        id: Id,
        counts: impl IntoIterator<Item = (IndexOmission, usize)>,
        path: &Path,
        error: Option<&io::Error>,
    ) {
        let mut counts: Vec<_> = counts.into_iter().filter(|&(_, n)| n != 0).collect();
        let Ok(mut data) = self.data.lock() else {
            return;
        };
        if self.details {
            data.failures.remove(&id);
        }
        if let Some(error) = error {
            let reason = super::collect::omission(error);
            counts.push((reason, 1));
            if self.details && data.failures.len() < MAX_FAILURES {
                data.failures.insert(
                    id,
                    json!({
                        "path": path.to_string_lossy(),
                        "reason": reason.as_str_name(),
                        "os_code": error.raw_os_error(),
                    }),
                );
            }
        }
        if counts.is_empty() {
            data.folders.remove(&id);
        } else {
            data.folders.insert(id, counts);
        }
    }
}

impl Progress {
    pub(super) fn log_scan(
        &self,
        base: &Path,
        registration: uuid::Uuid,
        work: &str,
        result: &str,
        indexed: Option<usize>,
        coverage: Option<&IndexCoverage>,
    ) {
        let Ok(data) = self.diagnostics.data.lock() else {
            return;
        };
        let mut omissions = BTreeMap::new();
        for &(reason, count) in data.folders.values().flatten() {
            *omissions.entry(reason.as_str_name()).or_insert(0usize) += count;
        }
        let mut record = json!({
            "finished_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "duration_ms": self.diagnostics.started.elapsed().as_millis(),
            "registration": registration.to_string(),
            "work": work,
            "result": result,
            "indexed": indexed,
            "read": self.seen.load(std::sync::atomic::Ordering::Relaxed),
            "omissions": omissions,
            "coverage": coverage.map(|c| json!({
                "freshness": c.freshness().as_str_name(),
                "omissions": c.omissions().map(|o| o.as_str_name()).collect::<Vec<_>>(),
            })),
        });
        if !data.failures.is_empty() {
            record["failures"] = json!(data.failures.values().collect::<Vec<_>>());
        }
        drop(data);
        // Logging is best effort, including on read-only or full disks.
        let _ = append(base, &record);
    }
}

fn append(base: &Path, record: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    if line.len() as u64 > LIMIT {
        return Ok(());
    }
    let current = base.join("index.log");
    let previous = base.join("index.log.1");
    let now = SystemTime::now();
    for path in [&previous, &current] {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let modified = meta.modified()?;
        if now.duration_since(modified).is_ok_and(|age| age >= KEEP) {
            fs::remove_file(path)?;
        } else if path == &current
            && (meta.len().saturating_add(line.len() as u64) > LIMIT
                || chrono::DateTime::<chrono::Utc>::from(modified).date_naive()
                    != chrono::DateTime::<chrono::Utc>::from(now).date_naive())
        {
            fs::rename(&current, &previous)?;
        }
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(current)?
        .write_all(&line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_counted_even_after_the_opt_in_sample_is_full() {
        let denied = io::Error::from_raw_os_error(5);
        let private = Path::new(r"C:\private\비공개");
        for details in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let progress = Progress {
                diagnostics: Diagnostics {
                    details,
                    ..Default::default()
                },
                ..Default::default()
            };
            for id in 0..11 {
                progress.diagnostics.observe(id, [], private, Some(&denied));
            }
            progress.diagnostics.observe(10, [], private, None);
            progress.diagnostics.observe(0, [], private, Some(&denied));
            progress.log_scan(dir.path(), uuid::Uuid::nil(), "verify", "ok", None, None);
            let raw = fs::read_to_string(dir.path().join("index.log")).unwrap();
            let row: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(row["omissions"]["INDEX_OMISSION_ACCESS_DENIED"], 10);
            if details {
                assert_eq!(row["failures"].as_array().unwrap().len(), MAX_FAILURES);
                assert_eq!(row["failures"][0]["path"], private.to_str().unwrap());
                assert_eq!(row["failures"][0]["os_code"], 5);
            } else {
                assert!(row.get("failures").is_none());
                assert!(!raw.contains("private") && !raw.contains("비공개"));
            }
        }
    }

    #[test]
    fn a_full_or_old_log_is_rotated_and_stale_files_expire() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("index.log");
        let previous = dir.path().join("index.log.1");
        fs::write(&previous, b"first").unwrap();
        fs::File::create(&current).unwrap().set_len(LIMIT).unwrap();
        let write = || append(dir.path(), &json!({"checked":1})).unwrap();
        write();
        assert_eq!(fs::metadata(&previous).unwrap().len(), LIMIT);
        let age = |file: &Path, age| {
            fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(SystemTime::now() - age)
                .unwrap();
        };
        age(&current, Duration::from_secs(86401));
        write();
        assert_eq!(fs::read(&previous).unwrap(), fs::read(&current).unwrap());
        age(&previous, KEEP);
        age(&current, KEEP);
        write();
        assert!(!previous.exists());
        assert_eq!(fs::read_to_string(&current).unwrap().lines().count(), 1);
    }
}
