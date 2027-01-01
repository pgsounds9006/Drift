use super::*;
use crate::{index::analysis, storage};
use gpui_kit::{App, Global};
use std::{cell::RefCell, rc::Rc, thread};

pub(crate) struct Service {
    #[cfg(feature = "onboarding")]
    offered: std::cell::Cell<bool>,
    publication: Rc<RefCell<Publication>>,
    commands: async_channel::Sender<Request>,
}

impl Global for Service {}

#[cfg(test)]
pub(crate) struct TestRequests(pub async_channel::Receiver<Request>);

#[cfg(test)]
impl TestRequests {
    pub fn try_recv(&self) -> Result<Command, async_channel::TryRecvError> {
        self.answer(Ok(0))
    }

    pub fn answer(
        &self,
        result: Result<u64, Problem>,
    ) -> Result<Command, async_channel::TryRecvError> {
        let Request::Submit(edit, reply) = self.0.try_recv()? else {
            panic!("expected a settings request")
        };
        command::respond(reply, result);
        Ok(edit)
    }
}

#[cfg(test)]
impl State {
    pub fn advance_revision(&mut self) {
        self.configuration.revision += 1;
        self.status.configuration_revision = self.configuration.revision;
    }

    pub fn add_location(&mut self, key: Uuid, folder: PathBuf) {
        let loc = Location {
            id: key.as_bytes().to_vec(),
            root: Some(encode(&folder)),
            enabled: true,
            recursive: true,
            refresh: Some(configuration::automatic()),
            retain_when_disconnected: true,
            ..Default::default()
        };
        self.push_report(
            &loc,
            Scope {
                registration_id: loc.id.clone(),
                verified_count: Some(42),
                watching: true,
                ..Default::default()
            },
            None,
        );
        self.configuration.registrations.push(loc);
    }
}

impl Service {
    #[cfg(test)]
    pub fn fixture(cx: &mut App, folder: PathBuf) -> TestRequests {
        let (commands, rx) = async_channel::unbounded();
        let mut state = State {
            loaded: true,
            configuration: IndexConfiguration {
                introduction_seen: true,
                ..configuration::empty()
            },
            storage: PathBuf::from(r"C:\Cache"),
            ..Default::default()
        };
        state.add_location(Uuid::nil(), folder);
        cx.set_global(Self {
            #[cfg(feature = "onboarding")]
            offered: Default::default(),
            publication: Rc::new(RefCell::new(state.into())),
            commands,
        });
        TestRequests(rx)
    }

    #[cfg(all(test, feature = "onboarding"))]
    pub fn offer_fixture(cx: &mut App, change: impl FnOnce(&mut State)) {
        let mut state = cx.global_mut::<Self>().publication.borrow_mut();
        state.configuration.introduction_seen = false;
        state.fixed_roots = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        change(&mut state);
    }

    // Only one window may prompt, even before the choice reaches disk or
    // if the configuration directory is temporarily unwritable.
    #[cfg(feature = "onboarding")]
    pub fn claim_introduction(&self) -> bool {
        !self.offered.replace(true)
    }

    pub fn start(cx: &mut App) {
        let Some(base) = storage::cache_dir().map(|dir| dir.join("Index")) else {
            return;
        };
        let Ok((updates, _worker)) = Self::connect(cx, base) else {
            return;
        };
        cx.spawn(async move |cx| {
            while let Ok(state) = updates.recv().await {
                cx.update(|cx| {
                    if cx.has_global::<Service>() {
                        cx.global_mut::<Self>().publish(state);
                    }
                });
            }
        })
        .detach();
        cx.on_app_quit(|cx| {
            cx.remove_global::<Service>();
            async {}
        })
        .detach();
    }

    pub(crate) fn connect(
        cx: &mut App,
        base: PathBuf,
    ) -> std::io::Result<(async_channel::Receiver<Publication>, thread::JoinHandle<()>)> {
        let (commands, rx) = async_channel::unbounded();
        let (publish, updates) = async_channel::unbounded();
        let initial = State {
            storage: base.clone(),
            ..Default::default()
        };
        let worker = thread::Builder::new()
            .name("drift-index".into())
            .spawn(move || run(base, rx, publish))?;
        cx.set_global(Self {
            #[cfg(feature = "onboarding")]
            offered: Default::default(),
            publication: Rc::new(RefCell::new(initial.into())),
            commands,
        });
        Ok((updates, worker))
    }

    pub(crate) fn publish(&mut self, mut next: Publication) {
        let mut previous = self.publication.borrow_mut();
        next.state.search_revision =
            previous.search_revision + u64::from(!previous.same_search(&next));
        next.state.retired_through = if next.search_revision != previous.search_revision
            && !previous.retains_sources(&next)
        {
            previous.search_revision
        } else {
            previous.retired_through
        };
        *previous = next;
    }

    #[cfg(test)]
    pub fn fixture_publication(&self) -> Publication {
        self.publication.borrow().clone()
    }

    pub fn provider(cx: &App) -> Option<Rc<crate::search::Provider>> {
        let service = cx.try_global::<Self>()?;
        let state = service.publication.clone();
        let commands = service.commands.clone();
        Some(crate::search::Provider::new("drift-index", move || {
            state.borrow().published().worker(commands.clone())
        }))
    }

    pub fn submit(
        cx: &App,
        mut edit: Command,
    ) -> impl Future<Output = Result<u64, Problem>> + use<> {
        let enqueue = || {
            let service = cx.try_global::<Self>()?;
            let state = service.publication.borrow();
            if edit.expected_revision.is_none()
                && state.loaded
                && !matches!(
                    edit.action,
                    Some(Edit::Sync(_) | Edit::Rebuild(_) | Edit::Retry(_))
                )
            {
                edit.expected_revision = Some(state.configuration.revision);
            }
            let (request, reply) = Request::new(edit);
            service.commands.try_send(request).ok()?;
            Some(reply)
        };
        let reply = enqueue();
        async move { command::receive(reply.ok_or(Problem::Storage)?).await }
    }

    pub fn state(&self) -> std::cell::Ref<'_, State> {
        std::cell::Ref::map(self.publication.borrow(), |publication| &publication.state)
    }

    pub fn progress(&self, id: Uuid) -> Option<usize> {
        self.publication.borrow().progress(id)
    }

    pub fn usage(&self, path: &std::path::Path, previous: Option<&Source>) -> Option<Usage> {
        self.publication.borrow().usage(path, previous)
    }

    fn analysis_source(
        cx: &App,
    ) -> impl Fn(&std::path::Path) -> Option<Arc<Mutex<LocalIndex>>> + use<> {
        let state = cx
            .try_global::<Self>()
            .map(|service| service.publication.clone());
        move |path| {
            let publication = state.as_ref()?.borrow();
            let location = publication.locations().find(|l| path.starts_with(l.root))?;
            publication.indexes.get(&location.id)?.upgrade()
        }
    }

    pub fn analyzer(cx: &App) -> Box<analysis::Analyze> {
        let lookup = Self::analysis_source(cx);
        Box::new(move |request| {
            let source = request
                .folders
                .first()
                .and_then(|target| target.path.as_ref())
                .and_then(absolute)
                .and_then(|path| lookup(&path));
            match source {
                Some(index) => analysis::start_with_index(request, Some(index)),
                None => analysis::start(request),
            }
        })
    }

    pub fn analysis_files(cx: &App) -> Box<analysis::files::Read> {
        let lookup = Self::analysis_source(cx);
        Box::new(move |request| {
            let source = request
                .revision
                .as_ref()
                .and(request.path.as_ref())
                .and_then(absolute)
                .and_then(|path| lookup(&path));
            analysis::files::start(request, source)
        })
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Providers may still hold senders while their windows are closing.
        self.commands.close();
        for progress in self.publication.borrow().reading.values() {
            progress.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

fn run(
    base: PathBuf,
    rx: async_channel::Receiver<Request>,
    tx: async_channel::Sender<Publication>,
) {
    let disks = std::cell::OnceCell::new();
    let publish = |mut state: Publication| {
        if cfg!(feature = "onboarding") && state.loaded && !state.configuration.introduction_seen {
            state.state.fixed_roots = disks.get_or_init(platform::index::fixed_roots).clone();
        }
        tx.try_send(state).is_ok()
    };
    // Leave the registry, databases and watchers absent until the user opts in.
    let mut first = None;
    if !configuration::exists(&base) {
        if !publish(
            State {
                loaded: true,
                configuration: configuration::empty(),
                storage: base.clone(),
                ..Default::default()
            }
            .into(),
        ) {
            return;
        }
        let Ok(command) = rx.recv_blocking() else {
            return;
        };
        first = Some(command);
    }

    let mut manager = loop {
        match Manager::open(base.clone()) {
            Ok(manager) => break manager,
            Err(problem) => {
                if !publish(
                    State {
                        storage: base.clone(),
                        unavailable: Some(problem),
                        ..Default::default()
                    }
                    .into(),
                ) {
                    return;
                }
                // Fail the individual request too. A retry opens the profile anew.
                if let Some(Request::Submit(_, reply)) = first.take() {
                    command::respond(reply, Err(problem));
                }
                loop {
                    match rx.recv_blocking() {
                        Ok(
                            request @ Request::Submit(
                                Command {
                                    action: Some(Edit::Retry(_)),
                                    ..
                                },
                                _,
                            ),
                        ) => {
                            first = Some(request);
                            break;
                        }
                        Ok(Request::Submit(_, reply)) => command::respond(reply, Err(problem)),
                        Ok(Request::Revoke(..)) => {}
                        Err(_) => return,
                    }
                }
            }
        }
    };
    if let Some(Request::Submit(command, reply)) = first {
        command::respond(reply, manager.apply(command));
    }
    dispatch::Dispatch::new().run(&mut manager, &rx, &publish);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, process, time::Instant};

    fn collect(
        manager: &mut Manager,
        key: Uuid,
        work: Work,
        commands: &async_channel::Receiver<Request>,
        publish: &dyn Fn(Publication) -> bool,
    ) {
        manager.enqueue(key, work, false);
        dispatch::Dispatch::for_test(manager).run(manager, commands, &|state| {
            state.status.busy && publish(state)
        });
    }

    fn block_reader(
        index: Arc<Mutex<LocalIndex>>,
    ) -> (std::sync::mpsc::Sender<()>, thread::JoinHandle<()>) {
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let gate = thread::spawn(move || {
            let _lock = index.lock().unwrap();
            ready.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        waiting.recv().unwrap();
        (release, gate)
    }

    #[test]
    fn a_busy_reader_cannot_block_the_first_choice_or_search_filters() {
        use drift_core::v1::IndexNameRules;

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("index");
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), [1]).unwrap();
        let mut manager = Manager::open(base.clone()).unwrap();
        manager.apply(command::add(&root)).unwrap();
        let (key, work) = manager.queue.pop_front().unwrap();
        let (send, commands) = async_channel::unbounded();
        collect(&mut manager, key, work, &commands, &|_| true);
        let index = manager.live[&key].clone();
        let revision = manager.current_revision(key).unwrap().clone();

        // Hold the previous tree exactly where a long reconciliation waits.
        // Only the accepted edit can release it. A deadline bounds a regression.
        let (release, gate) = block_reader(index);
        send.try_send(Request::new(command::introduce(vec![])).0)
            .unwrap();
        send.try_send(
            Request::new(command::rules(
                None,
                IndexRules {
                    search: Some(IndexNameRules {
                        exclude_files: vec!["*.txt".to_owned()],
                        ..Default::default()
                    }),
                    collection: None,
                },
            ))
            .0,
        )
        .unwrap();
        collect(&mut manager, key, Work::Refresh, &commands, &|state| {
            if state.configuration.common.is_some() {
                assert!(state.status.busy);
                assert!(state.configuration.introduction_seen);
                release.send(()).unwrap();
            }
            true
        });
        gate.join().unwrap();
        assert!(manager.queue.is_empty());
        assert_eq!(manager.state().status.locations[0].verified_count, Some(1));
        assert_eq!(
            manager.current_revision(key).unwrap().scope_id,
            revision.scope_id
        );
        drop(manager);
        let mut restored = Manager::open(base).unwrap();
        assert!(restored.catalog.profile.introduction_seen);
        assert!(restored.catalog.profile.common.is_some());
        assert_eq!(restored.catalog.profile.registrations.len(), 1);
        assert_eq!(
            restored.apply(command::introduce(vec![])),
            Err(Problem::StaleRevision)
        );
    }

    #[test]
    fn revoked_results_disappear_before_a_blocked_reader_exits() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        let mut manager = Manager::open(tmp.path().join("index")).unwrap();
        manager.apply(command::add(&root)).unwrap();
        let (key, work) = manager.queue.pop_front().unwrap();
        let (send, commands) = async_channel::unbounded();
        collect(&mut manager, key, work, &commands, &|_| true);
        let index = manager.live[&key].clone();
        let revision = manager.current_revision(key).unwrap().clone();
        let observed = Arc::downgrade(&index);
        let (release, gate) = block_reader(index);
        let reason = Problem::Folder(DirectoryError::AccessDenied);
        send.try_send(Request::Revoke(key, observed, revision, reason))
            .unwrap();
        // The scan can return only after the manager has withdrawn the old page.
        collect(&mut manager, key, Work::Refresh, &commands, &|state| {
            if state.status.locations[0].verified_count.is_none() {
                assert_eq!(state.locations().next().unwrap().problem, Some(reason));
                release.send(()).unwrap();
            }
            true
        });
        gate.join().unwrap();
        assert!(!manager.catalog.file(key).exists());
    }

    #[test]
    fn later_persists_without_starting_collection_or_creating_a_database() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("index");
        let mut manager = Manager::open(base.clone()).unwrap();
        manager
            .apply(command::at(0, command::introduce(vec![])))
            .unwrap();
        drop(manager);
        let restored = Manager::open(base).unwrap();
        let state = restored.state();
        assert!(state.configuration.introduction_seen);
        assert!(state.configuration.registrations.is_empty());
        assert!(restored.queue.is_empty());
        assert_eq!(state.disk_bytes, 0);
        assert!(restored.next_wakeup().is_none());
    }

    // A separate copy of this same test binary exits without unwinding SQLite.
    // All of its writes are under a fresh child of the parent's temporary dir.
    #[test]
    fn worker_recovers_after_exit_mid_transaction() {
        const CHILD: &str = "DRIFT_INDEX_TEST_CHILD";
        if env::var_os(CHILD).is_some() {
            let home = env::current_dir().unwrap().join("writer");
            fs::create_dir(&home).unwrap();
            let root = home.join("docs");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("first"), [1]).unwrap();
            let mut m = Manager::open(home.join("cache")).unwrap();
            m.apply(command::add(&root)).unwrap();
            let (key, work) = m.queue.pop_front().unwrap();
            m.process(key, work, Arc::default(), &|_| true);
            let scope = m.live[&key]
                .lock()
                .unwrap()
                .engine
                .revision()
                .scope_id
                .clone();
            fs::write(home.join("scope"), scope).unwrap();
            let db = rusqlite::Connection::open(m.catalog.file(key)).unwrap();
            db.execute_batch("BEGIN IMMEDIATE; DELETE FROM entries; DELETE FROM head;")
                .unwrap();
            db.cache_flush().unwrap();
            process::exit(73);
        }
        let tmp = tempfile::tempdir().unwrap();
        let child = process::Command::new(env::current_exe().unwrap())
            .current_dir(tmp.path())
            .env(CHILD, "1")
            .args(["worker_recovers_after_exit_mid_transaction", "--nocapture"])
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(73),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );

        let home = tmp.path().join("writer");
        fs::write(home.join("docs/second"), [2]).unwrap();
        let expected = fs::read(home.join("scope")).unwrap();
        let (commands, rx) = async_channel::unbounded();
        let (publish, updates) = async_channel::unbounded();
        let worker = thread::spawn(move || run(home.join("cache"), rx, publish));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "worker did not finish recovery");
            match updates.try_recv() {
                Ok(state) => {
                    assert_eq!(state.unavailable, None);
                    assert_eq!(state.storage_problem, None);
                    let location = state.locations().next().unwrap();
                    assert_eq!(location.problem, None);
                    if let Some(live) = state.indexes.get(&location.id).and_then(Weak::upgrade) {
                        assert_eq!(live.lock().unwrap().engine.revision().scope_id, expected);
                        assert_eq!(location.report.verified_count, Some(2));
                        break;
                    }
                    assert!(location.report.verified_count.is_none());
                }
                Err(async_channel::TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
                Err(_) => panic!("index worker disconnected"),
            }
        }
        drop(commands);
        worker.join().unwrap();
    }
}
