//! The manager owns policy and publication. Each reader owns one location's
//! SQLite connection until it reports completion, including on cancellation.
use super::*;
use crate::platform::IndexDrive;
use std::{thread, time::Instant};

const MAX_SCANS: usize = 4;

enum Report {
    Drive(u8, IndexDrive),
    Partial(Uuid, Observation),
    Done(Uuid, Result<scan::Completed, Problem>),
}

pub(super) struct Dispatch {
    // A missing value is an outstanding probe. Never call GetDriveType on
    // the manager thread: even a letter can name a disconnected mapping.
    drives: HashMap<u8, Option<IndexDrive>>,
    send: async_channel::Sender<Report>,
    reports: async_channel::Receiver<Report>,
}

impl Dispatch {
    pub(super) fn new() -> Self {
        let (send, reports) = async_channel::unbounded();
        Self {
            drives: HashMap::new(),
            send,
            reports,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(manager: &Manager) -> Self {
        let mut dispatch = Self::new();
        for loc in &manager.catalog.profile.registrations {
            if let Some(letter) = IndexDrive::letter(&root(loc)) {
                dispatch.drives.insert(letter, Some(IndexDrive::default()));
            }
        }
        dispatch
    }

    fn device(&mut self, loc: &Location) -> Option<IndexDrive> {
        let path = root(loc);
        let Some(letter) = IndexDrive::letter(&path) else {
            return Some(IndexDrive::unc(&path));
        };
        self.drives
            .entry(letter)
            .or_insert_with(|| {
                let send = self.send.clone();
                let worker = thread::Builder::new()
                    .name("drift-index-drive".into())
                    .spawn(move || {
                        let _ = send.try_send(Report::Drive(letter, IndexDrive::probe(letter)));
                    });
                worker.is_err().then(IndexDrive::default)
            })
            .clone()
    }

    // Skip busy disks and servers without blocking unrelated locations.
    fn next(&mut self, manager: &Manager) -> Option<(usize, IndexDrive)> {
        if manager.reading.len() >= MAX_SCANS {
            return None;
        }
        manager.queue.iter().enumerate().find_map(|(at, (key, _))| {
            if manager.reading.contains_key(key) {
                return None;
            }
            let loc = manager
                .catalog
                .profile
                .registrations
                .iter()
                .find(|l| id(l) == *key)?;
            let drive = self.device(loc)?;
            (!manager
                .reading
                .values()
                .any(|job| job.drive.conflicts(&drive)))
            .then_some((at, drive))
        })
    }

    fn start<'a>(&mut self, manager: &mut Manager, scope: &'a thread::Scope<'a, '_>) {
        while let Some((at, drive)) = self.next(manager) {
            let (key, work) = manager.queue.remove(at).unwrap();
            let send = self.send.clone();
            let started = manager
                .begin(key, work, drive, Arc::default())
                .and_then(|scan| {
                    thread::Builder::new()
                        .name("drift-index-read".into())
                        .spawn_scoped(scope, move || {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    scan.run(|item| {
                                        send.try_send(Report::Partial(key, item)).is_ok()
                                    })
                                }))
                                .unwrap_or(Err(Problem::Storage));
                            let _ = send.try_send(Report::Done(key, result));
                        })?;
                    Ok(())
                });
            if let Err(problem) = started {
                manager.complete(key, Err(problem));
            }
        }
        // Drive letters can be reassigned between scans.
        if manager.queue.is_empty() {
            self.drives.retain(|_, drive| drive.is_none());
        }
    }

    fn report(&mut self, manager: &mut Manager, report: Report) {
        match report {
            Report::Drive(letter, device) => {
                self.drives.insert(letter, Some(device));
            }
            Report::Partial(key, item) => {
                if !manager.reading[&key]
                    .progress
                    .cancelled
                    .load(Ordering::Relaxed)
                {
                    manager.observations.insert(key, item);
                }
            }
            Report::Done(key, result) => manager.complete(key, result),
        }
    }

    pub(super) fn command(manager: &mut Manager, request: Request) -> Option<Request> {
        let (command, reply) = match request {
            Request::Revoke(key, index, revision, reason) => {
                manager.revoke(key, &index, &revision, reason);
                return None;
            }
            Request::Submit(command, reply) => (command, reply),
        };
        let Some(result) = manager.try_apply(&command) else {
            return Some(Request::Submit(command, reply));
        };
        command::respond(reply, result);
        None
    }

    pub(super) fn run(
        mut self,
        manager: &mut Manager,
        commands: &async_channel::Receiver<Request>,
        publish: &dyn Fn(Publication) -> bool,
    ) {
        enum Event {
            Command(Request),
            Report(Report),
            Tick,
        }
        thread::scope(|scope| {
            let mut pending = None;
            let mut wake: Option<Instant> = None;
            let mut changed = true;
            loop {
                if pending.is_none() {
                    self.start(manager, scope);
                }
                if changed && !publish(manager.state()) {
                    break;
                }
                // Frequent partial reports must not push the next watcher
                // check back indefinitely while another disk is busy.
                wake = manager.next_wakeup().map(|after| {
                    let at = Instant::now() + after;
                    wake.map_or(at, |old| old.min(at))
                });
                let event = smol::block_on(smol::future::or(
                    async {
                        if pending.is_some() {
                            return std::future::pending().await;
                        }
                        commands.recv().await.ok().map(Event::Command)
                    },
                    smol::future::or(
                        async {
                            if let Some(at) = wake {
                                smol::Timer::at(at).await;
                                Some(Event::Tick)
                            } else {
                                std::future::pending().await
                            }
                        },
                        async { self.reports.recv().await.ok().map(Event::Report) },
                    ),
                ));
                changed = true;
                match event {
                    Some(Event::Command(cmd)) => pending = Self::command(manager, cmd),
                    // Partial reports and ticks cannot release a reader's connection.
                    Some(Event::Report(done @ Report::Done(..))) => {
                        self.report(manager, done);
                        if let Some(cmd) = pending.take() {
                            pending = Self::command(manager, cmd);
                        }
                    }
                    Some(Event::Report(report)) => self.report(manager, report),
                    Some(Event::Tick) => {
                        wake = None;
                        changed = manager.tick();
                    }
                    None => break,
                }
            }
            self.reports.close();
            for job in manager.reading.values() {
                job.progress.cancelled.store(true, Ordering::Relaxed);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn drive(disk: u32) -> IndexDrive {
        IndexDrive::Disk {
            number: disk,
            parallel: false,
        }
    }

    #[test]
    fn edits_from_two_windows_have_independent_replies() {
        let root = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(root.path().join("cache")).unwrap();
        let edit = |value| command::at(0, command::global(Edit::Pause(value)));
        let (first, ok) = Request::new(edit(true));
        let (second, stale) = Request::new(edit(false));
        assert!(Dispatch::command(&mut manager, first).is_none());
        assert!(Dispatch::command(&mut manager, second).is_none());
        assert_eq!(
            smol::block_on(command::receive(stale)),
            Err(Problem::StaleRevision)
        );
        let revision = smol::block_on(command::receive(ok)).unwrap();
        assert!(manager.catalog.profile.paused);
        assert_eq!(revision, 1);
        assert_eq!(revision, manager.catalog.profile.revision);
        assert_eq!(manager.state().storage_problem, None);
        let (dropped, closed) = Request::new(edit(false));
        drop(dropped);
        assert!(smol::block_on(command::receive(closed)).is_err());
    }

    #[test]
    #[ignore = "set DRIFT_INDEX_DRIVES to two fixed folders on separate physical disks"]
    fn scan_two_devices_without_descending_into_subfolders() {
        let locations = std::env::var_os("DRIFT_INDEX_DRIVES").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        let mut dispatch = Dispatch::new();
        for path in std::env::split_paths(&locations) {
            let letter = IndexDrive::letter(&path).unwrap();
            let drive = IndexDrive::probe(letter);
            println!("{}: {drive:?}", char::from(letter));
            assert!(matches!(drive, IndexDrive::Disk { .. }));
            dispatch.drives.insert(letter, Some(drive));
            manager.apply(command::add(&path)).unwrap();
            let key = id(manager.catalog.profile.registrations.last().unwrap());
            let mut policy = configuration::automatic();
            policy.watch_changes = false;
            manager
                .apply(command::location(key, Edit::Refresh(policy)))
                .unwrap();
            // Bound this physical-device probe to the supplied directories.
            manager
                .catalog
                .profile
                .registrations
                .last_mut()
                .unwrap()
                .recursive = false;
        }
        assert_eq!(manager.queue.len(), 2);
        thread::scope(|scope| {
            dispatch.start(&mut manager, scope);
            assert_eq!(manager.reading.len(), 2);
        });
        while let Ok(report) = dispatch.reports.try_recv() {
            dispatch.report(&mut manager, report);
        }
        assert_eq!(manager.live.len(), 2);
        assert!(
            manager
                .state()
                .status
                .locations
                .iter()
                .all(|loc| loc.verified_count.is_some())
        );
    }

    #[test]
    fn unc_scans_skip_busy_servers_and_share_the_global_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        let paths = [
            r"\\files\one",
            r"\\?\UNC\FILES\two\folder",
            r"\\192.0.2.1\three",
            r"\\archive\four",
            r"\\other\five",
            r"\\last\six",
        ];
        for i in 0..paths.len() {
            let path = tmp.path().join(i.to_string());
            fs::create_dir(&path).unwrap();
            manager.apply(command::add(&path)).unwrap();
        }
        // Substitute UNC paths only for scheduling. No reader contacts a server.
        for (loc, path) in manager.catalog.profile.registrations.iter_mut().zip(paths) {
            loc.root = Some(encode(path.as_ref()));
        }
        let mut dispatch = Dispatch::new();
        let mut held = Vec::new();
        for expected in [0, 1, 1, 1] {
            let (at, drive) = dispatch.next(&manager).unwrap();
            assert_eq!(at, expected);
            let (key, work) = manager.queue.remove(at).unwrap();
            held.push((
                key,
                manager.begin(key, work, drive, Arc::default()).unwrap(),
            ));
        }
        assert_eq!(dispatch.next(&manager), None);
        let (first, scan) = held.remove(0);
        drop(scan);
        manager.complete(first, Err(Problem::Cancelled));
        assert_eq!(dispatch.next(&manager).unwrap().0, 0);
    }

    #[test]
    fn queued_partitions_do_not_block_an_independent_device() {
        let tmp = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        for name in ["first", "second", "third"] {
            let path = tmp.path().join(name);
            fs::create_dir(&path).unwrap();
            manager.apply(command::add(&path)).unwrap();
        }
        let (first, work) = manager.queue.pop_front().unwrap();
        let _reading = manager
            .begin(first, work, drive(0), Arc::default())
            .unwrap();
        // Simulate the volume mapping without touching any real drive letters.
        let mut dispatch = Dispatch::new();
        let locations = &mut manager.catalog.profile.registrations;
        locations[1].root = Some(encode(r"P:\".as_ref()));
        locations[2].root = Some(encode(r"Q:\".as_ref()));
        dispatch.drives.insert(b'P', Some(drive(0)));
        dispatch.drives.insert(b'Q', Some(drive(1)));
        assert_eq!(dispatch.next(&manager), Some((1, drive(1))));
        dispatch.drives.insert(b'Q', Some(drive(0)));
        assert_eq!(dispatch.next(&manager), None);
        manager.enqueue(first, Work::Rebuild, true);
        assert_eq!(dispatch.next(&manager), None);
    }

    #[test]
    fn another_disk_finishes_while_the_first_reader_is_still_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        for name in ["slower", "ready"] {
            let path = tmp.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("entry"), b"item").unwrap();
            manager.apply(command::add(&path)).unwrap();
        }
        let (first, work) = manager.queue.pop_front().unwrap();
        let second = manager.queue[0].0;
        // Hold a real scan before it can read any names. The other location
        // uses the conservative lane, independent of the simulated disk.
        let held = manager
            .begin(first, work, drive(0), Arc::default())
            .unwrap();
        let mut dispatch = Dispatch::for_test(&manager);
        thread::scope(|scope| {
            dispatch.start(&mut manager, scope);
            assert_eq!(manager.reading.len(), 2);
        });
        while let Ok(report) = dispatch.reports.try_recv() {
            dispatch.report(&mut manager, report);
        }
        assert!(manager.reading.contains_key(&first));
        assert_eq!(manager.observations[&second].count, Some(1));
        assert!(manager.live.contains_key(&second));
        manager.complete(first, held.run(|_| true));
        assert_eq!(manager.live.len(), 2);
    }

    #[test]
    fn a_revocation_for_an_old_instance_cannot_withdraw_the_current_revision() {
        let tmp = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        for name in ["old", "current"] {
            let path = tmp.path().join(name);
            fs::create_dir(&path).unwrap();
            manager.apply(command::add(&path)).unwrap();
        }
        let first = manager.queue[0].0;
        let second = manager.queue[1].0;
        while let Some((key, work)) = manager.queue.pop_front() {
            manager.process(key, work, Arc::default(), &|_| true);
        }
        let old = Arc::downgrade(&manager.live[&first]);
        let revision = manager.current_revision(second).unwrap().clone();
        manager.revoke(second, &old, &revision, Problem::Changed);
        let late = Request::Revoke(second, old, revision, Problem::Changed);
        assert!(manager.live.contains_key(&second));
        let scan = manager
            .begin(second, Work::Refresh, drive(1), Arc::default())
            .unwrap();
        assert!(Dispatch::command(&mut manager, late).is_none());
        assert!(
            !manager.reading[&second]
                .progress
                .cancelled
                .load(Ordering::Relaxed)
        );
        manager.complete(second, scan.run(|_| true));
        assert!(manager.live.contains_key(&second));
    }

    #[test]
    fn rejected_exclusion_leaves_the_current_scan_running() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("root");
        let excluded = folder.join("skip");
        fs::create_dir_all(&excluded).unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        manager.apply(command::add(&folder)).unwrap();
        let key = manager.queue[0].0;
        let exclude = |path: &std::path::Path| command::location(key, Edit::Exclude(encode(path)));
        manager.apply(exclude(&excluded)).unwrap();
        let revision = manager.catalog.profile.revision;
        let (_, work) = manager.queue.pop_front().unwrap();
        let scan = manager.begin(key, work, drive(0), Arc::default()).unwrap();
        for (path, error) in [
            (tmp.path(), Problem::Invalid),
            (&excluded, Problem::Overlap),
        ] {
            let (request, reply) = Request::new(command::at(revision, exclude(path)));
            assert!(Dispatch::command(&mut manager, request).is_none());
            assert_eq!(smol::block_on(command::receive(reply)), Err(error));
            assert_eq!(manager.catalog.profile.revision, revision);
        }
        manager.complete(key, scan.run(|_| true));
        assert!(manager.live.contains_key(&key));
    }

    #[test]
    fn cancelling_one_reader_discards_late_results_and_preserves_the_other() {
        let tmp = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        for name in ["a", "b"] {
            let path = tmp.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("entry"), b"item").unwrap();
            manager.apply(command::add(&path)).unwrap();
        }
        let (first, work) = manager.queue.pop_front().unwrap();
        let (second, _) = manager.queue.pop_front().unwrap();
        let a = manager
            .begin(first, work, drive(0), Arc::default())
            .unwrap();
        let b = manager
            .begin(second, work, drive(1), Arc::default())
            .unwrap();
        manager.resume();
        assert!(manager.queue.is_empty());
        let a = a.run(|_| true).unwrap();
        let b = b.run(|_| true).unwrap();
        let state = manager.state();
        assert_eq!(state.progress(first), Some(1));
        assert_eq!(state.progress(second), Some(1));

        let mut dispatch = Dispatch::new();
        dispatch.report(&mut manager, Report::Partial(first, a.observation.clone()));
        let pending = Dispatch::command(
            &mut manager,
            Request::new(command::location(first, Edit::Enable(false))).0,
        )
        .unwrap();
        dispatch.report(&mut manager, Report::Partial(first, a.observation.clone()));
        assert!(manager.observations[&first].snapshot.is_none());
        assert_eq!(manager.state().progress(second), Some(1));
        dispatch.report(&mut manager, Report::Done(first, Ok(a)));
        assert!(Dispatch::command(&mut manager, pending).is_none());
        dispatch.report(&mut manager, Report::Done(second, Ok(b)));
        assert!(!manager.state().status.busy);
        assert!(!manager.live.contains_key(&first));
        assert!(manager.live.contains_key(&second));
        assert_eq!(manager.observations[&second].count, Some(1));
        assert!(manager.queue.is_empty());
    }
}
