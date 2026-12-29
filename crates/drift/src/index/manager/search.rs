//! A search borrows published scopes for one page. Revoking a registration
//! releases the queue and cancels obsolete reads without stopping collection.
use super::{Availability, Command, LocalIndex, Problem, State};
use crate::{platform, search::Job};
use drift_core::v1::{
    DirectoryError, IndexNameRules, IndexRevision, IndexSearchRequest, IndexSearchResult,
    SearchError, SearchIndexEntries, SearchRequest, SearchResult, search_index_entries::Source,
};
use drift_index::Search;
use std::{
    path::PathBuf,
    sync::{Mutex, Weak},
    thread,
    time::{Duration, Instant},
};

struct Access {
    key: uuid::Uuid,
    path: PathBuf,
    identity: Vec<u8>,
}

struct Published {
    access: Option<Access>,
    index: Weak<Mutex<LocalIndex>>,
    revision: IndexRevision,
    rules: Option<IndexNameRules>,
    hidden: Vec<PathBuf>,
}

pub(super) struct Catalog {
    scopes: Vec<Published>,
    common: Option<IndexNameRules>,
}

impl State {
    pub(super) fn published(&self) -> Catalog {
        let common = self
            .configuration
            .common
            .as_ref()
            .and_then(|r| r.search.clone());
        let scopes = self
            .locations
            .iter()
            .filter_map(|loc| {
                let status = self
                    .status
                    .locations
                    .iter()
                    .find(|item| item.registration_id == loc.id.as_bytes())?;
                let Availability::Readable(snapshot) = status.availability.as_ref()? else {
                    return None;
                };
                let config = self
                    .configuration
                    .registrations
                    .iter()
                    .find(|item| item.id == loc.id.as_bytes())?;
                Some(Published {
                    access: (!loc.watching || loc.observation.detachable).then(|| Access {
                        key: loc.id,
                        path: loc.root.clone(),
                        identity: config.root_identity.clone(),
                    }),
                    index: loc.observation.index.clone(),
                    revision: snapshot.revision.clone()?,
                    rules: config.rules.as_ref().and_then(|r| r.search.clone()),
                    hidden: loc.hidden.clone(),
                })
            })
            .collect();
        Catalog { scopes, common }
    }

    // The old viewport can remain visible while refreshing the same
    // accessible trees. A changed policy or retired scope must clear it now.
    pub(super) fn retains_sources(&self, next: &Self) -> bool {
        self.configuration.revision == next.configuration.revision
            && self.loaded
            && next.loaded
            && self.unavailable.is_none()
            && next.unavailable.is_none()
            && self.status.locations.len() == next.status.locations.len()
            && self
                .status
                .locations
                .iter()
                .zip(&next.status.locations)
                .all(|(a, b)| {
                    if a.registration_id != b.registration_id {
                        return false;
                    }
                    let Some(Availability::Readable(previous)) = &a.availability else {
                        return true;
                    };
                    let Some(Availability::Readable(current)) = &b.availability else {
                        return false;
                    };
                    previous
                        .revision
                        .as_ref()
                        .zip(current.revision.as_ref())
                        .is_some_and(|(old, new)| old.scope_id == new.scope_id)
                })
    }

    pub(super) fn same_search(&self, other: &State) -> bool {
        self.loaded == other.loaded
            && self.unavailable == other.unavailable
            && self
                .configuration
                .common
                .as_ref()
                .and_then(|r| r.search.as_ref())
                == other
                    .configuration
                    .common
                    .as_ref()
                    .and_then(|r| r.search.as_ref())
            && self.status.locations.len() == other.status.locations.len()
            && self
                .status
                .locations
                .iter()
                .zip(&other.status.locations)
                .all(|(a, b)| {
                    // A coverage report or a new observation time alone cannot
                    // change the rows of an already published generation.
                    a.registration_id == b.registration_id
                        && match (&a.availability, &b.availability) {
                            (
                                Some(Availability::Readable(old)),
                                Some(Availability::Readable(new)),
                            ) => old.revision == new.revision,
                            _ => a.availability == b.availability,
                        }
                })
            && self
                .configuration
                .registrations
                .iter()
                .zip(&other.configuration.registrations)
                .all(|(a, b)| {
                    a.hidden == b.hidden
                        && a.rules.as_ref().and_then(|r| r.search.as_ref())
                            == b.rules.as_ref().and_then(|r| r.search.as_ref())
                })
            && self.locations.iter().zip(&other.locations).all(|(a, b)| {
                a.watching == b.watching && a.observation.index.ptr_eq(&b.observation.index)
            })
    }
}

impl LocalIndex {
    // The hidden root can be entered with different casing from its directory
    // record. Resolve it against observed components without reopening it.
    fn hidden_ids(&self, paths: &[PathBuf]) -> Result<Vec<u64>, SearchError> {
        let mut ids = Vec::new();
        let n = self.root.components().count();
        for path in paths {
            if !super::contains(&self.root, path) || path.components().count() <= n {
                return Err(SearchError::InvalidResult);
            }
            let mut parents = vec![0];
            for part in path.components().skip(n) {
                let wanted = part.as_os_str();
                parents = parents
                    .into_iter()
                    .flat_map(|id| self.engine.members(id))
                    .filter(|entry| platform::same_component(&super::super::name(entry), wanted))
                    .map(|entry| entry.id)
                    .collect();
            }
            ids.extend(parents);
        }
        Ok(ids)
    }
}

impl Catalog {
    // Check volatile sources concurrently. No data lock is taken while a
    // share is responding, and a cancelled page releases queued probes.
    fn check_access(
        &self,
        commands: &async_channel::Sender<Command>,
        reply: &async_channel::Sender<SearchResult>,
    ) -> Result<(), SearchError> {
        let mut checks = Vec::new();
        for scope in &self.scopes {
            let Some(access) = &scope.access else {
                continue;
            };
            let (tx, rx) = async_channel::bounded(1);
            let expected = access.identity.clone();
            crate::filesystem::directory_worker(
                "index-access".into(),
                access.path.clone(),
                tx,
                None,
                move |path, tx, _| {
                    let checked = platform::index::root_token(&path)
                        .map_err(Problem::from)
                        .and_then(|identity| {
                            if identity == expected {
                                Ok(())
                            } else {
                                Err(Problem::Changed)
                            }
                        });
                    let _ = tx.try_send(checked);
                },
            );
            checks.push((access.key, scope, rx));
        }
        let limit = Instant::now() + Duration::from_secs(2);
        let mut lost = false;
        for (key, scope, wait) in checks {
            let result = smol::block_on(smol::future::or(
                async { wait.recv().await.map_err(|_| SearchError::Unavailable) },
                smol::future::or(
                    async {
                        reply.closed().await;
                        Err(SearchError::Expired)
                    },
                    async {
                        smol::Timer::at(limit).await;
                        Ok(Err(Problem::Folder(DirectoryError::TimedOut)))
                    },
                ),
            ))?;
            if let Err(reason) = result {
                lost = true;
                let _ = commands.try_send(Command::Revoke(
                    key,
                    scope.index.clone(),
                    scope.revision.clone(),
                    reason,
                ));
            }
        }
        if lost {
            Err(SearchError::Expired)
        } else {
            Ok(())
        }
    }

    pub(super) fn worker(
        self,
        commands: async_channel::Sender<Command>,
    ) -> Option<async_channel::Sender<Job>> {
        let (tx, rx) = async_channel::bounded::<Job>(8);
        thread::Builder::new()
            .name("drift-search".into())
            .spawn(move || {
                let mut pages = Search::default();
                let mut times = lru::LruCache::new(std::num::NonZeroUsize::new(64).unwrap());
                while let Ok((request, reply)) = rx.recv_blocking() {
                    if reply.is_closed() {
                        continue;
                    }
                    let reference = times.get_or_insert(request.query_id, chrono::Local::now);
                    let active = || !reply.is_closed() && !rx.is_closed();
                    let result = self.check_access(&commands, &reply).and_then(|_| {
                        let result = self.read(&mut pages, &request, reference, active);
                        // A writer can advance the tree before the manager publishes
                        // its revision. Let publication cancel the stale request.
                        // Access failures above must never wait for publication.
                        if matches!(result, Err(SearchError::Expired))
                            && active()
                            && self.advanced()
                        {
                            smol::block_on(smol::future::or(reply.closed(), async {
                                smol::Timer::after(Duration::from_secs(2)).await;
                            }));
                        }
                        result
                    });
                    let _ = reply.try_send(result.unwrap_or_else(|e| request.reply(Err(e))));
                }
            })
            .ok()?;
        Some(tx)
    }

    pub(super) fn advanced(&self) -> bool {
        let mut newer = false;
        for scope in &self.scopes {
            let Some(index) = scope.index.upgrade() else {
                return false;
            };
            let Ok(index) = index.lock() else {
                return false;
            };
            let revision = index.engine.revision();
            if revision.scope_id != scope.revision.scope_id {
                return false;
            }
            newer |= revision.generation > scope.revision.generation;
        }
        newer
    }

    pub(super) fn read(
        &self,
        pages: &mut Search,
        page: &SearchRequest,
        reference: &chrono::DateTime<chrono::Local>,
        active: impl Fn() -> bool,
    ) -> Result<SearchResult, SearchError> {
        if self.scopes.is_empty() {
            return Err(SearchError::Unavailable);
        }
        let handles = self
            .scopes
            .iter()
            .map(|scope| scope.index.upgrade().ok_or(SearchError::Expired))
            .collect::<Result<Vec<_>, _>>()?;
        let indexes = handles
            .iter()
            .map(|index| index.lock().map_err(|_| SearchError::Unavailable))
            .collect::<Result<Vec<_>, _>>()?;
        if !active() {
            return Err(SearchError::Expired);
        }
        let mut input = SearchIndexEntries {
            page: Some(page.clone()),
            common: self.common.clone(),
            sources: vec![],
            reference_unix_ms: Some(reference.timestamp_millis()),
            utc_offset_seconds: reference.offset().local_minus_utc(),
        };
        let mut request = IndexSearchRequest {
            page: Some(page.clone()),
            ..Default::default()
        };
        let mut engines = Vec::new();
        let mut roots = Vec::new();
        for (scope, idx) in self.scopes.iter().zip(&indexes) {
            request.revisions.push(scope.revision.clone());
            input.sources.push(Source {
                revision: Some(scope.revision.clone()),
                root_sort_key: idx.request.root.clone(),
                root_search_text: idx.root.to_string_lossy().into_owned(),
                hidden_ids: idx.hidden_ids(&scope.hidden)?,
                case_sensitive: Some(false),
                rules: scope.rules.clone(),
            });
            roots.push(idx.root.as_path());
            engines.push(&idx.engine);
        }
        let matches = pages.page_while(&engines, &input, active);
        let (data, sources) = super::super::query::project(matches, &roots)?;
        let result = IndexSearchResult {
            page: Some(page.reply(Ok(data))),
            sources,
        };
        request.check_page(&result)?;
        Ok(result.page.unwrap())
    }
}
