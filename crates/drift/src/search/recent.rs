//! Window-wide recent folders. The directory request owns the visit timestamp.
//! Local results use the same selection and query controls as indexed results.
use super::*;
use crate::{explorer::Notice, shortcuts, storage::Store};
use drift_core::v1::{ActionError, FolderVisit, RecentFolders};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub(crate) struct Recent {
    data: RecentFolders,
    store: Option<Store<RecentFolders>>,
    sync: Option<Task<()>>,
    last: i64,
    active_order: Vec<u64>,
    pub(crate) clock: Option<Task<()>>,
    pub(crate) confirm_clear: bool,
    pub(crate) failed: bool,
}

#[derive(Clone)]
enum Change {
    Visit(FolderVisit),
    Remove(Vec<FolderVisit>),
    Clear(i64),
    Refresh,
}

fn path(visit: &FolderVisit) -> Option<PathBuf> {
    platform::decode(visit.path.as_ref()?).map(PathBuf::from)
}

fn key(visit: &FolderVisit) -> Vec<u8> {
    path(visit)
        .as_deref()
        .map(platform::path_key)
        .unwrap_or_default()
}

fn valid(data: &RecentFolders) -> bool {
    data.visits.len() <= RecentFolders::LIMIT
        && data
            .visits
            .iter()
            .all(|v| v.started_at > data.cleared_at && !key(v).is_empty())
        && data
            .visits
            .windows(2)
            .all(|pair| pair[0].started_at >= pair[1].started_at)
}

impl Change {
    fn merge(self, latest: &mut RecentFolders) -> Result<(), ActionError> {
        if !valid(latest) {
            return Err(ActionError::InvalidData);
        }
        self.apply(latest);
        Ok(())
    }

    fn apply(self, data: &mut RecentFolders) {
        match self {
            Self::Visit(visit) => {
                let target = key(&visit);
                if !target.is_empty() {
                    data.record(visit, |v| key(v) == target);
                }
            }
            Self::Remove(visits) => data.visits.retain(|v| !visits.contains(v)),
            Self::Clear(time) => data.clear_through(time),
            Self::Refresh => {}
        }
    }
}

impl Recent {
    pub(crate) fn visits(&self) -> Option<&[FolderVisit]> {
        (!self.failed).then_some(&self.data.visits)
    }

    pub(crate) fn has_entries(&self) -> bool {
        !self.data.visits.is_empty()
    }

    pub(crate) fn load(shortcuts: Option<&shortcuts::Store>) -> Self {
        let Some(source) = shortcuts else {
            return Self::default();
        };
        let mut store = source.sibling("history.pb");
        match store.read(valid) {
            Ok(data) => Self {
                data,
                store: Some(store),
                ..Self::default()
            },
            Err(_) => Self {
                failed: true,
                ..Self::default()
            },
        }
    }

    pub(crate) fn timestamp(&mut self) -> i64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as i64;
        self.last = now.max(self.last.saturating_add(1));
        self.last
    }

    pub(crate) fn activated(&mut self, id: u64, closed: Option<u64>) {
        self.confirm_clear = false;
        self.active_order
            .retain(|old| *old != id && Some(*old) != closed);
        self.active_order.push(id);
    }

    pub(crate) fn tick(&mut self, cx: &Context<Explorer>) {
        if self.clock.is_some() || self.data.visits.is_empty() {
            return;
        }
        self.clock = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }
}

impl Explorer {
    pub(crate) fn is_recent(&self) -> bool {
        self.listings
            .get(&self.session.active_tab_id)
            .is_some_and(crate::listing::Listing::is_history)
    }

    pub(crate) fn record_visit(&mut self, id: u64, started_at: i64, cx: &mut Context<Self>) {
        let Some(path) = self
            .session
            .tab(id)
            .and_then(|t| t.location()?.path_value())
        else {
            return;
        };
        self.change_recents(
            Change::Visit(FolderVisit {
                path: Some(path.into_owned()),
                started_at,
            }),
            cx,
        );
    }

    pub(crate) fn sync_recents(&mut self, cx: &mut Context<Self>) {
        self.change_recents(Change::Refresh, cx);
    }

    pub(crate) fn clear_recents(&mut self, cx: &mut Context<Self>) {
        if !self.recent.confirm_clear {
            self.recent.confirm_clear = true;
            cx.notify();
            return;
        }
        self.recent.confirm_clear = false;
        let time = self.recent.timestamp();
        self.change_recents(Change::Clear(time), cx);
    }

    pub(crate) fn remove_recents(&mut self, cx: &mut Context<Self>) {
        if !self.is_recent() {
            return;
        }
        let visits: Vec<_> = self
            .active()
            .selected_details()
            .filter_map(|detail| {
                Some(FolderVisit {
                    path: Some(platform::encode(detail.path.as_os_str())),
                    started_at: detail.time?,
                })
            })
            .collect();
        if !visits.is_empty() {
            self.change_recents(Change::Remove(visits), cx);
        }
    }

    fn change_recents(&mut self, change: Change, cx: &mut Context<Self>) {
        if !matches!(change, Change::Refresh) {
            change.clone().apply(&mut self.recent.data);
            self.update_recent_results(cx);
        }
        let Some(store) = &mut self.recent.store else {
            return;
        };
        // Only the latest reply is needed. Earlier writes still run in order.
        let reply = store.edit(move |latest| change.merge(latest));
        self.recent.sync = Some(cx.spawn(async move |this, cx| {
            let result = match reply {
                Ok(rx) => rx.recv().await.unwrap_or(Err(ActionError::Interrupted)),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                this.recent.failed = result.is_err();
                match result {
                    Ok(data) if data != this.recent.data => {
                        this.recent.data = data;
                        this.update_recent_results(cx);
                    }
                    Err(_) if this.is_recent() => {
                        this.notify(Notice::Error(text::HISTORY_ERROR), cx)
                    }
                    _ => {}
                }
                cx.notify();
            });
        }));
    }

    fn update_recent_results(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.session.tabs.iter().find(|t| t.recent().is_some()) else {
            return;
        };
        let listing = &self.listings[&tab.id];
        let query = &tab.recent().unwrap().filter;
        // A dormant restored tab materializes only when it is first activated.
        if listing.field.is_some() {
            self.show_recents(tab.id, query.clone(), false, cx);
        }
    }

    pub(super) fn filter_recents(&mut self, id: u64, query: String, cx: &mut Context<Self>) {
        self.recent.confirm_clear = false;
        self.show_recents(id, query, true, cx);
    }

    fn show_recents(&mut self, id: u64, query: String, reset: bool, cx: &mut Context<Self>) {
        let needle = query.trim().to_lowercase();
        let rows: Vec<_> = self
            .recent
            .data
            .visits
            .iter()
            .filter_map(|v| {
                let path = path(v)?;
                if !needle.is_empty() && !path.to_string_lossy().to_lowercase().contains(&needle) {
                    return None;
                }
                Some((
                    path,
                    Some(v.started_at),
                    drift_core::v1::DirectoryEntry {
                        directory: true,
                        ..Default::default()
                    },
                ))
            })
            .collect();
        if self
            .reduce(Action::FilterRecent(drift_core::v1::FilterRecent {
                tab_id: id,
                filter: needle,
            }))
            .is_none()
        {
            return;
        }
        let listing = self.listings.get_mut(&id).unwrap();
        let first_results = listing.rows.is_empty();
        let previous: HashSet<_> = listing.selected_details().map(|d| d.path.clone()).collect();
        let cursor = listing
            .selection
            .cursor
            .and_then(|i| listing.details.entries.get(i as usize))
            .map(|d| d.path.clone());
        listing.set_details(SnapshotId::Query(self.session.last_id), rows.into_iter());
        if reset {
            listing.scroll = Default::default();
        }
        if (reset || first_results)
            && let Some(first) = listing.rows.first()
        {
            listing.select(first.ordinal, false, false);
        } else if !reset {
            let mut selection = listing.selection.clone();
            for (index, detail) in listing.details.entries.iter().enumerate() {
                if previous.contains(&detail.path) {
                    selection.ordinals.push(index as u64);
                }
                if Some(&detail.path) == cursor.as_ref() {
                    selection.cursor = Some(index as u64);
                    selection.anchor = selection.cursor;
                }
            }
            listing.commit_selection(selection);
        }
        if self.session.active_tab_id == id {
            if self.recent.has_entries() {
                self.recent.tick(cx);
            } else {
                self.recent.clock = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn open_recent_folder(
        &mut self,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = platform::path_key(&target);
        let existing = self
            .session
            .tabs
            .iter()
            .filter(|tab| {
                tab.location()
                    .and_then(crate::filesystem::path)
                    .is_some_and(|path| platform::path_key(&path) == key)
            })
            .max_by_key(|tab| self.recent.active_order.iter().position(|id| *id == tab.id))
            .map(|tab| tab.id);
        if let Some(id) = existing {
            self.dispatch(Action::ActivateTab(id), window, cx);
        } else {
            self.dispatch(Action::OpenTab(location(&target)), window, cx);
        }
    }
}

#[test]
fn independent_windows_merge_visits_without_reviving_forgotten_folders() {
    let dir = tempfile::tempdir().unwrap();
    let shortcuts = shortcuts::Store::new(dir.path().join("shortcuts.pb"));
    let mut a = Recent::load(Some(&shortcuts)).store.unwrap();
    let mut b = Recent::load(Some(&shortcuts)).store.unwrap();
    let folder = |name: &str, started_at| FolderVisit {
        path: Some(platform::encode(name.as_ref())),
        started_at,
    };
    let update = |file: &mut Store<RecentFolders>, change: Change| {
        file.edit(move |data| change.merge(data))
            .unwrap()
            .recv_blocking()
            .unwrap()
            .unwrap()
    };
    let old = folder(r"C:\work", 1);
    let new = folder(r"C:\WORK", 3);
    update(&mut a, Change::Visit(old.clone()));
    update(&mut b, Change::Visit(new.clone()));
    update(&mut a, Change::Remove(vec![old]));
    assert_eq!(
        update(&mut b, Change::Visit(folder(r"C:\work", 2))).visits,
        std::slice::from_ref(&new)
    );
    update(&mut a, Change::Remove(vec![new]));
    let other = folder(r"\\server\자료", 4);
    assert_eq!(update(&mut b, Change::Visit(other.clone())).visits, [other]);
    update(&mut a, Change::Clear(6));
    update(&mut b, Change::Visit(folder(r"C:\slow", 5)));
    let reopened = Recent::load(Some(&shortcuts));
    assert!(!reopened.failed && !reopened.has_entries());
}
