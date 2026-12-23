//! Ordered, conflict-checked writes for each independent user setting file.
use async_channel::{Receiver, Sender};
use drift_core::v1::{ActionError, ActionResult};
use prost::Message;
use std::{
    fs, io,
    path::{Path, PathBuf},
    thread,
};

pub(crate) fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(dirs::cache_dir)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("Drift"))
}

type Edit<T> = Box<dyn FnOnce(&mut T) -> Result<(), ActionError> + Send>;
type Encode<T> = fn(&T, Option<&[u8]>) -> Result<Vec<u8>, ActionError>;
type Patch = Box<dyn FnOnce(Option<&[u8]>) -> Result<Vec<u8>, ActionError> + Send>;

enum Write<T> {
    Save(Patch, Sender<ActionResult>),
    #[cfg(test)]
    Flush(Sender<()>),
    Edit(Edit<T>, Sender<Result<T, ActionError>>),
}

pub struct Store<T> {
    path: PathBuf,
    writer: Option<(Sender<Write<T>>, thread::JoinHandle<()>)>,
    // None is a missing file. An explicitly empty list encodes to zero bytes.
    baseline: Result<Option<Vec<u8>>, ActionError>,
}

impl<T: Message + Default + 'static> Store<T> {
    pub fn sibling_path(&self, name: &str) -> PathBuf {
        self.path.with_file_name(name)
    }

    pub fn sibling<U: Message + Default + 'static>(&self, name: &str) -> Store<U> {
        Store::new(self.sibling_path(name))
    }

    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            writer: None,
            baseline: Err(ActionError::InvalidInput),
        }
    }

    pub fn read(&mut self, valid: impl FnOnce(&T) -> bool) -> Result<T, ActionError> {
        self.read_or_else(valid, T::default)
    }

    pub fn read_or_else(
        &mut self,
        valid: impl FnOnce(&T) -> bool,
        missing: impl FnOnce() -> T,
    ) -> Result<T, ActionError> {
        let Some(bytes) = self.snapshot()? else {
            return Ok(missing());
        };
        let data = T::decode(bytes).ok().filter(valid);
        data.ok_or_else(|| {
            self.baseline = Err(ActionError::InvalidData);
            ActionError::InvalidData
        })
    }

    pub(crate) fn snapshot(&mut self) -> Result<Option<&[u8]>, ActionError> {
        self.finish_writes();
        self.baseline = read_bytes(&self.path);
        Ok(self.baseline.as_ref().map_err(|e| *e)?.as_deref())
    }

    pub fn save(&mut self, data: T) -> Result<Receiver<ActionResult>, ActionError> {
        self.save_with(data, |data, _| Ok(data.encode_to_vec()))
    }

    pub(crate) fn save_with(
        &mut self,
        data: T,
        encode: Encode<T>,
    ) -> Result<Receiver<ActionResult>, ActionError> {
        self.patch(move |source| encode(&data, source))
    }

    // Different sections of a single file share the same writer and baseline.
    pub(crate) fn patch(
        &mut self,
        encode: impl FnOnce(Option<&[u8]>) -> Result<Vec<u8>, ActionError> + Send + 'static,
    ) -> Result<Receiver<ActionResult>, ActionError> {
        let (tx, rx) = async_channel::bounded(1);
        self.enqueue(Write::Save(Box::new(encode), tx))?;
        Ok(rx)
    }

    /// Merge one operation with the latest file under the same sibling lock.
    /// History windows must never write back an old list after a deletion.
    pub fn edit(
        &mut self,
        change: impl FnOnce(&mut T) -> Result<(), ActionError> + Send + 'static,
    ) -> Result<Receiver<Result<T, ActionError>>, ActionError> {
        let (tx, rx) = async_channel::bounded(1);
        self.enqueue(Write::Edit(Box::new(change), tx))?;
        Ok(rx)
    }

    #[cfg(test)]
    pub(crate) fn flush(&mut self) {
        if self.writer.is_some() {
            let (tx, rx) = async_channel::bounded(1);
            self.enqueue(Write::Flush(tx)).unwrap();
            rx.recv_blocking().unwrap();
        }
    }

    fn enqueue(&mut self, request: Write<T>) -> Result<(), ActionError> {
        if self.writer.is_none() {
            let mut baseline = self.baseline.clone()?;
            let path = self.path.clone();
            let (tx, rx) = async_channel::unbounded::<Write<T>>();
            let worker = thread::Builder::new()
                .name("drift-settings".into())
                .spawn(move || {
                    while let Ok(request) = rx.recv_blocking() {
                        match request {
                            #[cfg(test)]
                            Write::Flush(tx) => {
                                let _ = tx.try_send(());
                            }
                            Write::Save(encode, reply) => {
                                let result = encode(baseline.as_deref())
                                    .and_then(|bytes| write(&path, &mut baseline, bytes))
                                    .map_or_else(ActionResult::failed, |_| {
                                        ActionResult::completed()
                                    });
                                let _ = reply.try_send(result);
                            }
                            Write::Edit(change, reply) => {
                                let _ = reply.try_send(edit(&path, &mut baseline, change));
                            }
                        }
                    }
                })
                .map_err(|_| ActionError::Unavailable)?;
            self.writer = Some((tx, worker));
        }
        self.writer
            .as_ref()
            .unwrap()
            .0
            .try_send(request)
            .map_err(|_| ActionError::Interrupted)
    }
}

impl<T> Store<T> {
    #[cfg(feature = "onboarding")]
    pub(crate) fn readable(&self) -> bool {
        self.baseline.is_ok()
    }

    fn finish_writes(&mut self) {
        if let Some((queue, worker)) = self.writer.take() {
            queue.close();
            let _ = worker.join();
        }
    }
}

fn storage_error(error: io::Error) -> ActionError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => ActionError::AccessDenied,
        io::ErrorKind::NotFound => ActionError::NotFound,
        io::ErrorKind::InvalidData => ActionError::InvalidData,
        _ => ActionError::Io,
    }
}

impl<T> Drop for Store<T> {
    fn drop(&mut self) {
        // Flush the last change even if the user immediately closes the window.
        self.finish_writes();
    }
}

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, ActionError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(storage_error(e)),
    }
}

fn acquire(path: &Path) -> Result<fs::File, ActionError> {
    fs::create_dir_all(path.parent().ok_or(ActionError::InvalidInput)?).map_err(storage_error)?;
    // Lock a stable sibling: replacing the data file changes its file identity.
    // Keep the lock file in place so all writers always lock the same object.
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .map_err(storage_error)?;
    lock.lock().map_err(storage_error)?;
    Ok(lock)
}

fn edit<T: Message + Default>(
    path: &Path,
    baseline: &mut Option<Vec<u8>>,
    change: Edit<T>,
) -> Result<T, ActionError> {
    let _lock = acquire(path)?;
    let latest = read_bytes(path)?;
    let mut data =
        T::decode(latest.as_deref().unwrap_or_default()).map_err(|_| ActionError::InvalidData)?;
    change(&mut data)?;
    let bytes = data.encode_to_vec();
    if latest.as_deref().unwrap_or_default() != bytes {
        replace(path, &bytes)?;
        *baseline = Some(bytes);
    } else {
        *baseline = latest;
    }
    Ok(data)
}

pub(crate) fn write(
    path: &Path,
    baseline: &mut Option<Vec<u8>>,
    bytes: Vec<u8>,
) -> Result<(), ActionError> {
    let _lock = acquire(path)?;
    if read_bytes(path)? != *baseline {
        return Err(ActionError::Conflict);
    }
    if baseline.as_deref() != Some(bytes.as_slice()) {
        replace(path, &bytes)?;
    }
    *baseline = Some(bytes);
    Ok(())
}

// Disposable caches can be rebuilt after corruption. Use the same file lock
// and atomic replacement as settings, without retaining a second byte copy.
pub(crate) fn update_cache<T: Message + Default>(
    path: &Path,
    load: impl FnOnce(&Path) -> T,
    change: impl FnOnce(&mut T) -> bool,
) -> Result<(), ActionError> {
    let _lock = acquire(path)?;
    let mut cache = load(path);
    if change(&mut cache) {
        replace(path, &cache.encode_to_vec())?;
    }
    Ok(())
}

pub(crate) fn create_if_missing(path: &Path, bytes: &[u8]) -> Result<(), ActionError> {
    let _lock = acquire(path)?;
    if read_bytes(path)?.is_none() {
        replace(path, bytes)?;
    }
    Ok(())
}

fn replace(path: &Path, bytes: &[u8]) -> Result<(), ActionError> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, bytes).map_err(storage_error)?;
    fs::rename(tmp, path).map_err(storage_error)
}
