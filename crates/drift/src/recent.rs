//! Visits are merged across windows. Filtering is local, including when
//! there is no index provider. Tab activation never writes a visit.
use crate::{
    explorer::Explorer, feedback::Notice, filesystem::location, localization::text, platform,
    shortcuts, storage::Store,
};
use drift_core::v1::{ActionError, FolderVisit, RecentFolders, event::Action};
use gpui_kit::{Context, Task, Window};
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(crate) struct Recent {
    data: RecentFolders,
    store: Option<Store<RecentFolders>>,
    sync: Option<Task<()>>,
    last: i64,
    clock: Option<Task<()>>,
    confirm_clear: bool,
    failed: bool,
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

    pub(crate) fn failed(&self) -> bool {
        self.failed
    }

    pub(crate) fn confirming_clear(&self) -> bool {
        self.confirm_clear
    }

    pub(crate) fn cancel_clear(&mut self) -> bool {
        std::mem::take(&mut self.confirm_clear)
    }

    fn request_clear(&mut self) -> Option<Change> {
        if self.cancel_clear() {
            Some(Change::Clear(self.timestamp()))
        } else {
            self.confirm_clear = true;
            None
        }
    }

    pub(crate) fn leave(&mut self) {
        self.clock = None;
        self.cancel_clear();
    }

    pub(crate) fn tick(&mut self, cx: &Context<Explorer>) {
        if !self.has_entries() {
            self.clock = None;
            return;
        }
        if self.clock.is_some() {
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

    // Publish local edits immediately. A refresh waits for disk and only
    // repaints the listing when another window has changed the data.
    fn apply(&mut self, change: Change, cx: &Context<Explorer>) -> bool {
        let publish = !matches!(change, Change::Refresh);
        let Some(store) = &mut self.store else {
            change.apply(&mut self.data);
            return publish;
        };
        if publish {
            change.clone().apply(&mut self.data);
        }
        // Only the latest reply is needed. Earlier writes still run in order.
        let reply = store.edit(move |latest| change.merge(latest));
        self.sync = Some(cx.spawn(async move |this, cx| {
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
        publish
    }

    fn matching(&self, needle: &str) -> impl Iterator<Item = (PathBuf, i64)> {
        self.data.visits.iter().filter_map(move |visit| {
            let path = path(visit)?;
            if !needle.is_empty() && !path.to_string_lossy().to_lowercase().contains(needle) {
                return None;
            }
            Some((path, visit.started_at))
        })
    }
}

impl Explorer {
    pub(crate) fn is_recent(&self) -> bool {
        self.tabs
            .listing(self.tabs.active_id())
            .is_some_and(crate::listing::Listing::is_history)
    }

    pub(crate) fn record_visit(&mut self, id: u64, started_at: i64, cx: &mut Context<Self>) {
        let Some(path) = self
            .tabs
            .state()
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
        if let Some(change) = self.recent.request_clear() {
            self.change_recents(change, cx);
        } else {
            cx.notify();
        }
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
        if self.recent.apply(change, cx) {
            self.update_recent_results(cx);
        }
    }

    fn update_recent_results(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.ordered().iter().find(|t| t.recent().is_some()) else {
            return;
        };
        let listing = self.tabs.listing(tab.id).unwrap();
        let query = &tab.recent().unwrap().filter;
        // A dormant restored tab materializes only when it is first activated.
        if listing.field.is_some() {
            self.show_recents(tab.id, query.clone(), false, cx);
        }
    }

    pub(crate) fn filter_recents(&mut self, id: u64, query: String, cx: &mut Context<Self>) {
        self.recent.cancel_clear();
        self.show_recents(id, query.trim().to_lowercase(), true, cx);
    }

    fn show_recents(&mut self, id: u64, needle: String, reset: bool, cx: &mut Context<Self>) {
        let Some((snapshot, listing)) = self.tabs.filter_recent(id, needle.clone()) else {
            return;
        };
        listing.set_visits(snapshot, self.recent.matching(&needle), reset);
        if self.tabs.active_id() == id {
            self.recent.tick(cx);
        }
        cx.notify();
    }

    pub(crate) fn open_recent_folder(
        &mut self,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.tabs.last_active_folder(&target) {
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
