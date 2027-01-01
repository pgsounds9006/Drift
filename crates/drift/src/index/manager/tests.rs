use super::*;
use rusqlite::Connection;
use std::{fs, time::Instant};

impl Manager {
    pub(super) fn process(
        &mut self,
        key: Uuid,
        work: Work,
        progress: Arc<Progress>,
        publish: &dyn Fn(Publication) -> bool,
    ) {
        let loc = self
            .catalog
            .profile
            .registrations
            .iter()
            .find(|l| id(l) == key)
            .unwrap();
        let drive = platform::IndexDrive::letter(&root(loc))
            .map(platform::IndexDrive::probe)
            .unwrap_or_default();
        let result = self.begin(key, work, drive, progress).and_then(|scan| {
            scan.run(|item| {
                self.observations.insert(key, item);
                publish(self.state())
            })
        });
        self.complete(key, result);
    }
}

fn finish(manager: &mut Manager) {
    while let Some((key, work)) = manager.queue.pop_front() {
        manager.process(key, work, Arc::default(), &|_| true);
        assert_eq!(manager.observations[&key].problem, None);
    }
}

#[test]
#[ignore = "set DRIFT_INDEX_MAPPED and DRIFT_INDEX_UNC to the same accessible network folder"]
fn mapped_and_unc_registrations_share_one_identity() {
    use drift_core::v1::index_root_result::root::Kind;
    use std::path::{Component, Prefix};

    let mapped = PathBuf::from(std::env::var_os("DRIFT_INDEX_MAPPED").unwrap());
    let unc = PathBuf::from(std::env::var_os("DRIFT_INDEX_UNC").unwrap());
    assert!(
        matches!(mapped.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    );
    assert!(
        matches!(unc.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(..)))
    );
    for path in [&mapped, &unc] {
        assert_eq!(platform::index::probe(path).unwrap().kind(), Kind::Network);
    }

    // Registration checks the root handles. Never start a scan or watch here.
    for (first, second) in [(&mapped, &unc), (&unc, &mapped)] {
        let tmp = tempfile::tempdir().unwrap();
        let mut manager = Manager::open(tmp.path().join("cache")).unwrap();
        manager.apply(command::add(first)).unwrap();
        assert_eq!(manager.apply(command::add(second)), Err(Problem::Overlap));
        assert_eq!(manager.state().configuration.registrations.len(), 1);
    }
}

#[test]
fn passive_usage_requires_one_readable_generation_and_complete_subtrees() {
    use crate::{
        filesystem::item_target,
        listing::{Row, Sizes},
    };
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("cache");
    let root = tmp.path().join("data");
    let folder = root.join("자료");
    let other = root.join("empty");
    let excluded = root.join("partial/private");
    fs::create_dir_all(folder.join("nested")).unwrap();
    fs::create_dir_all(&excluded).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(folder.join("nested/note"), b"one").unwrap();
    fs::write(folder.join("direct"), b"12").unwrap();
    let mut manager = Manager::open(base.clone()).unwrap();
    manager.apply(command::add(&root)).unwrap();
    let key = id(&manager.catalog.profile.registrations[0]);
    manager
        .apply(command::location(
            key,
            Edit::Exclude(platform::encode(excluded.as_os_str())),
        ))
        .unwrap();
    finish(&mut manager);
    let previous = manager.state().usage_source(&root).unwrap();
    drop(manager);
    assert!(previous.totals(root.clone()).recv_blocking().is_err());

    fs::write(folder.join("nested/note"), b"changed").unwrap();
    let mut manager = Manager::open(base).unwrap();
    assert!(manager.state().usage_source(&root).is_none());
    finish(&mut manager);
    let source = manager.state().usage_source(&root).unwrap();
    let read_count = || manager.live[&key].lock().unwrap().reader.reads;
    let before = read_count();
    let sizes = Sizes::default()
        .updated_index(source.clone().totals(root.clone()).recv_blocking().unwrap());
    let mut seen = 0;
    for entry in platform::entries(&root, || false)
        .unwrap()
        .map(Result::unwrap)
    {
        let name = platform::decode(entry.name.as_ref().unwrap()).unwrap();
        let expected = match name.to_str().unwrap() {
            "자료" => Some(9),
            "empty" => Some(0),
            "partial" => None,
            _ => unreachable!(),
        };
        let row = Row::new(name, entry);
        assert_eq!(sizes.get(&row).map(|s| s.bytes), expected);
        seen += 1;
    }
    assert_eq!(seen, 3);
    let missing = source
        .clone()
        .totals(root.join("missing"))
        .recv_blocking()
        .unwrap();
    assert!(sizes.updated_index(missing).is_empty());
    let folder_target = item_target(&folder, true);
    let restore = |targets| source.clone().restore(42, targets).unwrap().recv_blocking();
    let tree = restore(vec![folder_target.clone()]).unwrap();
    assert!(tree.result.valid());
    assert_eq!(tree.result.roots[0].nodes.len(), 2);
    assert_eq!(
        &*crate::index::analysis::files::name(&tree.files[0]),
        "direct"
    );
    let compared = restore(vec![item_target(&other, true), folder_target.clone()]).unwrap();
    assert!(compared.result.valid());
    assert!(compared.files.is_empty());
    assert!(
        compared
            .result
            .roots
            .iter()
            .all(|r| r.revision.as_ref() == Some(&source.revision))
    );
    assert!(
        restore(vec![
            folder_target.clone(),
            item_target(&root.join("partial"), true)
        ])
        .is_err()
    );
    assert!(
        source
            .clone()
            .restore(42, vec![folder_target, item_target(tmp.path(), true)])
            .is_none()
    );
    assert_eq!(read_count(), before);

    fs::write(folder.join("direct"), b"updated").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !manager.tick() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let pending = manager.state();
    assert!(matches!(
        pending.usage(&root, Some(&source)),
        Some(Usage::Refreshing)
    ));
    assert!(pending.usage_source(&root).is_none());
    // Another burst can arrive just before the worker publishes its result.
    let mut again = pending;
    let report = &mut again.status.locations[0];
    report.queued = false;
    report.refreshing = false;
    let Some(Availability::Readable(snapshot)) = &mut report.availability else {
        panic!()
    };
    snapshot.coverage.as_mut().unwrap().freshness = Freshness::Pending.into();
    assert!(matches!(
        again.usage(&root, Some(&source)),
        Some(Usage::Refreshing)
    ));
    finish(&mut manager);
    assert!(source.totals(root.clone()).recv_blocking().is_err());
    let old = manager.state().usage_source(&root).unwrap();
    let updated = old.clone().totals(root.clone()).recv_blocking().unwrap();
    assert!(updated.entries.iter().any(|(_, bytes)| *bytes == 14));
    manager
        .apply(command::location(key, Edit::Rebuild(Default::default())))
        .unwrap();
    assert!(manager.state().usage(&root, Some(&old)).is_none());
    finish(&mut manager);
    assert!(old.totals(root.clone()).recv_blocking().is_err());
    let source = manager.state().usage_source(&root).unwrap();
    assert!(again.usage(&root, Some(&source)).is_none());
    manager.revoke(
        key,
        &source.index,
        &source.revision,
        Problem::Folder(DirectoryError::AccessDenied),
    );
    assert!(manager.state().usage(&root, Some(&source)).is_none());
    assert!(source.totals(root).recv_blocking().is_err());
}

#[test]
fn restart_reuses_verified_ids_but_observes_offline_moves_and_lost_access() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("cache");
    let folder = tmp.path().join("docs");
    fs::create_dir_all(folder.join("a/sub")).unwrap();
    fs::write(folder.join("a/sub/file"), b"one").unwrap();
    let mut m = Manager::open(base.clone()).unwrap();
    m.apply(command::add(&folder)).unwrap();
    finish(&mut m);
    let key = id(&m.catalog.profile.registrations[0]);
    let db = m.catalog.file(key);
    let (before, generation) = {
        let idx = m.live[&key].lock().unwrap();
        (
            idx.folder_id(PathBuf::from("a").as_path()).unwrap(),
            idx.engine.revision().generation,
        )
    };
    let state = m.state();
    assert_eq!(state.status.locations[0].verified_count, Some(3));
    assert!(state.disk_bytes > 0);
    assert!(matches!(Manager::open(base.clone()), Err(Problem::Busy)));
    drop(m);
    fs::rename(folder.join("a/sub"), folder.join("a/moved")).unwrap();
    fs::write(folder.join("a/moved/file"), b"1234567").unwrap();
    fs::write(folder.join("new"), b"12").unwrap();
    let mut m = Manager::open(base.clone()).unwrap();
    assert_eq!(m.state().status.locations[0].verified_count, None);
    finish(&mut m);
    {
        let idx = m.live[&key].lock().unwrap();
        assert!(idx.engine.revision().generation > generation);
        assert_eq!(idx.folder_id(std::path::Path::new("a")), Some(before));
        assert!(idx.folder_id(std::path::Path::new("a/sub")).is_none());
        assert_eq!(
            idx.engine.size(0).unwrap().subtree.unwrap().logical_bytes,
            9
        );
    }
    assert_eq!(m.state().status.locations[0].verified_count, Some(4));
    let old = m.live[&key]
        .lock()
        .unwrap()
        .engine
        .revision()
        .scope_id
        .clone();
    drop(m);
    // Clearing a valid entry ID breaks the stored graph. Rebuild only this database.
    Connection::open(&db)
        .unwrap()
        .execute("DELETE FROM entries WHERE id=?", [before])
        .unwrap();
    let mut m = Manager::open(base.clone()).unwrap();

    finish(&mut m);
    assert_ne!(old, m.live[&key].lock().unwrap().engine.revision().scope_id);
    assert_eq!(m.state().status.locations[0].verified_count, Some(4));
    drop(m);
    fs::rename(&folder, tmp.path().join("old")).unwrap();
    fs::create_dir(&folder).unwrap();
    let mut m = Manager::open(base).unwrap();
    m.process(key, Work::Verify, Arc::default(), &|_| true);
    let state = m.state();
    let location = state.locations().next().unwrap();
    assert_eq!(location.problem, Some(Problem::Changed));
    assert_eq!(location.report.verified_count, None);
    assert!(!db.exists());
}

#[test]
fn pause_exclude_move_and_clear_keep_registrations_separate_from_index_data() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("cache");
    let folder = tmp.path().join("docs");
    let other = tmp.path().join("other");
    let skip = folder.join("private");
    fs::create_dir_all(&skip).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(skip.join("note"), b"one").unwrap();
    fs::write(folder.join("public"), b"two").unwrap();
    let mut m = Manager::open(base.clone()).unwrap();
    m.apply(command::add(&folder)).unwrap();
    m.apply(command::add(&other)).unwrap();
    assert_eq!(m.apply(command::add(&skip)), Err(Problem::Overlap));
    finish(&mut m);
    let key = id(&m.catalog.profile.registrations[0]);
    let second = id(&m.catalog.profile.registrations[1]);
    m.apply(command::location(second, Edit::Enable(false)))
        .unwrap();
    let previous = m.observations[&second].success.unwrap();
    m.apply(command::global(Edit::Pause(true))).unwrap();
    let old = m.catalog.file(key);
    assert!(old.is_file());
    m.apply(command::location(
        key,
        Edit::Exclude(platform::encode(skip.as_os_str())),
    ))
    .unwrap();
    assert!(!old.exists());
    drop(m);
    let mut m = Manager::open(base.clone()).unwrap();
    assert!(m.queue.is_empty());
    let paused = m.state();
    assert!(paused.configuration.paused);
    let report = &paused.status.locations[1];
    assert_eq!(report.last_success_unix_ms, Some(previous));
    assert!(report.verified_count.is_none());
    m.apply(command::global(Edit::Pause(false))).unwrap();
    finish(&mut m);
    let state = m.state();
    assert_eq!(state.status.locations[0].verified_count, Some(1));
    assert_eq!(state.omissions(0), [IndexOmission::Excluded]);
    assert!(!m.live.contains_key(&second));
    let target = tmp.path().join("storage");
    fs::create_dir(&target).unwrap();
    m.apply(command::storage(Some(&target))).unwrap();
    assert!(!old.exists());
    let moved = m.catalog.file(key);
    assert!(moved.is_file());
    finish(&mut m);
    drop(m);
    let mut m = Manager::open(base.clone()).unwrap();
    assert!(m.state().configuration.storage.is_some());
    assert_eq!(m.catalog.file(key), moved);
    m.apply(command::storage(None)).unwrap();
    assert!(old.is_file() && !moved.exists());
    assert!(m.state().configuration.storage.is_none());
    finish(&mut m);
    let last = m.observations[&key].success.unwrap();
    m.apply(command::location(
        key,
        Edit::Refresh(IndexRefreshPolicy {
            watch_changes: false,
            schedule: Some(Schedule::NoSchedule(Default::default())),
        }),
    ))
    .unwrap();
    drop(m);
    let mut m = Manager::open(base.clone()).unwrap();
    assert!(m.queue.is_empty());
    let report = &m.state().status.locations[0];
    assert_eq!(report.last_success_unix_ms, Some(last));
    assert!(report.verified_count.is_none());
    m.apply(command::location(key, Edit::Sync(Default::default())))
        .unwrap();
    finish(&mut m);
    assert_eq!(m.state().status.locations[0].verified_count, Some(1));
    m.apply(command::global(Edit::Clear(Default::default())))
        .unwrap();
    let cleared = m.state();
    assert_eq!(cleared.disk_bytes, 0);
    let reports = &cleared.status.locations;
    assert!(reports.iter().all(|loc| loc.last_success_unix_ms.is_none()));
    assert!(cleared.configuration.paused);
    drop(m);
    let mut m = Manager::open(base).unwrap();
    assert_eq!(
        m.state().configuration.registrations[0].excluded,
        [encode(&skip)]
    );
    m.apply(command::location(
        key,
        Edit::Include(platform::encode(skip.as_os_str())),
    ))
    .unwrap();
    m.apply(command::location(key, Edit::Remove(Default::default())))
        .unwrap();
    assert_eq!(m.state().configuration.registrations.len(), 1);
    assert_eq!(fs::read(skip.join("note")).unwrap(), b"one");
}

#[test]
fn failed_checkpoint_keeps_previous_generation_and_retry_persists_only_the_changes() {
    use super::super::checkpoint::Checkpoint;
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("root");
    let sub = folder.join("old");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("child"), [1, 2, 3]).unwrap();
    fs::write(folder.join("keep"), [1]).unwrap();
    let mut m = Manager::open(tmp.path().join("state")).unwrap();
    m.apply(command::add(&folder)).unwrap();
    finish(&mut m);
    let loc = &m.catalog.profile.registrations[0];
    let key = id(loc);
    let db = m.catalog.file(key);
    let mut idx = m.live[&key].lock().unwrap();
    let before = idx.engine.revision().clone();
    let mut saved = Checkpoint::open(&db).unwrap();
    let mut branch = LocalIndex::open(idx.request.clone()).unwrap();
    fs::remove_file(sub.join("child")).unwrap();
    fs::remove_dir(&sub).unwrap();
    fs::write(folder.join("new"), [4, 5, 6, 7]).unwrap();
    idx.reconcile(std::collections::HashSet::from([folder.clone()]))
        .unwrap();
    let sql = Connection::open(&db).unwrap();
    // Fail after writing the row deltas, before advancing the generation.
    // Guard the untouched file against accidental full rewrites too.
    let keep = idx
        .engine
        .entries()
        .find(|e| super::super::name(e).to_str() == Some("keep"))
        .unwrap()
        .id;
    sql.execute_batch(&format!("CREATE TRIGGER unchanged BEFORE INSERT ON entries WHEN new.id={keep}
        BEGIN SELECT RAISE(ABORT,'unchanged row'); END;
        CREATE TRIGGER interruption BEFORE INSERT ON head BEGIN SELECT RAISE(ABORT,'interrupted'); END;")).unwrap();
    assert_eq!(
        idx.save(&mut saved, &loc.root_identity, Some(1)),
        Err(Error::Storage)
    );
    branch.restore(&saved, &loc.root_identity, false).unwrap();
    assert_eq!(branch.engine.revision(), &before);
    assert_eq!(branch.engine.entries().len(), 3);
    assert_eq!(
        branch
            .engine
            .size(0)
            .unwrap()
            .subtree
            .unwrap()
            .logical_bytes,
        4
    );
    sql.execute_batch("DROP TRIGGER interruption").unwrap();
    idx.save(&mut saved, &loc.root_identity, Some(2)).unwrap();
    let mut restored = LocalIndex::open(idx.request.clone()).unwrap();
    assert_eq!(
        restored.restore(&saved, &loc.root_identity, false).unwrap(),
        Some(2)
    );
    assert_eq!(restored.engine.revision(), idx.engine.revision());
    assert_eq!(restored.engine.seed(), idx.engine.seed());
    assert_eq!(
        restored
            .engine
            .size(0)
            .unwrap()
            .subtree
            .unwrap()
            .logical_bytes,
        5
    );
}

#[test]
fn the_log_counts_each_exclusion_without_scheduling_its_own_refresh() {
    use drift_core::v1::IndexNameRules;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let base = root.join("cache");
    let log = base.join("index.log");
    fs::create_dir(root.join("visible")).unwrap();
    for name in ["private-a.bin", "private-b.bin", "visible/keep.txt"] {
        fs::write(root.join(name), b"item").unwrap();
    }
    let mut manager = Manager::open(base).unwrap();
    manager
        .apply(command::rules(
            None,
            IndexRules {
                collection: Some(IndexNameRules {
                    include_files: vec!["*.txt".into()],
                    ..Default::default()
                }),
                ..Default::default()
            },
        ))
        .unwrap();
    manager.apply(command::add(root)).unwrap();
    finish(&mut manager);
    let raw = fs::read_to_string(&log).unwrap();
    assert!(!raw.contains("private") && !raw.contains("visible") && !raw.contains("keep.txt"));
    assert!(!raw.contains(root.file_name().unwrap().to_str().unwrap()));
    let row: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(row["result"], "ok");
    assert_eq!(row["indexed"], 2);
    assert!(row["read"].as_u64().unwrap() >= 2);
    // Two filtered names in one folder plus the cache itself, one coverage reason.
    assert_eq!(row["omissions"]["INDEX_OMISSION_EXCLUDED"], 3);
    assert_eq!(row["coverage"]["omissions"].as_array().unwrap().len(), 1);
    assert!(row["duration_ms"].is_number() && row["finished_at"].is_string());
    // The real change below acts as a barrier for earlier watch notifications.
    // A notification from the log would cause the root to be read as well.
    fs::write(root.join("visible/keep.txt"), b"new length").unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    while !manager.tick() {
        assert!(Instant::now() < limit);
        std::thread::sleep(Duration::from_millis(10));
    }
    finish(&mut manager);
    let raw = fs::read_to_string(log).unwrap();
    assert_eq!(raw.lines().count(), 2);
    let row: serde_json::Value = serde_json::from_str(raw.lines().last().unwrap()).unwrap();
    assert_eq!(row["work"], "refresh");
    assert_eq!(row["read"], 1);
    assert_eq!(row["omissions"], serde_json::json!({}));
    assert_eq!(row["indexed"], 2);
}

#[test]
fn log_write_failure_does_not_block_publishing_or_searching() {
    use drift_core::v1::{SearchRequest, search_request::Order};
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("cache");
    fs::create_dir_all(base.join("index.log")).unwrap();
    let root = tmp.path().join("docs");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("plan.txt"), b"file").unwrap();
    let mut manager = Manager::open(base).unwrap();
    manager.apply(command::add(&root)).unwrap();
    finish(&mut manager);
    let request = SearchRequest {
        query_id: 1,
        query: "plan".into(),
        order: Order::Name.into(),
        limit: 10,
        ..Default::default()
    };
    let page = manager
        .state()
        .published()
        .read(
            &mut drift_index::Search::default(),
            &request,
            &chrono::Local::now(),
            || true,
        )
        .unwrap();
    assert_eq!(request.check_page(&page).unwrap().total, 1);
}

#[test]
fn watcher_refresh_survives_cache_eviction_and_explicit_rebuild_changes_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("docs");
    let base = tmp.path().join("cache");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("keep"), [1]).unwrap();
    let mut m = Manager::open(base.clone()).unwrap();
    m.apply(command::add(&folder)).unwrap();
    finish(&mut m);
    let key = id(&m.catalog.profile.registrations[0]);
    let first = m.live[&key]
        .lock()
        .unwrap()
        .engine
        .revision()
        .scope_id
        .clone();
    let deadline = m.deadlines[&key];
    fs::remove_file(m.catalog.file(key)).unwrap();
    fs::write(folder.join("new"), [2]).unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    while !m.tick() {
        assert!(Instant::now() < limit, "local watch did not signal");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(m.state().status.locations[0].refreshing);
    finish(&mut m);
    assert_eq!(m.deadlines[&key], deadline);
    assert_eq!(m.state().status.locations[0].verified_count, Some(2));
    let db = m.catalog.file(key);
    let rows: u64 = Connection::open(&db)
        .unwrap()
        .query_row("SELECT count(*) FROM entries", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 3, "root, unchanged file and new file");
    m.apply(command::location(key, Edit::Sync(Default::default())))
        .unwrap();
    finish(&mut m);
    assert_eq!(
        first,
        m.live[&key].lock().unwrap().engine.revision().scope_id
    );
    m.apply(command::location(key, Edit::Rebuild(Default::default())))
        .unwrap();
    finish(&mut m);
    let rebuilt = m.live[&key]
        .lock()
        .unwrap()
        .engine
        .revision()
        .scope_id
        .clone();
    assert_ne!(first, rebuilt);
    let cancelled = Arc::new(Progress::default());
    cancelled.cancelled.store(true, Ordering::Relaxed);
    m.process(key, Work::Rebuild, cancelled, &|_| true);
    assert_eq!(
        m.state().locations().next().unwrap().problem,
        Some(Problem::Cancelled)
    );
    drop(m);
    let mut next = Manager::open(base).unwrap();
    finish(&mut next);
    assert_eq!(
        next.live[&key].lock().unwrap().engine.revision().scope_id,
        rebuilt
    );
    assert_eq!(next.state().status.locations[0].verified_count, Some(2));
}

#[test]
fn migration_is_resumable_and_newer_or_incomplete_policies_fail_closed() {
    use drift_core::v1::{
        IndexProfile,
        index_profile::{Location as Old, location::Schedule as Legacy},
    };
    for interrupted in 0..3 {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("index");
        fs::create_dir(&base).unwrap();
        let root = tmp.path().join("project");
        let original = IndexProfile {
            paused: true,
            storage: None,
            locations: vec![Old {
                id: Uuid::new_v4().as_bytes().to_vec(),
                root: Some(encode(&root)),
                root_identity: vec![7],
                disabled: true,
                excluded: vec![encode(&root.join("private"))],
                schedule: Legacy::Hourly.into(),
            }],
        };
        let old = base.join("locations.pb");
        fs::write(&old, original.encode_to_vec()).unwrap();
        let m = Manager::open(base.clone()).unwrap();
        let config = m.catalog.profile.clone();
        assert!(config.paused && config.revision == 1 && !config.introduction_seen);
        let loc = &config.registrations[0];
        assert!(loc.recursive && !loc.enabled && loc.retain_when_disconnected);
        assert_eq!(loc.excluded, original.locations[0].excluded);
        assert_eq!(loc.id, original.locations[0].id);
        assert_eq!(
            loc.refresh,
            Some(IndexRefreshPolicy {
                watch_changes: false,
                schedule: Some(Schedule::IntervalMinutes(60))
            })
        );
        let disabled = IndexProfile::decode(fs::read(&old).unwrap().as_slice()).unwrap();
        assert!(disabled.paused && disabled.locations.is_empty());
        assert_eq!(
            fs::read(base.join("locations.backup.pb")).unwrap(),
            original.encode_to_vec()
        );
        drop(m);
        let current = base.join("configuration.pb");
        if interrupted != 0 {
            fs::rename(&current, base.join("configuration.pending")).unwrap();
            if interrupted == 1 {
                fs::write(&old, original.encode_to_vec()).unwrap();
            }
        }
        assert_eq!(Manager::open(base.clone()).unwrap().catalog.profile, config);
        let mut invalid = config.clone();
        invalid.format_version = 2;
        fs::write(&current, invalid.encode_to_vec()).unwrap();
        assert!(Manager::open(base.clone()).is_err());
        invalid = config;
        invalid.registrations[0].refresh = None;
        fs::write(&current, invalid.encode_to_vec()).unwrap();
        assert!(Manager::open(base).is_err());
    }
}

#[test]
fn older_shallow_registration_includes_descendants_but_keeps_exclusions() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("root");
    let base = tmp.path().join("cache");
    for name in ["docs", "skip"] {
        fs::create_dir_all(folder.join(name)).unwrap();
        fs::write(folder.join(name).join("inner"), [1]).unwrap();
    }
    let mut m = Manager::open(base.clone()).unwrap();
    m.apply(command::add(&folder)).unwrap();
    let key = id(&m.catalog.profile.registrations[0]);
    m.apply(command::location(
        key,
        Edit::Exclude(platform::encode(folder.join("skip").as_os_str())),
    ))
    .unwrap();
    let mut old = m.catalog.profile.clone();
    old.registrations[0].recursive = false;
    m.catalog.save(old).unwrap();
    finish(&mut m);
    let revision = m.catalog.profile.revision;
    drop(m);

    let mut m = Manager::open(base.clone()).unwrap();
    assert_eq!(m.catalog.profile.revision, revision + 1);
    assert!(m.catalog.profile.registrations[0].recursive);
    finish(&mut m);
    let state = m.state();
    assert_eq!(
        state.configuration.registrations[0].excluded,
        [encode(&folder.join("skip"))]
    );
    assert_eq!(state.status.locations[0].verified_count, Some(2));
    drop(m);
    assert_eq!(
        Manager::open(base).unwrap().catalog.profile.revision,
        revision + 1
    );
}

// Use a real Windows sharing violation. SQLite can read the file, but the
// manager cannot delete it until the other handle closes.
fn block_deletion(m: &Manager, key: Uuid) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    fs::OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .open(m.catalog.file(key))
        .unwrap()
}

#[test]
fn saved_rules_acknowledge_the_committed_revision_when_cleanup_is_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("root");
    fs::create_dir(&folder).unwrap();
    let mut m = Manager::open(tmp.path().join("cache")).unwrap();
    m.apply(command::add(&folder)).unwrap();
    finish(&mut m);
    let key = id(&m.catalog.profile.registrations[0]);
    let locked = block_deletion(&m, key);
    let rules = IndexRules {
        collection: Some(drift_core::v1::IndexNameRules {
            include_files: vec!["*.txt".into()],
            ..Default::default()
        }),
        ..Default::default()
    };
    let revision = m.catalog.profile.revision;
    let (request, reply) = Request::new(command::at(revision, command::rules(None, rules.clone())));
    assert!(dispatch::Dispatch::command(&mut m, request).is_none());
    let saved = smol::block_on(command::receive(reply)).unwrap();
    assert_eq!(saved, revision + 1);
    assert_eq!(m.catalog.profile.common, Some(rules));
    assert_eq!(saved, m.catalog.profile.revision);
    let state = m.state();
    assert_eq!(state.storage_problem, Some(StorageProblem::Cleanup));
    assert!(state.status.locations[0].verified_count.is_none());
    drop(locked);
    finish(&mut m);
    let state = m.state();
    assert_eq!(state.storage_problem, None);
    assert!(state.status.locations[0].verified_count.is_some());
}

#[test]
fn cleanup_errors_survive_unrelated_success_and_clear_after_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let mut m = Manager::open(tmp.path().join("cache")).unwrap();
    for name in ["first", "second"] {
        let folder = tmp.path().join(name);
        fs::create_dir(&folder).unwrap();
        m.apply(command::add(&folder)).unwrap();
    }
    finish(&mut m);
    m.apply(command::global(Edit::Pause(true))).unwrap();
    let first = m.catalog.profile.registrations[0].clone();
    let second = m.catalog.profile.registrations[1].clone();
    let a = block_deletion(&m, id(&first));
    let b = block_deletion(&m, id(&second));
    m.failure(&first, Problem::Changed, None);
    m.failure(&second, Problem::Changed, None);
    assert_eq!(m.state().storage_problem, Some(StorageProblem::Cleanup));
    drop(a);
    m.apply(command::location(
        id(&first),
        Edit::Remove(Default::default()),
    ))
    .unwrap();
    assert_eq!(m.state().storage_problem, Some(StorageProblem::Cleanup));
    assert_eq!(
        m.apply(command::global(Edit::Clear(Default::default()))),
        Err(Problem::Storage)
    );
    // Removing a registration commits even when its old files are locked.
    // Clear must still retry this database after it leaves the profile.
    m.apply(command::location(
        id(&second),
        Edit::Remove(Default::default()),
    ))
    .unwrap();
    assert!(m.state().configuration.registrations.is_empty());
    assert_eq!(m.state().storage_problem, Some(StorageProblem::Cleanup));
    drop(b);
    m.apply(command::global(Edit::Clear(Default::default())))
        .unwrap();
    assert!(!m.catalog.file(id(&second)).exists());
    assert_eq!(m.state().storage_problem, None);
}

#[test]
fn moving_storage_retries_invalidations_without_copying_retired_data() {
    let tmp = tempfile::tempdir().unwrap();
    let mut m = Manager::open(tmp.path().join("cache")).unwrap();
    let folder = tmp.path().join("docs");
    let target = tmp.path().join("storage");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(&target).unwrap();
    m.apply(command::add(&folder)).unwrap();
    finish(&mut m);
    m.apply(command::global(Edit::Pause(true))).unwrap();
    let loc = m.catalog.profile.registrations[0].clone();
    let key = id(&loc);
    let old = m.catalog.file(key);
    let locked = block_deletion(&m, key);
    m.failure(&loc, Problem::Changed, None);
    assert_eq!(
        m.apply(command::storage(Some(&target))),
        Err(Problem::Storage)
    );
    assert_eq!(m.catalog.file(key), old);
    assert_eq!(m.state().storage_problem, Some(StorageProblem::Cleanup));
    drop(locked);
    m.apply(command::storage(Some(&target))).unwrap();
    assert_ne!(m.catalog.file(key), old);
    assert!(!old.exists() && !m.catalog.file(key).exists());
    assert_eq!(m.state().storage_problem, None);
}

#[test]
fn registration_policy_separates_visibility_coverage_watch_and_timer() {
    use drift_core::v1::IndexNameRules;
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("root");
    fs::create_dir_all(folder.join("private")).unwrap();
    fs::write(folder.join("private/item"), [1, 2, 3]).unwrap();
    fs::write(folder.join("file.txt"), [4]).unwrap();
    fs::write(folder.join("ignore.bin"), [5]).unwrap();
    let mut m = Manager::open(tmp.path().join("cache")).unwrap();
    m.apply(command::add(&folder)).unwrap();
    finish(&mut m);
    let key = id(&m.catalog.profile.registrations[0]);
    let scope = m.state().status.locations[0].availability.clone();
    let rev = m.catalog.profile.revision;
    let filter = IndexNameRules {
        exclude_folders: vec!["PRIV*".into()],
        include_files: vec!["*.txt".into()],
        ..Default::default()
    };
    m.apply(command::rules(
        None,
        IndexRules {
            search: Some(filter.clone()),
            collection: None,
        },
    ))
    .unwrap();
    let report = &m.state().status.locations[0];
    assert_eq!(scope, report.availability);
    assert_eq!(report.verified_count, Some(4));
    assert_eq!(
        m.apply(command::at(rev, command::global(Edit::Pause(true)))),
        Err(Problem::StaleRevision)
    );
    assert!(!m.catalog.profile.paused);
    m.apply(command::rules(
        Some(key),
        IndexRules {
            collection: Some(filter),
            search: None,
        },
    ))
    .unwrap();
    assert!(!m.catalog.file(key).exists());
    assert!(!m.live.contains_key(&key));
    finish(&mut m);
    let state = m.state();
    assert_eq!(state.status.locations[0].verified_count, Some(1));
    assert_eq!(state.omissions(0), [IndexOmission::Excluded]);
    m.apply(command::rules(Some(key), IndexRules::default()))
        .unwrap();
    m.apply(command::location(
        key,
        Edit::Refresh(IndexRefreshPolicy {
            watch_changes: false,
            schedule: Some(Schedule::IntervalMinutes(1)),
        }),
    ))
    .unwrap();
    finish(&mut m);
    let state = m.state();
    assert_eq!(state.status.locations[0].verified_count, Some(4));
    assert!(!state.status.locations[0].watching);
    assert!(state.status.locations[0].next_scan_unix_ms.is_some());
    assert!(m.live[&key].lock().unwrap().changes.is_none());
    assert!(state.omissions(0).is_empty());
    m.apply(command::location(
        key,
        Edit::Refresh(IndexRefreshPolicy {
            watch_changes: false,
            schedule: Some(Schedule::NoSchedule(Default::default())),
        }),
    ))
    .unwrap();
    assert!(m.queue.is_empty());
    assert!(m.state().same_search(&state));
    assert!(m.live.contains_key(&key));
    assert!(m.next_wakeup().is_none());
    m.apply(command::location(key, Edit::Sync(Default::default())))
        .unwrap();
    finish(&mut m);
    assert!(m.live.contains_key(&key));
    assert!(m.next_wakeup().is_none());
    m.apply(command::location(key, Edit::Rebuild(Default::default())))
        .unwrap();
    m.apply(command::location(key, Edit::Sync(Default::default())))
        .unwrap();
    assert!(matches!(m.queue.as_slices(), ([(.., Work::Rebuild)], [])));
}

#[test]
fn native_search_orders_all_locations_and_hides_only_the_requested_subtree() {
    use drift_core::v1::{IndexNameRules, SearchError, SearchRequest, search_request::Order};
    let tmp = tempfile::tempdir().unwrap();
    let one = tmp.path().join("one");
    let two = tmp.path().join("two");
    for dir in [&one.join(".git"), &one.join(".github"), &two] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(one.join("plan.txt"), [1; 10]).unwrap();
    fs::write(one.join(".git/plan.txt"), [2; 20]).unwrap();
    fs::write(one.join(".github/plan.txt"), [3; 30]).unwrap();
    fs::write(one.join("build.tmp"), [4; 40]).unwrap();
    fs::write(two.join("plan.txt"), [5; 50]).unwrap();
    let mut m = Manager::open(tmp.path().join("cache")).unwrap();
    m.apply(command::add(&one)).unwrap();
    m.apply(command::add(&two)).unwrap();
    finish(&mut m);
    let key = id(&m.catalog.profile.registrations[0]);
    let second = id(&m.catalog.profile.registrations[1]);
    let seen = m.live[&key].lock().unwrap().reader.reads;
    let mut reordered = m.state();
    reordered.configuration.registrations.reverse();
    let rows: Vec<_> = reordered
        .locations()
        .map(|loc| (loc.id, loc.root, loc.report.verified_count))
        .collect();
    assert_eq!(
        rows,
        [
            (second, two.as_path(), Some(1)),
            (key, one.as_path(), Some(6))
        ]
    );
    reordered.status.configuration_revision += 1;
    assert!(reordered.locations().next().is_none());
    let previous = m.state();
    assert!(!reordered.same_search(&previous));
    assert!(!previous.same_search(&reordered));
    m.apply(command::location(
        key,
        Edit::Refresh(IndexRefreshPolicy {
            watch_changes: false,
            schedule: Some(Schedule::NoSchedule(Default::default())),
        }),
    ))
    .unwrap();
    let updated = m.state();
    let report = &updated.status.locations[0];
    assert_eq!(
        report.availability,
        previous.status.locations[0].availability
    );
    assert!(!report.watching);
    assert!(m.live[&key].lock().unwrap().changes.is_none());
    let request = SearchRequest {
        query_id: 7,
        query: "plan ext:txt".into(),
        order: Order::Size.into(),
        descending: true,
        limit: 2,
        ..Default::default()
    };
    let query = |m: &Manager, offset: u32| {
        let state = m.state();
        let mut request = request.clone();
        request.offset = offset;
        let result = state
            .published()
            .read(
                &mut drift_index::Search::default(),
                &request,
                &chrono::Local::now(),
                || true,
            )
            .unwrap();
        request.check_page(&result).unwrap().clone()
    };
    assert_eq!(query(&m, 0).total, 4);
    let worker = m
        .state()
        .published()
        .worker(async_channel::unbounded().0)
        .unwrap();
    let (tx, rx) = async_channel::bounded(1);
    worker.send_blocking((request.clone(), tx)).unwrap();
    let delivered = rx.recv_blocking().unwrap();
    assert_eq!(request.check_page(&delivered).unwrap(), &query(&m, 0));
    drop(worker);
    m.apply(command::location(
        key,
        Edit::Hide(platform::encode(one.join(".git").as_os_str())),
    ))
    .unwrap();
    let filtered = m.state();
    assert!(!filtered.same_search(&updated));
    assert!(!updated.retains_sources(&filtered));
    let page = query(&m, 0);
    assert_eq!(page.total, 3);
    assert_eq!(
        page.hits
            .iter()
            .map(|h| h.size_bytes.unwrap())
            .collect::<Vec<_>>(),
        [50, 30]
    );
    assert_eq!(query(&m, 2).hits[0].size_bytes, Some(10));
    m.apply(command::location(
        key,
        Edit::Show(platform::encode(one.join(".git").as_os_str())),
    ))
    .unwrap();
    m.apply(command::rules(
        None,
        IndexRules {
            collection: None,
            search: Some(IndexNameRules {
                exclude_folders: vec![".git".into()],
                ..Default::default()
            }),
        },
    ))
    .unwrap();
    assert_eq!(query(&m, 0), page);
    let before_refresh = m.state();
    let old = before_refresh.published();
    assert!(!old.advanced());
    let mut report = before_refresh.clone();
    let Some(Availability::Readable(snapshot)) = &mut report.status.locations[0].availability
    else {
        panic!()
    };
    snapshot.observed_unix_ms += 1;
    snapshot.coverage = None;
    assert!(before_refresh.same_search(&report));
    {
        let mut idx = m.live[&key].lock().unwrap();
        assert_eq!(idx.reader.reads, seen);
        assert_eq!(
            idx.engine.size(0).unwrap().subtree.unwrap().logical_bytes,
            100
        );
        fs::write(one.join(".git/plan.txt"), [8; 25]).unwrap();
        idx.reconcile(std::collections::HashSet::from([one.join(".git")]))
            .unwrap();
    }
    assert!(old.advanced());
    assert!(matches!(
        old.read(
            &mut drift_index::Search::default(),
            &request,
            &chrono::Local::now(),
            || true
        ),
        Err(SearchError::Expired)
    ));
    m.process(key, Work::Refresh, Arc::default(), &|_| true);
    let refreshed = m.state();
    assert!(!before_refresh.same_search(&refreshed));
    assert!(before_refresh.retains_sources(&refreshed));
    m.apply(command::rules(None, IndexRules::default()))
        .unwrap();
    assert_eq!(query(&m, 0).total, 4);
    assert_eq!(
        m.live[&key]
            .lock()
            .unwrap()
            .engine
            .size(0)
            .unwrap()
            .subtree
            .unwrap()
            .logical_bytes,
        105
    );
    m.apply(command::location(second, Edit::Enable(false)))
        .unwrap();
    assert_eq!(query(&m, 0).total, 3);
    m.apply(command::global(Edit::Pause(true))).unwrap();
    assert!(matches!(
        m.state().published().read(
            &mut drift_index::Search::default(),
            &request,
            &chrono::Local::now(),
            || true
        ),
        Err(SearchError::Unavailable)
    ));
}

#[test]
fn an_unwatched_drive_cannot_serve_a_previous_roots_rows_or_revoke_a_later_generation() {
    use drift_core::v1::{SearchError, SearchRequest};
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("removable");
    let offline = tmp.path().join("detached");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("private.txt"), [1; 11]).unwrap();
    let mut m = Manager::open(tmp.path().join("cache")).unwrap();
    m.apply(command::add(&folder)).unwrap();
    let key = id(&m.catalog.profile.registrations[0]);
    m.apply(command::location(
        key,
        Edit::Refresh(IndexRefreshPolicy {
            watch_changes: false,
            schedule: Some(Schedule::NoSchedule(Default::default())),
        }),
    ))
    .unwrap();
    m.apply(command::location(key, Edit::Sync(Default::default())))
        .unwrap();
    finish(&mut m);
    let request = SearchRequest {
        query_id: 1,
        query: "private".into(),
        limit: 8,
        ..Default::default()
    };
    let check = |m: &Manager| {
        let (commands, revoked) = async_channel::unbounded();
        let worker = m.state().published().worker(commands).unwrap();
        let (tx, rx) = async_channel::bounded(1);
        worker.send_blocking((request.clone(), tx)).unwrap();
        let result = rx.recv_blocking().unwrap();
        assert_eq!(request.check_page(&result), Err(SearchError::Expired));
        revoked.try_recv().unwrap()
    };
    fs::rename(&folder, &offline).unwrap();
    let stale = check(&m);
    let lost = check(&m);
    assert!(dispatch::Dispatch::command(&mut m, lost).is_none());
    assert!(m.state().status.locations[0].verified_count.is_none());
    assert!(m.catalog.file(key).is_file());
    fs::rename(&offline, &folder).unwrap();
    m.apply(command::location(key, Edit::Rebuild(Default::default())))
        .unwrap();
    finish(&mut m);
    assert!(dispatch::Dispatch::command(&mut m, stale).is_none());
    assert!(m.state().status.locations[0].verified_count.is_some());
    fs::rename(&folder, &offline).unwrap();
    fs::create_dir(&folder).unwrap();
    let lost = check(&m);
    assert!(dispatch::Dispatch::command(&mut m, lost).is_none());
    assert_eq!(
        m.state().locations().next().unwrap().problem,
        Some(Problem::Changed)
    );
    assert!(!m.catalog.file(key).exists());
}

#[test]
#[ignore = "set DRIFT_INDEX_TREE to an ordinary, stable directory"]
fn measure_registered_search() {
    use drift_core::v1::{SearchRequest, search_request::Order};
    use std::cell::Cell;

    let root = PathBuf::from(std::env::var_os("DRIFT_INDEX_TREE").expect("choose a fixed tree"));
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("index");
    let mut m = Manager::open(cache.clone()).unwrap();
    m.apply(command::add(&root)).unwrap();
    let (key, work) = m.queue.pop_front().unwrap();
    let started = Instant::now();
    let first = Cell::new(None);
    let pages = Cell::new(0);
    let request = SearchRequest {
        query_id: 1,
        query: ".rs".into(),
        order: Order::Name.into(),
        limit: 128,
        ..Default::default()
    };
    m.process(key, work, Arc::default(), &|partial| {
        pages.set(pages.get() + 1);
        if first.get().is_none() {
            let page = partial
                .published()
                .read(
                    &mut drift_index::Search::default(),
                    &request,
                    &chrono::Local::now(),
                    || true,
                )
                .unwrap();
            first.set(Some((
                started.elapsed(),
                request.check_page(&page).unwrap().total,
            )));
        }
        true
    });
    let build = started.elapsed();
    let state = m.state();
    assert!(
        state.status.locations[0].verified_count.is_some(),
        "{:?}",
        state.locations().next().unwrap().problem
    );
    assert!(state.omissions(0).is_empty());
    let worker = state
        .published()
        .worker(async_channel::unbounded().0)
        .unwrap();
    println!(
        "entries={} first={:?} partial_updates={} build_and_save={build:?} database_bytes={}",
        state.status.locations[0].verified_count.unwrap(),
        first.get(),
        pages.get(),
        state.disk_bytes
    );
    let mut request = request;
    for term in [
        ".rs",
        "ext:rs",
        "*.toml",
        "한글",
        "file: size:>1mb",
        "path:src ext:rs",
    ] {
        request.query = term.into();
        let mut timings = Vec::new();
        let mut count = None;
        for _ in 0..20 {
            request.query_id += 1;
            let (tx, rx) = async_channel::bounded(1);
            let started = Instant::now();
            worker.send_blocking((request.clone(), tx)).unwrap();
            let page = rx.recv_blocking().unwrap();
            timings.push(started.elapsed());
            let total = request.check_page(&page).unwrap().total;
            assert_eq!(*count.get_or_insert(total), total);
        }
        timings.sort();
        println!(
            "{term:?} total={} median={:?} p95={:?}",
            count.unwrap(),
            timings[9],
            timings[18]
        );
    }
    drop(worker);
    let expected = super::super::tests::direct(&root);
    assert_eq!(
        m.live[&key]
            .lock()
            .unwrap()
            .engine
            .size(0)
            .unwrap()
            .confirmed_totals()
            .unwrap()
            .logical_bytes,
        expected[&root]
    );
    drop(m);
    let started = Instant::now();
    let mut m = Manager::open(cache).unwrap();
    let (key, work) = m.queue.pop_front().unwrap();
    request.query = ".rs".into();
    first.set(None);
    m.process(key, work, Arc::default(), &|partial| {
        if first.get().is_none() {
            let page = partial
                .published()
                .read(
                    &mut drift_index::Search::default(),
                    &request,
                    &chrono::Local::now(),
                    || true,
                )
                .unwrap();
            first.set(Some((
                started.elapsed(),
                request.check_page(&page).unwrap().total,
            )));
        }
        true
    });
    assert_eq!(
        state.status.locations[0].verified_count.unwrap(),
        m.state().status.locations[0].verified_count.unwrap()
    );
    assert_eq!(
        m.live[&key]
            .lock()
            .unwrap()
            .engine
            .size(0)
            .unwrap()
            .confirmed_totals()
            .unwrap()
            .logical_bytes,
        expected[&root]
    );
    println!(
        "reopen_and_verify={:?} first={:?} direct_folders={} direct_bytes={}",
        started.elapsed(),
        first.get(),
        expected.len(),
        expected[&root]
    );
}
