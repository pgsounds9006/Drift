//! Native navigation covers drives, UNC servers, their shares and mounted folders.
//! Keep original OS names until a consumer needs the full target.
use super::{Host, path};
use crate::{
    listing::{self, Row, Rows, Sort},
    platform,
};
use drift_core::v1::{
    DirectoryEntry, DirectoryError, EntryIdentity, ListDirectory, ServerAddresses,
};
use futures_util::future::Either;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct ChildLocation {
    pub path: PathBuf,
    pub identity: Option<Arc<EntryIdentity>>,
    pub hidden: bool,
    pub may_be_placeholder: bool,
}

pub(super) fn server_hints(hosts: Vec<String>) -> Option<async_channel::Receiver<ServerAddresses>> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("drift-server-hints".into())
        .spawn(move || {
            for host in hosts {
                if tx.is_closed() || tx.try_send(platform::server_addresses(host)).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    Some(rx)
}

impl TryFrom<DirectoryEntry> for Row {
    type Error = DirectoryError;

    fn try_from(record: DirectoryEntry) -> Result<Self, Self::Error> {
        let name = record
            .name
            .as_ref()
            .and_then(platform::decode)
            .filter(|name| Path::new(name).file_name() == Some(name.as_os_str()))
            .ok_or(DirectoryError::UnsupportedLocation)?;
        Ok(Self::new(name, record))
    }
}

impl Row {
    pub(crate) fn native_path(&self, parent: &Path) -> PathBuf {
        parent.join(&self.name)
    }

    pub(crate) fn resolve_location(&self, parent: &Path) -> Option<PathBuf> {
        self.directory.then(|| self.native_path(parent))
    }
}

impl Host {
    // Start the watch on the host thread. The returned task owns only its
    // branch's receiver or an immutable, unfiltered snapshot of the parent.
    pub(crate) fn list_locations(
        &self,
        request: ListDirectory,
        cached: Option<Rows>,
    ) -> impl Future<Output = Result<Vec<ChildLocation>, DirectoryError>> + Send + use<> {
        let parent = request.location.as_ref().and_then(path);
        let rows = match cached {
            Some(rows) => Either::Left(async move {
                let children = rows[listing::directory_range(&rows)].to_vec();
                Ok(listing::sorted(Arc::new(children), Sort::default()))
            }),
            None => {
                let id = request.request_id;
                let read = self.list_items(request);
                Either::Right(async move { listing::folders(read?, id).await })
            }
        };
        async move {
            let parent = parent.ok_or(DirectoryError::UnsupportedLocation)?;
            let rows = rows.await?;
            Ok(rows
                .iter()
                .filter_map(|row| {
                    Some(ChildLocation {
                        path: row.resolve_location(&parent)?,
                        identity: row.identity.clone(),
                        hidden: row.hidden,
                        may_be_placeholder: row.may_be_placeholder,
                    })
                })
                .collect())
        }
    }
}
