use super::*;
use rusqlite::Connection;
use std::fs;

fn finish(manager: &mut Manager) {
    while let Some((key, work)) = manager.queue.pop_front() {
        manager.process(key, work, Arc::default());
        assert_eq!(manager.observations[&key].problem, None);
    }
}

#[test]
fn restart_reuses_verified_ids_but_observes_offline_moves_and_lost_access() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("cache");
    let folder = tmp.path().join("docs");
    fs::create_dir_all(folder.join("a/sub")).unwrap();
    fs::write(folder.join("a/sub/file"), b"one").unwrap();
    let mut m = Manager::open(base.clone()).unwrap();
    m.apply(Command::Add(folder.clone())).unwrap();
    finish(&mut m);
    let key = id(&m.catalog.profile.locations[0]);
    let db = m.catalog.file(key);
    let (before, generation) = {
        let idx = m.live[&key].lock().unwrap();
        (
            idx.store.folder_id(PathBuf::from("a").as_path()).unwrap(),
            idx.revision.generation,
        )
    };
    assert_eq!(m.state().locations[0].count(), 3);
    assert!(m.state().disk_bytes > 0);
    assert!(matches!(Manager::open(base.clone()), Err(Problem::Busy)));
    drop(m);
    fs::rename(folder.join("a/sub"), folder.join("a/moved")).unwrap();
    fs::write(folder.join("a/moved/file"), b"1234567").unwrap();
    fs::write(folder.join("new"), b"12").unwrap();
    let mut m = Manager::open(base.clone()).unwrap();
    assert_eq!(m.state().locations[0].count(), 0);
    finish(&mut m);
    {
        let idx = m.live[&key].lock().unwrap();
        assert!(idx.revision.generation > generation);
        assert_eq!(idx.store.folder_id(std::path::Path::new("a")), Some(before));
        assert!(idx.store.folder_id(std::path::Path::new("a/sub")).is_none());
        assert_eq!(
            idx.store
                .size(0, Freshness::Current)
                .subtree
                .unwrap()
                .logical_bytes,
            9
        );
    }
    assert_eq!(m.state().locations[0].count(), 4);
    let old = m.live[&key].lock().unwrap().revision.scope_id.clone();
    drop(m);
    // Clearing a valid entry ID breaks the stored graph. Rebuild only this database.
    Connection::open(&db)
        .unwrap()
        .execute("DELETE FROM entries WHERE id=?", [before])
        .unwrap();
    let mut m = Manager::open(base.clone()).unwrap();

    finish(&mut m);
    assert_ne!(old, m.live[&key].lock().unwrap().revision.scope_id);
    assert_eq!(m.state().locations[0].count(), 4);
    drop(m);
    fs::rename(&folder, tmp.path().join("old")).unwrap();
    fs::create_dir(&folder).unwrap();
    let mut m = Manager::open(base).unwrap();
    m.process(key, Work::Verify, Arc::default());
    assert_eq!(m.state().locations[0].problem(), Some(Problem::Changed));
    assert_eq!(m.state().locations[0].count(), 0);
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
    m.apply(Command::Add(folder.clone())).unwrap();
    m.apply(Command::Add(other.clone())).unwrap();
    assert_eq!(m.apply(Command::Add(skip.clone())), Err(Problem::Overlap));
    finish(&mut m);
    let key = id(&m.catalog.profile.locations[0]);
    let second = id(&m.catalog.profile.locations[1]);
    m.apply(Command::Enable(second, false)).unwrap();
    let previous = m.observations[&second].success.unwrap();
    m.apply(Command::Pause(true)).unwrap();
    let old = m.catalog.file(key);
    assert!(old.is_file());
    m.apply(Command::Exclude(key, skip.clone())).unwrap();
    assert!(!old.exists());
    drop(m);
    let mut m = Manager::open(base.clone()).unwrap();
    assert!(m.queue.is_empty());
    assert!(m.state().paused);
    assert_eq!(m.state().locations[1].success(), Some(previous));
    assert!(!m.state().locations[1].verified());
    m.apply(Command::Pause(false)).unwrap();
    finish(&mut m);
    assert_eq!(m.state().locations[0].count(), 1);
    assert_eq!(
        m.state().locations[0].omissions(),
        &[IndexOmission::Excluded]
    );
    assert!(!m.live.contains_key(&second));
    let target = tmp.path().join("storage");
    fs::create_dir(&target).unwrap();
    m.apply(Command::Move(Some(target))).unwrap();
    assert!(!old.exists());
    let moved = m.catalog.file(key);
    assert!(moved.is_file());
    finish(&mut m);
    drop(m);
    let mut m = Manager::open(base.clone()).unwrap();
    assert!(m.state().custom_storage);
    assert_eq!(m.catalog.file(key), moved);
    m.apply(Command::Move(None)).unwrap();
    assert!(old.is_file() && !moved.exists());
    assert!(!m.state().custom_storage);
    finish(&mut m);
    let last = m.observations[&key].success.unwrap();
    m.apply(Command::Schedule(key, Schedule::Manual)).unwrap();
    drop(m);
    let mut m = Manager::open(base.clone()).unwrap();
    assert!(m.queue.is_empty());
    assert_eq!(m.state().locations[0].success(), Some(last));
    assert!(!m.state().locations[0].verified());
    m.apply(Command::Sync(key)).unwrap();
    finish(&mut m);
    assert_eq!(m.state().locations[0].count(), 1);
    m.apply(Command::Clear).unwrap();
    assert_eq!(m.state().disk_bytes, 0);
    assert!(m.state().locations.iter().all(|l| l.success().is_none()));
    assert!(m.state().paused);
    drop(m);
    let mut m = Manager::open(base).unwrap();
    assert_eq!(m.state().locations[0].excluded, std::slice::from_ref(&skip));
    m.apply(Command::Include(key, skip.clone())).unwrap();
    m.apply(Command::Remove(key)).unwrap();
    assert_eq!(m.state().locations.len(), 1);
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
    m.apply(Command::Add(folder.clone())).unwrap();
    finish(&mut m);
    let loc = &m.catalog.profile.locations[0];
    let key = id(loc);
    let db = m.catalog.file(key);
    let mut idx = m.live[&key].lock().unwrap();
    let before = idx.revision.clone();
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
        .store
        .entries
        .values()
        .find(|e| super::super::name(e).to_str() == Some("keep"))
        .unwrap()
        .id;
    sql.execute_batch(&format!("CREATE TRIGGER unchanged BEFORE INSERT ON entries WHEN new.id={keep}
        BEGIN SELECT RAISE(ABORT,'unchanged row'); END;
        CREATE TRIGGER interruption BEFORE INSERT ON head BEGIN SELECT RAISE(ABORT,'interrupted'); END;")).unwrap();
    assert_eq!(
        saved.save(&mut idx, &loc.root_identity, Some(1)),
        Err(Error::Storage)
    );
    saved.restore(&mut branch, &loc.root_identity).unwrap();
    assert_eq!(branch.revision, before);
    assert_eq!(branch.store.entries.len(), 3);
    assert_eq!(
        branch
            .store
            .size(0, Freshness::Current)
            .subtree
            .unwrap()
            .logical_bytes,
        4
    );
    sql.execute_batch("DROP TRIGGER interruption").unwrap();
    saved.save(&mut idx, &loc.root_identity, Some(2)).unwrap();
    let mut restored = LocalIndex::open(idx.request.clone()).unwrap();
    assert_eq!(
        saved.restore(&mut restored, &loc.root_identity).unwrap(),
        Some(2)
    );
    assert_eq!(restored.revision, idx.revision);
    assert_eq!(restored.store.entries, idx.store.entries);
    assert_eq!(
        restored
            .store
            .size(0, Freshness::Current)
            .subtree
            .unwrap()
            .logical_bytes,
        5
    );
}

#[test]
fn watcher_refresh_survives_cache_eviction_and_explicit_rebuild_changes_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("docs");
    let base = tmp.path().join("cache");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("keep"), [1]).unwrap();
    let mut m = Manager::open(base.clone()).unwrap();
    m.apply(Command::Add(folder.clone())).unwrap();
    finish(&mut m);
    let key = id(&m.catalog.profile.locations[0]);
    let first = m.live[&key].lock().unwrap().revision.scope_id.clone();
    let deadline = m.deadlines[&key];
    fs::remove_file(m.catalog.file(key)).unwrap();
    fs::write(folder.join("new"), [2]).unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    while !m.tick() {
        assert!(Instant::now() < limit, "local watch did not signal");
        std::thread::sleep(Duration::from_millis(10));
    }
    finish(&mut m);
    assert_eq!(m.deadlines[&key], deadline);
    assert_eq!(m.state().locations[0].count(), 2);
    let db = m.catalog.file(key);
    let rows: u64 = Connection::open(&db)
        .unwrap()
        .query_row("SELECT count(*) FROM entries", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 3, "root, unchanged file and new file");
    m.apply(Command::Sync(key)).unwrap();
    finish(&mut m);
    assert_eq!(first, m.live[&key].lock().unwrap().revision.scope_id);
    m.apply(Command::Rebuild(key)).unwrap();
    finish(&mut m);
    let rebuilt = m.live[&key].lock().unwrap().revision.scope_id.clone();
    assert_ne!(first, rebuilt);
    let cancelled = Arc::new(Progress::default());
    cancelled.cancelled.store(true, Ordering::Relaxed);
    m.process(key, Work::Rebuild, cancelled);
    assert_eq!(m.state().locations[0].problem(), Some(Problem::Cancelled));
    drop(m);
    let mut next = Manager::open(base).unwrap();
    finish(&mut next);
    assert_eq!(next.live[&key].lock().unwrap().revision.scope_id, rebuilt);
    assert_eq!(next.state().locations[0].count(), 2);
}
