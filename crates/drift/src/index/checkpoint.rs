//! One SQLite transaction per accepted observation. A revision is never
//! visible on disk without all of its entry, report and identity changes.
use super::{Id, LocalIndex, name, store};
use crate::platform;
use drift_core::v1::{
    IndexBatch, IndexCoverage, IndexedEntry, ItemKind, index_coverage::Freshness,
};
use prost::Message;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path},
};

#[derive(Debug, PartialEq)]
pub(super) enum Error {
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

pub(super) struct Checkpoint(Connection);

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

    // Loaded rows never authorize I/O. Validate the graph before calling
    // Store::apply, then let the collector verify it from the live root down.
    pub fn restore(&self, index: &mut LocalIndex, identity: &[u8]) -> Result<Option<i64>, Error> {
        let Some(header) = self.0.query_row(
            "SELECT request,identity,generation,next_id,observed,success,count FROM head WHERE id=1", [],
            Header::read,
        ).optional()? else { return Ok(None) };
        let mut saved = drift_core::v1::CollectIndex::decode(header.request.as_slice())
            .map_err(|_| Error::Corrupt)?;
        let scope = std::mem::replace(&mut saved.scope_id, index.request.scope_id.clone());
        if scope.len() != 16
            || saved != index.request
            || header.identity != identity
            || header.generation == 0
            || header.next_id == 0
        {
            return Err(Error::Corrupt);
        }

        let mut stmt = self.0.prepare("SELECT id,entry,report FROM entries")?;
        let mut rows = stmt.query([])?;
        let mut parents = HashMap::<Id, Vec<IndexedEntry>>::new();
        let mut batch = IndexBatch::default();
        let mut root = false;
        while let Some(row) = rows.next()? {
            let id: Id = row.get(0)?;
            if id.is_multiple_of(1024)
                && index.progress.as_ref().is_some_and(|p| p.check().is_err())
            {
                return Err(Error::Cancelled);
            }
            if id >= header.next_id {
                return Err(Error::Corrupt);
            }
            let folder = if id == 0 {
                root = true;
                true
            } else {
                let entry =
                    IndexedEntry::decode(row.get_ref(1)?.as_blob().map_err(|_| Error::Corrupt)?)
                        .map_err(|_| Error::Corrupt)?;
                if entry.id != id
                    || !matches!(entry.kind(), ItemKind::File | ItemKind::Folder)
                    || !entry
                        .name
                        .as_ref()
                        .is_some_and(|v| v.valid() && platform::decode(v).is_some())
                {
                    return Err(Error::Corrupt);
                }
                let component = name(&entry);
                if !matches!(Path::new(&*component).components().next(),Some(Component::Normal(part)) if part == &*component)
                {
                    return Err(Error::Corrupt);
                }
                let folder = store::traversable(&entry);
                parents.entry(entry.parent_id).or_default().push(entry);
                folder
            };
            if folder {
                let report =
                    IndexCoverage::decode(row.get_ref(2)?.as_blob().map_err(|_| Error::Corrupt)?)
                        .map_err(|_| Error::Corrupt)?;
                batch.reports.push(index.report(id, report.omissions));
            }
        }
        if !root {
            return Err(Error::Corrupt);
        }
        let mut pending = vec![0];
        while let Some(parent) = pending.pop() {
            if let Some(children) = parents.remove(&parent) {
                let mut names = HashSet::new();
                for entry in &children {
                    if !names.insert(name(entry)) {
                        return Err(Error::Corrupt);
                    }
                    if store::traversable(entry) {
                        pending.push(entry.id);
                    }
                }
                batch.upserts.extend(children);
            }
        }
        if !parents.is_empty() || batch.upserts.len() != header.count {
            return Err(Error::Corrupt);
        }
        index.store.apply(batch, |_, _| {});
        index.store.dirty = Some(HashSet::new());
        index.request.scope_id = scope.clone();
        index.revision.scope_id = scope;
        index.revision.generation = header.generation;
        index.next_id = header.next_id;
        index.observed = header.observed;
        Ok(header.success)
    }

    pub fn save(
        &mut self,
        index: &mut LocalIndex,
        identity: &[u8],
        success: Option<i64>,
    ) -> Result<(), Error> {
        if index.freshness == Freshness::Recheck {
            return Err(Error::Corrupt);
        }
        let tx = self.0.transaction()?;
        let request = index.request.encode_to_vec();
        // A live watcher can outlast a cache eviction. Only apply deltas
        // when the previous rows belong to this exact scope and policy.
        let incremental = index.store.dirty.is_some()
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM head WHERE id=1 AND request=? AND identity=?)",
                params![&request, identity],
                |row| row.get::<_, bool>(0),
            )?;
        let check = || {
            if index.progress.as_ref().is_some_and(|p| p.check().is_err()) {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        };
        {
            let mut upsert =
                tx.prepare("INSERT OR REPLACE INTO entries(id,entry,report) VALUES(?,?,?)")?;
            let mut remove = tx.prepare("DELETE FROM entries WHERE id=?")?;
            let mut data = Vec::new();
            let mut write = |id: Id| -> Result<(), Error> {
                if id.is_multiple_of(1024) {
                    check()?;
                }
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
                        ..Default::default()
                    }
                    .encode_to_vec()
                });
                upsert.execute(params![id, &data, report])?;
                Ok(())
            };
            if let Some(dirty) = index.store.dirty.as_ref().filter(|_| incremental) {
                for &id in dirty {
                    write(id)?;
                }
            } else {
                tx.execute("DELETE FROM entries", [])?;
                write(0)?;
                for &id in index.store.entries.keys() {
                    write(id)?;
                }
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
        check()?;
        tx.commit()?;
        index.store.dirty.get_or_insert_default().clear();
        Ok(())
    }
}
