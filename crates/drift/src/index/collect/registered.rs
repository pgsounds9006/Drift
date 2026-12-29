//! Full scans keep directory I/O outside the published tree's lock.
//! One collector owns pending folders, entry IDs, aliases and publication.
use super::{
    DirectoryRead, Id, Listing, LocalIndex, NameFilter, Progress, Reader, name, traversable,
};
use drift_core::v1::{DirectoryError, IndexBatch, index_event::Update};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

struct Folder {
    id: Id,
    path: PathBuf,
    object: Option<Vec<u8>>,
    modified: Option<i64>,
}

struct Scan<F> {
    index: Arc<Mutex<LocalIndex>>,
    pending: Vec<Folder>,
    batch: IndexBatch,
    stamps: HashMap<Id, i64>,
    next_id: Id,
    rechecking: bool,
    limit: usize,
    last: Instant,
    first: bool,
    observed: F,
}

impl LocalIndex {
    pub(in crate::index) fn scan_registered(
        mut self,
        batch_limit: usize,
        readers: usize,
        observed: impl FnMut(&Arc<Mutex<Self>>) -> Result<(), DirectoryError>,
    ) -> Result<Arc<Mutex<Self>>, DirectoryError> {
        if !self.engine.scanning() || !self.recursive {
            self.scan()?;
            return Ok(Arc::new(Mutex::new(self)));
        }
        let mut reader = std::mem::take(&mut self.reader);
        let excluded = self.excluded.clone();
        let filters = self.filters.clone();
        let progress = self.progress.clone();
        let mut scan = Scan {
            pending: vec![Folder {
                id: 0,
                path: self.root.clone(),
                object: None,
                modified: None,
            }],
            next_id: self.engine.next_entry_id(),
            rechecking: self.engine.revision().generation != 0,
            index: Arc::new(Mutex::new(self)),
            batch: IndexBatch::default(),
            stamps: HashMap::new(),
            limit: batch_limit,
            last: Instant::now(),
            first: true,
            observed,
        };
        // Single chains and small folders need no worker pool. A single
        // reader always pops the last child, preserving depth-first order.
        let mut read = DirectoryRead {
            reader: &mut reader,
            filters: &filters,
            excluded: &excluded,
            progress: progress.as_deref(),
        };
        while !scan.pending.is_empty() {
            if readers > 1 && scan.pending.len() > 1 {
                scan.parallel(readers, &filters, &excluded, progress.as_deref())?;
                break;
            }
            let folder = scan.pending.pop().unwrap();
            let listed = read.list(&folder.path, folder.id, folder.object.as_deref())?;
            scan.accept(folder, listed, 0)?;
        }
        scan.flush(false)?;
        {
            let mut current = scan.index.lock().unwrap();
            current.reader = reader;
            current.finish_scan()?;
        }
        Ok(scan.index)
    }
}

impl<F: FnMut(&Arc<Mutex<LocalIndex>>) -> Result<(), DirectoryError>> Scan<F> {
    fn interval(&self) -> Duration {
        Duration::from_millis(if self.first { 150 } else { 750 })
    }

    fn accept(
        &mut self,
        folder: Folder,
        mut listing: Listing,
        in_flight: usize,
    ) -> Result<(), DirectoryError> {
        if folder.id != 0
            && let Some(stamp) = listing.modified
            && Some(stamp) != folder.modified
        {
            self.stamps.insert(folder.id, stamp);
        }
        if self.rechecking {
            self.index
                .lock()
                .unwrap()
                .engine
                .match_saved_entries(folder.id, &mut listing.entries);
        }
        for child in &mut listing.entries {
            if child.id == 0 {
                child.id = self.next_id;
                self.next_id = self.next_id.checked_add(1).ok_or(DirectoryError::Io)?;
            }
            if traversable(child) {
                self.pending.push(Folder {
                    id: child.id,
                    path: folder.path.join(name(child)),
                    object: Some(child.object_id.clone()),
                    modified: child.modified_unix_ms,
                });
            }
        }
        self.batch.upserts.extend(listing.entries);
        self.batch.reports.push(listing.report);
        let limit = if self.first {
            self.limit.min(4096)
        } else {
            self.limit
        };
        if (in_flight > 0 || !self.pending.is_empty())
            && (self.batch.upserts.len() + self.batch.reports.len() >= limit
                || self.last.elapsed() >= self.interval())
        {
            self.flush(true)?;
        }
        Ok(())
    }

    fn flush(&mut self, partial: bool) -> Result<(), DirectoryError> {
        if self.batch.reports.is_empty() {
            return Ok(());
        }
        let mut batch = std::mem::take(&mut self.batch);
        let mut current = self.index.lock().unwrap();
        if let Some(progress) = &current.progress {
            progress.check()?;
        }
        if !self.stamps.is_empty() {
            for row in batch.upserts.iter_mut().filter(|row| traversable(row)) {
                if let Some(stamp) = self.stamps.remove(&row.id) {
                    row.modified_unix_ms = Some(stamp);
                }
            }
            for (id, stamp) in self.stamps.drain() {
                let mut row = current.engine.entry(id).ok_or(DirectoryError::Io)?.clone();
                row.modified_unix_ms = Some(stamp);
                batch.upserts.push(row);
            }
        }
        current.confirm_aliases(&mut batch)?;
        current.publish(Update::Batch(batch))?;
        drop(current);
        if partial {
            (self.observed)(&self.index)?;
            self.first = false;
            self.last = Instant::now();
        }
        Ok(())
    }

    fn parallel(
        &mut self,
        readers: usize,
        filters: &[NameFilter],
        excluded: &HashSet<Vec<u8>>,
        progress: Option<&Progress>,
    ) -> Result<(), DirectoryError> {
        thread::scope(|scope| {
            // Limit outstanding listings even when the writer is publishing a
            // large batch or a search is briefly borrowing its previous page.
            let window = readers * 2;
            let (jobs, inputs) = async_channel::bounded::<Folder>(window);
            let (done, results) = mpsc::sync_channel(readers);
            for _ in 0..readers {
                let inputs = inputs.clone();
                let done = done.clone();
                thread::Builder::new()
                    .name("drift-index-folder".into())
                    .spawn_scoped(scope, move || {
                        let mut reader = Reader::default();
                        let mut read = DirectoryRead {
                            reader: &mut reader,
                            filters,
                            excluded,
                            progress,
                        };
                        while let Ok(folder) = inputs.recv_blocking() {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    read.list(&folder.path, folder.id, folder.object.as_deref())
                                }))
                                .unwrap_or(Err(DirectoryError::Io));
                            if done.send((folder, result)).is_err() {
                                break;
                            }
                        }
                    })
                    .map_err(|_| DirectoryError::Io)?;
            }
            drop((inputs, done));
            let mut in_flight = 0;
            loop {
                while in_flight < window
                    && let Some(folder) = self.pending.pop()
                {
                    jobs.try_send(folder).map_err(|_| DirectoryError::Io)?;
                    in_flight += 1;
                }
                if in_flight == 0 {
                    return Ok(());
                }
                let (folder, result) = if self.batch.reports.is_empty() {
                    results.recv().map_err(|_| DirectoryError::Io)?
                } else {
                    let wait = self.interval().saturating_sub(self.last.elapsed());
                    match results.recv_timeout(wait) {
                        Ok(pair) => pair,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            self.flush(true)?;
                            continue;
                        }
                        Err(_) => return Err(DirectoryError::Io),
                    }
                };
                in_flight -= 1;
                self.accept(folder, result?, in_flight)?;
            }
        })
    }
}
