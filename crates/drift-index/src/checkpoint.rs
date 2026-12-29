//! One SQLite transaction per accepted observation. A revision is never
//! visible on disk without all of its entry, report and identity changes.
use crate::{Engine, Id, Phase, traversable};
use drift_core::v1::{
    CollectIndex, IndexCoverage, IndexFolderReport, IndexRevision, IndexedEntry, PathValue,
    collect_index::Mode, index_coverage::Freshness,
};
use prost::Message;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use std::{
    collections::HashSet,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
fn check(cancel: Option<&AtomicBool>) -> Result<(), Error> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub enum Error {
    Corrupt,
    Storage,
    Cancelled,
}
impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::{Error as Sql, ErrorCode};
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Corrupt,
            _ if matches!(
                error,
                Sql::InvalidColumnType(..) | Sql::IntegralValueOutOfRange(..)
            ) =>
            {
                Self::Corrupt
            }
            _ => Self::Storage,
        }
    }
}

struct Header {
    request: Vec<u8>,
    identity: Vec<u8>,
    generation: u64,
    next_id: u64,
    observed: i64,
    success: Option<i64>,
    count: usize,
}

impl Header {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            request: row.get(0)?,
            identity: row.get(1)?,
            generation: row.get(2)?,
            next_id: row.get(3)?,
            observed: row.get(4)?,
            success: row.get(5)?,
            count: row.get(6)?,
        })
    }
}

pub struct Checkpoint(Connection);

impl Checkpoint {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let db = Connection::open_with_flags(
            path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
            PRAGMA synchronous=FULL;
            PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS head (
                id INTEGER PRIMARY KEY CHECK(id=1), request BLOB NOT NULL, identity BLOB NOT NULL,
                generation INTEGER NOT NULL, next_id INTEGER NOT NULL, observed INTEGER NOT NULL,
                success INTEGER, count INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE IF NOT EXISTS entries (
                id INTEGER PRIMARY KEY, entry BLOB, report BLOB
            ) STRICT;",
        )?;
        Ok(Self(db))
    }

    // An idle location can show its previous success without creating a
    // database, starting a watcher or presenting old entries as verified.
    pub fn last_success(file: &Path, identity: &[u8]) -> Option<i64> {
        let db = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .ok()?;
        db.pragma_update(None, "trusted_schema", false).ok()?;
        db.query_row(
            "SELECT success FROM head WHERE id=1 AND identity=?",
            [identity],
            |row| row.get(0),
        )
        .ok()
    }

    /// A restored scope is private until the host validates native names,
    /// root identity and offline changes. No filesystem adapter runs here.
    pub fn restore(
        &self,
        request: &CollectIndex,
        identity: &[u8],
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<(Engine, Option<i64>)>, Error> {
        self.load(request, identity, cancel, None)
    }

    /// Keep the saved entries separate from searchable rows while the
    /// collector confirms each directory, including its current access.
    pub fn recheck(
        &self,
        request: &CollectIndex,
        identity: &[u8],
        cancel: Option<&AtomicBool>,
        valid_name: fn(&PathValue) -> bool,
    ) -> Result<Option<(Engine, Option<i64>)>, Error> {
        self.load(request, identity, cancel, Some(valid_name))
    }

    fn load(
        &self,
        request: &CollectIndex,
        identity: &[u8],
        cancel: Option<&AtomicBool>,
        valid_name: Option<fn(&PathValue) -> bool>,
    ) -> Result<Option<(Engine, Option<i64>)>, Error> {
        check(cancel)?;
        let Some(header) = self.0.query_row(
            "SELECT request,identity,generation,next_id,observed,success,count FROM head WHERE id=1", [],
            Header::read,
        ).optional()? else { return Ok(None) };
        let mut saved = drift_core::v1::CollectIndex::decode(header.request.as_slice())
            .map_err(|_| Error::Corrupt)?;
        let scope = std::mem::replace(&mut saved.scope_id, request.scope_id.clone());
        if scope.is_empty()
            || &saved != request
            || saved.mode() != Mode::Track
            || header.identity != identity
            || header.generation == 0
            || header.next_id == 0
        {
            return Err(Error::Corrupt);
        }

        let mut stmt = self.0.prepare("SELECT id,entry,report FROM entries")?;
        let mut rows = stmt.query([])?;
        let mut entries = Vec::new();
        let mut reports = Vec::new();
        let mut count = 0usize;
        while let Some(row) = rows.next()? {
            if count.is_multiple_of(1024) {
                check(cancel)?;
            }
            count += 1;
            let id: Id = row.get(0)?;
            let folder = if id == 0 {
                true
            } else {
                let entry =
                    IndexedEntry::decode(row.get_ref(1)?.as_blob().map_err(|_| Error::Corrupt)?)
                        .map_err(|_| Error::Corrupt)?;
                if entry.id != id
                    || valid_name.is_some_and(|valid| !entry.name.as_ref().is_some_and(valid))
                {
                    return Err(Error::Corrupt);
                }
                let folder = traversable(&entry);
                entries.push(entry);
                folder
            };
            if folder {
                let mut report =
                    IndexCoverage::decode(row.get_ref(2)?.as_blob().map_err(|_| Error::Corrupt)?)
                        .map_err(|_| Error::Corrupt)?;
                // Older databases stored only the omissions. The host always
                // reconciles a restored tree before it can become readable.
                if report.freshness == 0 {
                    report.freshness = Freshness::Current.into();
                }
                reports.push(IndexFolderReport {
                    folder_id: id,
                    coverage: Some(report),
                });
            }
        }
        if entries.len() != header.count || !reports.iter().any(|r| r.folder_id == 0) {
            return Err(Error::Corrupt);
        }
        let mut engine = Engine::restore(
            IndexRevision {
                scope_id: scope,
                generation: header.generation,
            },
            header.observed,
            header.next_id,
            entries,
            reports,
            valid_name.is_some(),
        )
        .map_err(|_| Error::Corrupt)?;
        engine.store.dirty = Some(HashSet::new());
        check(cancel)?;
        Ok(Some((engine, header.success)))
    }

    pub fn save(
        &mut self,
        index: &mut Engine,
        scope: &CollectIndex,
        identity: &[u8],
        success: Option<i64>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), Error> {
        if index.phase != Phase::Tracking
            || index.freshness == Freshness::Recheck
            || scope.mode() != Mode::Track
            || scope.scope_id != index.revision.scope_id
        {
            return Err(Error::Corrupt);
        }
        check(cancel)?;
        let tx = self.0.transaction()?;
        let request = scope.encode_to_vec();
        // A live watcher can outlast a cache eviction. Only apply deltas
        // when the previous rows belong to this exact scope and policy.
        let incremental = index.store.dirty.is_some()
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM head WHERE id=1 AND request=? AND identity=?)",
                params![&request, identity],
                |row| row.get::<_, bool>(0),
            )?;

        {
            let mut upsert =
                tx.prepare("INSERT OR REPLACE INTO entries(id,entry,report) VALUES(?,?,?)")?;
            let mut remove = tx.prepare("DELETE FROM entries WHERE id=?")?;
            let mut data = Vec::new();
            let mut written = 0usize;
            let mut write = |id: Id| -> Result<(), Error> {
                if written.is_multiple_of(1024) {
                    check(cancel)?;
                }
                written += 1;
                data.clear();
                if let Some(row) = index.store.entries.get(&id) {
                    row.encode(&mut data).map_err(|_| Error::Storage)?;
                } else if id != 0 {
                    remove.execute([id])?;
                    return Ok(());
                }
                let report = index.store.folders.get(&id).map(|f| {
                    IndexCoverage {
                        omissions: f.report.clone(),
                        freshness: index.freshness.into(),
                    }
                    .encode_to_vec()
                });
                upsert.execute(params![id, &data, report])?;
                Ok(())
            };
            // Write in primary-key order so a large first scan does not
            // repeatedly evict and reload random SQLite pages. A fresh
            // walk normally has consecutive IDs and needs no sort buffer.
            if !incremental {
                tx.execute("DELETE FROM entries", [])?;
                write(0)?;
            }
            if !incremental && index.next_id - 1 == index.store.entries.len() as u64 {
                (1..index.next_id).try_for_each(write)?;
            } else {
                let mut ids: Vec<_> = match index.store.dirty.as_ref().filter(|_| incremental) {
                    Some(dirty) => dirty.iter().copied().collect(),
                    None => index.store.entries.keys().copied().collect(),
                };
                ids.sort_unstable();
                ids.into_iter().try_for_each(write)?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO head VALUES(1,?,?,?,?,?,?,?)",
            params![
                request,
                identity,
                index.revision.generation,
                index.next_id,
                index.observed,
                success,
                index.store.entries.len()
            ],
        )?;
        check(cancel)?;
        tx.commit()?;
        index.store.dirty.get_or_insert_default().clear();
        Ok(())
    }
}
