//! Query on bounded STA pools. A provider publishes only presentation data;
//! every live choice routes back to the STA that created its session.
use super::*;
use session::Job;
use std::{collections::HashMap, sync::Weak};

use super::cache::Category;

pub(super) struct Provider {
    workers: sta::Pool,
    catalog: Option<Arc<packaged::Catalog>>,
    cache: Arc<Cache>,
}

struct Route {
    send: async_channel::Sender<Job>,
    receive: async_channel::Receiver<Job>,
}

impl Route {
    fn new() -> Self {
        let (send, receive) = async_channel::unbounded();
        Self { send, receive }
    }
}

// A worker must not keep the popup alive while inside an extension.
struct Request {
    place: Invocation,
    query: Arc<Query>,
    actions: Weak<Commands>,
    updates: async_channel::Sender<MenuPage>,
    cache: Arc<Cache>,
    key: Category,
    preview: Vec<(Hint, MenuItem)>,
    id: u64,
}

impl Request {
    fn save(&self, source: Source, hints: Vec<Hint>, complete: bool) {
        if self.updates.is_closed() {
            return;
        }
        if let Some(path) = self.query.single_path() {
            self.cache.save(&self.key, source, path, hints, complete);
        } else {
            self.cache.remember_selection(&self.key, source, hints);
        }
    }

    async fn classic(mut self, route: Route) {
        let Route { send, receive } = route;
        // An explicit preview click is queued before its popup is dismissed.
        if self.updates.is_closed() && receive.is_empty() {
            return;
        }
        let Ok(session) = Session::classic(self.place.owner(), &self.query) else {
            let _ = self
                .updates
                .try_send(MenuPage::failed(self.id, ActionError::Unavailable));
            return;
        };
        if !self.updates.is_closed()
            && let Some(actions) = self.actions.upgrade()
        {
            let hints = session.hints();
            actions.names.read_shortcut(&self.query);
            let mut rows = actions.rows(&hints, Some(0), &send);
            if session.failure.is_none() {
                for (hint, old) in &self.preview {
                    let index = if hint.identity.is_none() {
                        scoped::unique(&hints, hint)
                    } else {
                        prediction::resolve_prediction(hints.iter(), hint)
                    };
                    actions.reconcile(old.choice, index.and_then(|i| rows[i].choice));
                }
            }
            match_classic_rows(&mut self.preview, &hints, &mut rows);
            let page = MenuPage::finished(self.id, rows, session.failure);
            if page.failure().is_none() {
                self.save(Source::Classic, hints.clone(), true);
            }
            if self.updates.try_send(page).is_ok() && session.failure.is_none() {
                self.cache
                    .scoped
                    .learn(&self.key, self.query.clone(), hints);
            }
        }
        drop(send);
        let place = self.place;
        drop(self);
        session.serve(place, receive).await;
    }

    async fn packaged(
        self,
        catalog: Arc<packaged::Catalog>,
        pool: sta::Pool,
        mut routes: HashMap<GUID, Route>,
    ) {
        if self.updates.is_closed() && routes.values().all(|r| r.receive.is_empty()) {
            return;
        }
        let handlers = match catalog.handlers(&self.query) {
            Ok(handlers) => handlers,
            Err(error) => {
                let _ = self.updates.try_send(MenuPage::failed(self.id, error));
                return;
            }
        };
        let batch = Arc::new(Batch::new(self, &handlers));
        if handlers.ids.is_empty() {
            batch.send(&mut batch.state.lock().unwrap());
        }
        for (index, id) in handlers.ids.into_iter().enumerate() {
            let route = routes.remove(&id).unwrap_or_else(Route::new);
            let work = batch.clone();
            if let Err(error) = pool.submit(move || work.load(index, id, route)) {
                batch.publish(index, Err(error));
            }
        }
    }
}

fn match_classic_rows(preview: &mut Vec<(Hint, MenuItem)>, hints: &[Hint], rows: &mut [MenuItem]) {
    for (hint, item) in hints.iter().zip(rows) {
        let Some(index) = preview.iter().position(|(old, _)| old.same_row(hint)) else {
            continue;
        };
        let (_, old) = preview.swap_remove(index);
        if old.preview_slot != 0 {
            // No native identity: keep the new live choice. Only its place in
            // the layout is reusable, never a click on the disabled preview.
            item.preview_slot = old.preview_slot;
        } else if old.enabled && prediction::resolve_prediction(hints.iter(), hint).is_some() {
            item.choice = old.choice;
        }
    }
}

// Only owned data crosses workers. Completion counts lookups, not the lifetime
// of the STA sessions that may later execute a command.
struct Batch {
    request: Request,
    state: Mutex<Progress>,
}

struct Progress {
    rows: Vec<Option<(Hint, MenuItem)>>,
    remaining: usize,
    failure: Option<ActionError>,
    // Retain an unavailable command only as a hint for a future popup.
    unverified: Vec<Hint>,
}

impl Batch {
    fn new(mut request: Request, handlers: &packaged::Handlers) -> Self {
        let mut state = Progress {
            rows: vec![None; handlers.ids.len()],
            remaining: handlers.ids.len(),
            failure: handlers.incomplete.then_some(ActionError::Unavailable),
            unverified: Vec::new(),
        };
        for (hint, item) in request.preview.drain(..) {
            if let Some(index) = handlers
                .ids
                .iter()
                .position(|id| hint.identity == Some(Identity::Packaged(*id)))
            {
                state.rows[index] = Some((hint, item));
            } else if handlers.incomplete {
                state.unverified.push(hint);
            } else if let Some(actions) = request.actions.upgrade() {
                actions.reconcile(item.choice, None);
            }
        }
        Self {
            request,
            state: Mutex::new(state),
        }
    }

    async fn load(self: Arc<Self>, index: usize, id: GUID, route: Route) {
        let Route { send, receive } = route;
        if self.request.updates.is_closed() && receive.is_empty() {
            return;
        }
        let slot = match packaged::load(id, &self.request.query) {
            Ok(Some(slot)) => slot,
            result => {
                self.publish(index, result.map(|_| None));
                return;
            }
        };
        if !self.request.updates.is_closed()
            && let Some(actions) = self.request.actions.upgrade()
        {
            let item = actions.item(&slot.hint, Some(0), &send);
            self.publish(index, Ok(Some((slot.hint.clone(), item))));
        }
        let place = self.request.place;
        drop(send);
        drop(self);
        Session::packaged(slot).serve(place, receive).await;
    }

    fn publish(&self, index: usize, result: Result<Option<(Hint, MenuItem)>, ActionError>) {
        let mut state = self.state.lock().unwrap();
        state.remaining -= 1;
        let previous = state.rows[index].take();
        let changed = previous.is_some() || matches!(result, Ok(Some(_)));
        if let Some((old, preview)) = &previous
            && let Ok(actual) = &result
            && let Some(actions) = self.request.actions.upgrade()
        {
            let live = actual.as_ref().and_then(|(hint, row)| {
                prediction::resolve_prediction(std::iter::once(hint), old)?;
                row.choice
            });
            actions.reconcile(preview.choice, live);
        }
        state.rows[index] = match result {
            Ok(Some((hint, mut item))) => {
                if let Some((old, preview)) = previous
                    && old.unchanged(&hint)
                {
                    item.choice = preview.choice;
                    item.icon = preview.icon;
                }
                Some((hint, item))
            }
            Ok(None) => None,
            Err(error) => {
                state.failure.get_or_insert(error);
                if let Some((hint, _)) = previous {
                    state.unverified.push(hint);
                }
                None
            }
        };
        if changed || state.remaining == 0 {
            self.send(&mut state);
        }
    }

    fn send(&self, state: &mut Progress) {
        if self.request.updates.is_closed() {
            return;
        }
        let pending = state.remaining != 0;
        let mut items = Vec::with_capacity(state.rows.len());
        let mut separator = false;
        for (hint, item) in state.rows.iter().flatten() {
            let mut item = item.clone();
            item.separator_before = !items.is_empty() && (hint.separator || separator);
            separator = hint.after;
            items.push(item);
        }
        // A user may dismiss the popup as soon as the first usable rows
        // arrive. Preserve these hints for that selection while other handlers run.
        if pending && self.request.query.kind == MenuKind::Selection && !items.is_empty() {
            self.request.save(
                Source::Packaged,
                state
                    .rows
                    .iter()
                    .flatten()
                    .map(|(h, _)| h.clone())
                    .collect(),
                false,
            );
        }
        if !pending {
            let mut hints: Vec<_> = state
                .rows
                .drain(..)
                .flatten()
                .map(|(hint, _)| hint)
                .collect();
            hints.append(&mut state.unverified);
            self.request
                .save(Source::Packaged, hints, state.failure.is_none());
        }
        // Even under backpressure the last page contains every confirmed row.
        let page = if pending {
            MenuPage::progress(self.request.id, items)
        } else {
            MenuPage::finished(self.request.id, items, state.failure)
        };
        let _ = self.request.updates.force_send(page);
    }
}

impl Provider {
    pub(super) fn classic(cache: Arc<Cache>) -> Self {
        Self {
            workers: sta::Pool::new("drift-classic", 2),
            catalog: None,
            cache,
        }
    }

    pub(super) fn packaged(cache: Arc<Cache>, catalog: Arc<packaged::Catalog>) -> Self {
        Self {
            workers: sta::Pool::new("drift-packaged", 3),
            catalog: Some(catalog),
            cache,
        }
    }

    pub(super) fn load(
        &self,
        place: Option<Invocation>,
        query: Arc<Query>,
        snapshot: &cache::Preview,
        actions: &Arc<Commands>,
    ) -> Section {
        let id = actions.id;
        let (updates, additional) = async_channel::bounded(1);
        let mut preview = MenuPage::progress(id, vec![]);
        let Some(place) = place else {
            let _ = updates.try_send(MenuPage::failed(id, ActionError::Unavailable));
            return Section {
                preview,
                additional,
            };
        };
        let source = if self.catalog.is_some() {
            Source::Packaged
        } else {
            Source::Classic
        };
        let cached = snapshot.rows(source);
        let mut request = Request {
            key: snapshot.key.clone(),
            preview: Vec::new(),
            place,
            query,
            actions: Arc::downgrade(actions),
            updates: updates.clone(),
            cache: self.cache.clone(),
            id,
        };
        let submitted = if let Some(catalog) = self.catalog.clone() {
            let mut routes = HashMap::new();
            let mut separator = false;
            for hint in cached.iter() {
                let Some(Identity::Packaged(key)) = hint.identity else {
                    continue;
                };
                let route = Route::new();
                let mut item = actions.item(hint, None, &route.send);
                item.separator_before = !preview.items.is_empty() && (separator || hint.separator);
                separator = hint.after;
                request.preview.push((hint.clone(), item.clone()));
                preview.items.push(item);
                routes.insert(key, route);
            }
            let pool = self.workers.clone();
            self.workers
                .submit(move || request.packaged(catalog, pool, routes))
        } else {
            let route = Route::new();
            // A shortcut's target is only available on the worker. Wait for
            // its live key instead of showing a possibly hidden archive row.
            let rows = actions.rows(cached, None, &route.send);
            request.preview = cached
                .iter()
                .cloned()
                .zip(rows)
                .filter(|(_, row)| {
                    !row.visibility_key.is_empty() || !visibility::uncertain_output(&row.label)
                })
                .collect();
            preview.items = request.preview.iter().map(|(_, row)| row.clone()).collect();
            self.workers.submit(move || request.classic(route))
        };
        if let Err(error) = submitted {
            let _ = updates.try_send(MenuPage::failed(id, error));
        }
        Section {
            preview,
            additional,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    // Loads the installed extensions for disposable local files. Never sends
    // an Invoke job. Keep real COM startup and machine-dependent timings opt-in.
    #[test]
    #[ignore = "queries locally installed Explorer extensions"]
    fn native_menu_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(None);
        let catalog = Arc::new(packaged::Catalog::default());
        let workers = sta::Pool::new("drift-test-click", 2);
        let providers = [
            (
                "packaged",
                Provider::packaged(cache.clone(), catalog.clone()),
            ),
            ("classic", Provider::classic(cache.clone())),
        ];
        let mut prior = HashMap::new();
        for id in 1..=7 {
            let ext = if id == 2 { "TXT" } else { "txt" };
            let file = if id == 7 { 1 } else { id };
            let path = dir.path().join(format!("drift-menu-probe-{file}.{ext}"));
            std::fs::write(&path, []).unwrap();
            let query = Arc::new(match id {
                4 => Query {
                    kind: MenuKind::Background,
                    extended: false,
                    items: vec![(dir.path().to_owned(), MenuKind::Background)],
                },
                5 | 6 => {
                    let mut targets = ["drift-menu-probe-1.txt", "drift-menu-probe-2.TXT"]
                        .map(|name| crate::filesystem::item_target(&dir.path().join(name), false));
                    if id == 6 {
                        targets.reverse();
                    }
                    Query::from_items(&targets, false).unwrap()
                }
                _ => Query::from_items(&[crate::filesystem::item_target(&path, false)], false)
                    .unwrap(),
            });
            let (tx, rx) = std::sync::mpsc::channel();
            let start = Instant::now();
            let preview = cache.preview(&query, Locale::english());
            let place = Invocation {
                hwnd: 0,
                at: POINT::default(),
            };
            let plan = execution::Plan {
                place,
                query: query.clone(),
                workers: workers.clone(),
                catalog: catalog.clone(),
                classic: preview.scoped.clone(),
            };
            let actions = Arc::new(Commands::new(id, &query, Some(plan)));
            for &(name, ref provider) in &providers {
                let section = provider.load(Some(place), query.clone(), &preview, &actions);
                assert!(section.preview.items.iter().all(|item| item.provisional
                    && item.choice.is_some_and(|choice| choice.request_id == id)));
                let tx = tx.clone();
                thread::spawn(move || {
                    let mut first = None;
                    let mut rows = None;
                    let mut finished = false;
                    while let Ok(page) = section.additional.recv_blocking() {
                        assert!(!finished);
                        finished = !page.is_pending();
                        first.get_or_insert(start.elapsed());
                        assert_eq!(page.request_id, id);
                        assert!(
                            page.failure().is_none(),
                            "section={name} failure={:?} rows={}",
                            page.failure(),
                            page.items.len()
                        );
                        assert!(
                            page.items
                                .iter()
                                .all(|i| i.choice.is_some_and(|c| c.request_id == id))
                        );
                        for item in &page.items {
                            assert!(!item.settings_label.contains("drift-menu-probe-"));
                            assert!(!item.visibility_key.contains("drift-menu-probe-"));
                            if item.preview_slot != 0 {
                                let old = section
                                    .preview
                                    .items
                                    .iter()
                                    .find(|old| old.preview_slot == item.preview_slot)
                                    .unwrap();
                                assert!(!old.enabled && old.provisional);
                                assert!(item.enabled && !item.provisional);
                                assert_eq!(item.label, old.label);
                                assert_ne!(item.choice, old.choice);
                            }
                        }
                        rows = Some(page.items.len());
                    }
                    assert!(finished);
                    let _ = tx.send((
                        name,
                        section.preview.items.len(),
                        first,
                        rows,
                        start.elapsed(),
                    ));
                });
            }
            drop(tx);
            for _ in &providers {
                let (name, preview, first, rows, total) =
                    rx.recv_timeout(Duration::from_secs(10)).unwrap();
                if id == 1 || id == 5 {
                    prior.insert((id, name), rows.unwrap());
                } else if id == 6 || id == 7 {
                    let original = if id == 6 { 5 } else { 1 };
                    assert_eq!(
                        preview,
                        prior[&(original, name)],
                        "reopening the same target: {name}"
                    );
                }
                eprintln!(
                    "pass {id} {name} preview={preview} rows={} first={:?} total={total:?}",
                    rows.unwrap(),
                    first.unwrap()
                );
            }
        }
    }
    #[test]
    fn only_fresh_choices_can_use_a_slot_without_a_unique_verb() {
        use crate::menu::MenuActions;
        let query = Query {
            kind: MenuKind::File,
            extended: false,
            items: vec![(r"C:\private\example.txt".into(), MenuKind::File)],
        };
        let commands = Commands::new(17, &query, None);
        let route = Route::new();
        let item = |title: &str, verb: Option<&str>| Hint {
            identity: verb.map(|v| Identity::Classic(v.into())),
            label: title.into(),
            enabled: true,
            ..Default::default()
        };
        let hints = [
            item("example.zip 만들기", None),
            item("Tool A", Some("tool")),
            item("Tool B", Some("tool")),
            item("Edit", Some("edit")),
        ];
        let cached = commands.rows(&hints, None, &route.send);
        assert!(MenuPage::progress(17, cached.clone()).valid_for(17));
        for row in &cached[..3] {
            assert!(!row.enabled && row.provisional);
            assert_eq!(
                commands.invoke(row.choice.unwrap()).unwrap_err(),
                ActionError::Disabled
            );
            assert_eq!(row.preview_slot, row.choice.unwrap().token);
        }
        assert!(route.receive.is_empty());
        assert!(cached[3].enabled && cached[3].preview_slot == 0);
        assert_ne!(cached[1].visibility_key, cached[2].visibility_key);
        let mut preview = hints.iter().cloned().zip(cached.iter().cloned()).collect();
        let actual = [
            hints[2].clone(),
            item("other.zip 만들기", None),
            Hint {
                checked: true,
                ..hints[1].clone()
            },
            hints[0].clone(),
            hints[3].clone(),
        ];
        let mut live = commands.rows(&actual, Some(0), &route.send);
        match_classic_rows(&mut preview, &actual, &mut live);
        assert!(MenuPage::finished(17, live.clone(), None).valid_for(17));
        assert_eq!(live[0].preview_slot, cached[2].preview_slot);
        assert_eq!(live[1].preview_slot, 0);
        assert_eq!(live[2].preview_slot, 0);
        assert_eq!(live[3].preview_slot, cached[0].preview_slot);
        assert_ne!(live[3].choice, cached[0].choice);
        assert_eq!(live[4].choice, cached[3].choice);
        let _reply = commands.invoke(live[3].choice.unwrap()).unwrap();
        assert!(matches!(
            route.receive.try_recv(),
            Ok(Job::Invoke(session::Target::Live(3), _))
        ));
        assert!(route.receive.is_empty());
    }

    #[test]
    fn packaged_updates_keep_unanswered_rows_and_confirm_matching_choices() {
        let query = Arc::new(
            Query::from_items(
                &[crate::filesystem::item_target(
                    Path::new(r"C:\example.txt"),
                    false,
                )],
                false,
            )
            .unwrap(),
        );
        let (updates, pages) = async_channel::bounded(1);
        let request = Request {
            place: Invocation {
                hwnd: 0,
                at: POINT::default(),
            },
            key: Category::new(&query, Locale::english()),
            query,
            actions: Weak::new(),
            updates,
            cache: Cache::new(None),
            preview: vec![],
            id: 42,
        };
        let row = |id, token, provisional| {
            let hint = Hint {
                identity: Some(Identity::Packaged(GUID::from_u128(id))),
                enabled: true,
                label: format!("Command {id}"),
                ..Default::default()
            };
            let item = MenuItem {
                choice: Some(MenuChoice {
                    request_id: 42,
                    token,
                }),
                label: hint.label.clone(),
                enabled: true,
                provisional,
                ..Default::default()
            };
            (hint, item)
        };
        let mut request = request;
        request.preview = vec![row(1, 1, true), row(2, 2, true), row(3, 3, true)];
        let batch = Batch::new(
            request,
            &packaged::Handlers {
                ids: (1..=4).map(GUID::from_u128).collect(),
                incomplete: false,
            },
        );
        batch.publish(1, Ok(Some(row(2, 8, false))));
        let first = pages.try_recv().unwrap();
        assert!(first.is_pending());
        assert_eq!(
            first.items,
            [row(1, 1, true).1, row(2, 2, false).1, row(3, 3, true).1]
        );
        // No consumer between replies. A failed handler or queue submission
        // must not replace the confirmed rows with an empty error page.
        batch.publish(3, Ok(Some(row(4, 9, false))));
        batch.publish(0, Ok(None));
        batch.publish(2, Err(ActionError::Unavailable));
        let last = pages.try_recv().unwrap();
        assert!(!last.is_pending());
        assert_eq!(last.failure(), Some(ActionError::Unavailable));
        assert_eq!(last.items, [row(2, 2, false).1, row(4, 9, false).1]);
        let request = &batch.request;
        request.cache.save(
            &request.key,
            Source::Classic,
            request.query.single_path().unwrap(),
            vec![],
            true,
        );
        let snapshot = request.cache.preview(&request.query, Locale::english());
        let hints = snapshot.rows(Source::Packaged);
        let names: Vec<_> = hints.iter().map(|hint| hint.label.as_str()).collect();
        assert_eq!(names, ["Command 2", "Command 4", "Command 3"]);
    }

    #[test]
    fn cache_separates_selection_kind_file_type_and_shift() {
        let key = |kind, path: &str, extended| {
            Category::new(
                &Query {
                    kind,
                    extended,
                    items: vec![(path.into(), kind)],
                },
                Locale::english(),
            )
        };
        assert_eq!(
            key(MenuKind::File, "a.txt", false),
            key(MenuKind::File, "b.TXT", false)
        );
        assert_ne!(
            key(MenuKind::File, "a.txt", false),
            key(MenuKind::File, "b.exe", false)
        );
        assert_ne!(
            key(MenuKind::Folder, "dir", false),
            key(MenuKind::Background, "dir", false)
        );
        assert_ne!(
            key(MenuKind::Folder, "dir", false),
            key(MenuKind::Folder, "dir", true)
        );
    }
}
