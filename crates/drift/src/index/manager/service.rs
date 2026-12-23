use super::*;
use crate::{index::analysis, storage};
use gpui_kit::{App, Global};
use std::{cell::RefCell, rc::Rc, sync::mpsc, thread};

pub(crate) struct Service {
    state: Rc<RefCell<State>>,
    commands: mpsc::Sender<Command>,
}

impl Global for Service {}

impl Service {
    #[cfg(test)]
    pub fn fixture(cx: &mut App, folder: PathBuf) -> mpsc::Receiver<Command> {
        let (commands, rx) = mpsc::channel();
        let state = State {
            storage: PathBuf::from(r"C:\Cache"),
            locations: vec![Status {
                id: Uuid::nil(),
                root: folder,
                excluded: Vec::new(),
                enabled: true,
                schedule: Schedule::Automatic,
                queued: false,
                observation: Observation {
                    count: Some(42),
                    ..Default::default()
                },
            }],
            ..Default::default()
        };
        cx.set_global(Self {
            state: Rc::new(RefCell::new(state)),
            commands,
        });
        rx
    }

    pub fn start(cx: &mut App) {
        let Some(base) = storage::cache_dir().map(|dir| dir.join("Index")) else {
            return;
        };
        let (commands, rx) = mpsc::channel();
        let (publish, updates) = async_channel::unbounded();
        let initial = State {
            storage: base.clone(),
            ..Default::default()
        };
        if thread::Builder::new()
            .name("drift-index".into())
            .spawn(move || run(base, rx, publish))
            .is_err()
        {
            return;
        }
        cx.set_global(Self {
            state: Rc::new(RefCell::new(initial)),
            commands,
        });
        cx.spawn(async move |cx| {
            while let Ok(state) = updates.recv().await {
                cx.update(|cx| {
                    if cx.has_global::<Service>() {
                        *cx.global_mut::<Service>().state.borrow_mut() = state;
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

    pub fn send(cx: &App, command: Command) {
        let Some(service) = cx.try_global::<Self>() else {
            return;
        };
        if let Some((current, progress)) = &service.state.borrow().reading
            && command.interrupts(*current)
        {
            progress.cancelled.store(true, Ordering::Relaxed);
        }
        let _ = service.commands.send(command);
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
        if let Some((_, progress)) = &self.state.borrow().reading {
            progress.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

fn run(base: PathBuf, rx: mpsc::Receiver<Command>, tx: async_channel::Sender<State>) {
    // Leave the registry, databases and watchers absent until the user opts in.
    let mut first = None;
    if matches!(base.join("locations.pb").try_exists(), Ok(false)) {
        let Ok(command) = rx.recv() else {
            return;
        };
        first = Some(command);
    }
    let publish = |state| tx.try_send(state).is_ok();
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
                    match rx.recv() {
                        Ok(Command::Retry) => break,
                        Ok(_) => continue,
                        Err(_) => return,
                    }
                }
            }
        }
    };
    if !publish(manager.state()) {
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
                Err(mpsc::TryRecvError::Empty) => None,
                Err(_) => return,
            }
        } else if let Some(timeout) = manager.next_wakeup() {
            match rx.recv_timeout(timeout) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !manager.tick() {
                        continue;
                    }
                    None
                }
                Err(_) => return,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            }
        };
        if let Some(command) = command {
            manager.problem = manager.apply(command).err();
        } else if let Some((key, work)) = manager.queue.pop_front() {
            let progress = Arc::new(Progress::default());
            let mut state = manager.state();
            state.reading = Some((key, progress.clone()));
            if !publish(state) {
                return;
            }
            manager.process(key, work, progress);
        }
        if !publish(manager.state()) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, process};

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
            m.process(key, work, Arc::default());
            let scope = m.live[&key].lock().unwrap().revision.scope_id.clone();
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
        let (commands, rx) = mpsc::channel();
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
                        assert_eq!(live.lock().unwrap().revision.scope_id, expected);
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
