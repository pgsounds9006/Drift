use super::*;
use crate::{index::analysis, storage};
use gpui_kit::{App, Global};
use std::{cell::RefCell, rc::Rc, thread};

pub(crate) struct Service {
    #[cfg(feature = "onboarding")]
    offered: std::cell::Cell<bool>,
    state: Rc<RefCell<State>>,
    commands: async_channel::Sender<Command>,
}

impl Global for Service {}

impl Service {
    #[cfg(test)]
    pub fn fixture(cx: &mut App, folder: PathBuf) -> async_channel::Receiver<Command> {
        let (commands, rx) = async_channel::unbounded();
        let state = State {
            loaded: true,
            configuration: IndexConfiguration {
                introduction_seen: true,
                ..configuration::empty()
            },
            storage: PathBuf::from(r"C:\Cache"),
            locations: vec![Status {
                id: Uuid::nil(),
                root: folder,
                excluded: Vec::new(),
                enabled: true,
                refresh: configuration::automatic(),
                recursive: true,
                retain: true,
                hidden: vec![],
                watching: true,
                next_scan: None,
                queued: false,
                observation: Observation {
                    count: Some(42),
                    ..Default::default()
                },
            }],
            ..Default::default()
        };
        cx.set_global(Self {
            #[cfg(feature = "onboarding")]
            offered: Default::default(),
            state: Rc::new(RefCell::new(state)),
            commands,
        });
        rx
    }

    #[cfg(all(test, feature = "onboarding"))]
    pub fn offer_fixture(cx: &mut App, change: impl FnOnce(&mut State)) {
        let mut state = cx.global_mut::<Self>().state.borrow_mut();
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
    ) -> std::io::Result<(async_channel::Receiver<State>, thread::JoinHandle<()>)> {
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
            state: Rc::new(RefCell::new(initial)),
            commands,
        });
        Ok((updates, worker))
    }

    pub(crate) fn publish(&mut self, mut state: State) {
        let mut previous = self.state.borrow_mut();
        state.search_revision = previous.search_revision + u64::from(!previous.same_search(&state));
        state.retired_through = if state.search_revision != previous.search_revision
            && !previous.retains_sources(&state)
        {
            previous.search_revision
        } else {
            previous.retired_through
        };
        *previous = state;
    }

    pub fn provider(cx: &App) -> Option<Rc<crate::search::Provider>> {
        let service = cx.try_global::<Self>()?;
        let state = service.state.clone();
        let commands = service.commands.clone();
        Some(crate::search::Provider::new("drift-index", move || {
            state.borrow().published().worker(commands.clone())
        }))
    }

    pub fn send(cx: &App, command: Command) {
        let Some(service) = cx.try_global::<Self>() else {
            return;
        };
        let state = service.state.borrow();
        let command = if state.loaded
            && !matches!(
                command,
                Command::At(..) | Command::Sync(_) | Command::Rebuild(_) | Command::Retry
            ) {
            Command::At(state.configuration.revision, Box::new(command))
        } else {
            command
        };
        let _ = service.commands.try_send(command);
    }

    pub fn state(&self) -> std::cell::Ref<'_, State> {
        self.state.borrow()
    }

    fn analysis_source(
        cx: &App,
    ) -> impl Fn(&std::path::Path) -> Option<Arc<Mutex<LocalIndex>>> + use<> {
        let state = cx.try_global::<Self>().map(|service| service.state.clone());
        move |path| {
            state
                .as_ref()?
                .borrow()
                .locations
                .iter()
                .find(|l| path.starts_with(&l.root))
                .and_then(|l| l.observation.index.upgrade())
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
                .and_then(|_| lookup(&request.path));
            analysis::files::start(request, source)
        })
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Providers may still hold senders while their windows are closing.
        self.commands.close();
        if let Some((_, progress)) = &self.state.borrow().reading {
            progress.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

fn run(base: PathBuf, rx: async_channel::Receiver<Command>, tx: async_channel::Sender<State>) {
    let disks = std::cell::OnceCell::new();
    let publish = |mut state: State| {
        if cfg!(feature = "onboarding") && state.loaded && !state.configuration.introduction_seen {
            state.fixed_roots = disks.get_or_init(platform::index::fixed_roots).clone();
        }
        tx.try_send(state).is_ok()
    };
    // Leave the registry, databases and watchers absent until the user opts in.
    let mut first = None;
    if !configuration::exists(&base) {
        if !publish(State {
            loaded: true,
            configuration: configuration::empty(),
            storage: base.clone(),
            ..Default::default()
        }) {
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
                if !publish(State {
                    storage: base.clone(),
                    unavailable: Some(problem),
                    ..Default::default()
                }) {
                    return;
                }
                // Never replay a command issued against an unavailable profile.
                first = None;
                loop {
                    match rx.recv_blocking() {
                        Ok(Command::Retry) => break,
                        Ok(_) => continue,
                        Err(_) => return,
                    }
                }
            }
        }
    };
    if first.is_none() && !publish(manager.state()) {
        return;
    }
    loop {
        // Drain control requests between locations. No periodic UI refresh
        // or polling when disabled, paused, or using manual locations only.
        let command = if first.is_some() {
            first.take()
        } else if !manager.queue.is_empty() {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(async_channel::TryRecvError::Empty) => None,
                Err(_) => return,
            }
        } else if let Some(timeout) = manager.next_wakeup() {
            match smol::block_on(smol::future::or(
                async { rx.recv().await.map(Some) },
                async {
                    smol::Timer::after(timeout).await;
                    Ok(None)
                },
            )) {
                Ok(Some(c)) => Some(c),
                Ok(None) => {
                    if !manager.tick() {
                        continue;
                    }
                    None
                }
                Err(_) => return,
            }
        } else {
            match rx.recv_blocking() {
                Ok(c) => Some(c),
                Err(_) => return,
            }
        };
        if let Some(command) = command {
            manager.problem = manager.apply(command).err();
        } else if let Some((key, work)) = manager.queue.pop_front() {
            first = collect(&mut manager, key, work, &rx, &publish);
            if first.is_some() {
                continue;
            }
        }
        if !publish(manager.state()) {
            return;
        }
    }
}

// A single reader owns collection and its SQLite connection. The manager
// stays responsive to the welcome dialog, policy and revocation requests
// even when the reader is waiting on a slow share.
fn collect(
    manager: &mut Manager,
    key: Uuid,
    work: Work,
    commands: &async_channel::Receiver<Command>,
    publish: &dyn Fn(State) -> bool,
) -> Option<Command> {
    let progress = Arc::new(Progress::default());
    let mut deferred = None;
    manager.collect(key, work, progress.clone(), |manager, scan| {
        if !publish(manager.state()) {
            return Err(Problem::Cancelled);
        }
        thread::scope(|scope| {
            let (send, reports) = async_channel::bounded(1);
            let worker = thread::Builder::new()
                .name("drift-index-read".into())
                .spawn_scoped(scope, move || {
                    scan.run(|item| send.send_blocking(item).is_ok())
                })?;
            let mut revoked = None;
            loop {
                let event = smol::block_on(smol::future::or(
                    async { Ok(reports.recv().await) },
                    async { Err(commands.recv().await) },
                ));
                match event {
                    Ok(Ok(item)) => {
                        manager.observations.insert(key, item);
                    }
                    Ok(Err(_)) => return worker.join().unwrap_or(Err(Problem::Storage)),
                    Err(Err(_)) => break,
                    Err(Ok(command)) => {
                        if let Command::Revoke(id, rev, reason) = &command
                            && *id == key
                            && manager.current_revision(key) == Some(rev)
                        {
                            revoked = Some(*reason);
                            break;
                        }
                        if command.interrupts(key, &manager.catalog.profile) {
                            deferred = Some(command);
                            break;
                        }
                        manager.problem = manager.change(command).err();
                    }
                }
                if !publish(manager.state()) {
                    break;
                }
            }
            progress.cancelled.store(true, Ordering::Relaxed);
            reports.close();
            // A blocked OS read may outlive the right to display this scope.
            if let Some(last) = manager.observations.get_mut(&key)
                && last.snapshot.is_some()
            {
                last.stop();
                last.problem = revoked;
                publish(manager.state());
            }
            // No policy edit can remove a database until its writer has exited.
            let _ = worker.join();
            Err(revoked.unwrap_or(Problem::Cancelled))
        })
    });
    manager.resume();
    deferred
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, process, time::Instant};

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
        manager.apply(Command::Add(root)).unwrap();
        let (key, work) = manager.queue.pop_front().unwrap();
        let (send, commands) = async_channel::unbounded();
        collect(&mut manager, key, work, &commands, &|_| true);
        let index = manager.live[&key].clone();
        let revision = manager.current_revision(key).unwrap().clone();

        // Hold the previous tree exactly where a long reconciliation waits.
        // Only the accepted edit can release it. A deadline bounds a regression.
        let (release, gate) = block_reader(index);
        send.try_send(Command::Introduce(vec![])).unwrap();
        send.try_send(Command::Rules(
            None,
            Box::new(IndexRules {
                search: Some(IndexNameRules {
                    exclude_files: vec!["*.txt".to_owned()],
                    ..Default::default()
                }),
                collection: None,
            }),
        ))
        .unwrap();
        let deferred = collect(&mut manager, key, Work::Refresh, &commands, &|state| {
            if state.configuration.common.is_some() {
                assert!(state.busy());
                assert!(state.configuration.introduction_seen);
                release.send(()).unwrap();
            }
            true
        });
        gate.join().unwrap();
        assert!(deferred.is_none());
        assert!(manager.queue.is_empty());
        assert_eq!(manager.state().locations[0].count(), 1);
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
            restored.apply(Command::Introduce(vec![])),
            Err(Problem::StaleRevision)
        );
    }

    #[test]
    fn revoked_results_disappear_before_a_blocked_reader_exits() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        let mut manager = Manager::open(tmp.path().join("index")).unwrap();
        manager.apply(Command::Add(root)).unwrap();
        let (key, work) = manager.queue.pop_front().unwrap();
        let (send, commands) = async_channel::unbounded();
        collect(&mut manager, key, work, &commands, &|_| true);
        let index = manager.live[&key].clone();
        let revision = manager.current_revision(key).unwrap().clone();
        let (release, gate) = block_reader(index);
        let reason = Problem::Folder(DirectoryError::AccessDenied);
        send.try_send(Command::Revoke(key, revision, reason))
            .unwrap();
        // The scan can return only after the manager has withdrawn the old page.
        collect(&mut manager, key, Work::Refresh, &commands, &|state| {
            if !state.locations[0].verified() {
                assert_eq!(state.locations[0].problem(), Some(reason));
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
            .apply(Command::At(0, Box::new(Command::Introduce(vec![]))))
            .unwrap();
        drop(manager);
        let restored = Manager::open(base).unwrap();
        let state = restored.state();
        assert!(state.configuration.introduction_seen);
        assert!(state.locations.is_empty());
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
            m.apply(Command::Add(root)).unwrap();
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
                    assert_eq!(state.problem, None);
                    let location = &state.locations[0];
                    assert_eq!(location.problem(), None);
                    if let Some(live) = location.observation.index.upgrade() {
                        assert_eq!(live.lock().unwrap().engine.revision().scope_id, expected);
                        assert_eq!(location.count(), 2);
                        break;
                    }
                    assert!(!location.verified());
                }
                Err(async_channel::TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
                Err(_) => panic!("index worker disconnected"),
            }
        }
        drop(commands);
        worker.join().unwrap();
    }
}
