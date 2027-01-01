use super::*;
use crate::tests::memory_mib;
use drift_core::v1::{
    FolderSizePage, FolderSizeRequest, IndexOmission, IndexSearchRequest, SearchError, SearchPage,
    SearchRequest, folder_size_result::Outcome, search_request::Order,
};
use std::{
    collections::BTreeMap,
    fs,
    hint::black_box,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn value(path: &Path) -> PathValue {
    platform::encode(path.as_os_str())
}

fn collect(root: &Path, mode: Mode, excluded: &[PathBuf]) -> LocalIndex {
    LocalIndex::collect(CollectIndex {
        root: Some(value(root)),
        scope_id: vec![1 + excluded.len() as u8],
        mode: mode.into(),
        excluded: excluded.iter().map(|p| value(p)).collect(),
    })
    .unwrap()
}

fn query(index: &mut LocalIndex, text: &str) -> IndexSearchRequest {
    IndexSearchRequest {
        page: Some(SearchRequest {
            query_id: 1,
            query: text.into(),
            limit: 128,
            ..Default::default()
        }),
        revisions: vec![index.snapshot().revision.unwrap()],
        hidden_roots: vec![],
    }
}

fn search(index: &mut LocalIndex, request: &IndexSearchRequest) -> SearchPage {
    let reply = index.search(request);
    request.check_page(&reply).unwrap().clone()
}

fn page(index: &mut LocalIndex, path: &Path) -> FolderSizePage {
    let request = FolderSizeRequest {
        request_id: 1,
        folder: Some(value(path)),
        revision: index.snapshot().revision,
        limit: 128,
        ..Default::default()
    };
    let reply = index.folder_size(&request);
    assert!(request.matches_page(&reply));
    let Some(Outcome::Page(output)) = reply.outcome else {
        panic!()
    };
    output
}

fn bytes(page: &FolderSizePage) -> u64 {
    page.folder
        .as_ref()
        .unwrap()
        .confirmed_totals()
        .unwrap_or_else(|| panic!("incomplete folder {:?}", page.folder))
        .logical_bytes
}

#[test]
fn initial_pages_are_searchable_without_certifying_an_incomplete_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("project/files")).unwrap();
    fs::write(root.join("first.txt"), [1; 11]).unwrap();
    fs::write(root.join("project/files/last.txt"), [2; 22]).unwrap();
    // Count just the enumerations. Real watcher bursts have separate tests.
    let open = || {
        LocalIndex::registered(CollectRegisteredIndex {
            scope: Some(CollectIndex {
                root: Some(value(root)),
                scope_id: vec![7; 16],
                mode: Mode::Track.into(),
                excluded: vec![],
            }),
            root_identity: platform::index::root_token(root).unwrap(),
            recursive: true,
            watch_changes: false,
            ..Default::default()
        })
        .unwrap()
    };
    let mut revisions = vec![];
    let live = open()
        .scan_registered(1, 1, |scope| {
            let mut index = scope
                .try_lock()
                .expect("a page does not hold the collector lock");
            let snapshot = index.snapshot();
            assert!(
                snapshot
                    .coverage
                    .unwrap()
                    .omissions()
                    .any(|o| o == IndexOmission::Scanning)
            );
            assert!(index.engine.seed().is_none());
            let request = query(&mut index, "ext:txt");
            assert_eq!(search(&mut index, &request).total, 1);
            revisions.push(request);
            Ok(())
        })
        .unwrap();
    let mut index = live.lock().unwrap();
    assert_eq!(revisions.len(), 2);
    let expired = &revisions[0];
    assert_eq!(
        expired.check_page(&index.search(expired)),
        Err(SearchError::Expired)
    );
    let request = query(&mut index, "ext:txt");
    assert_eq!(search(&mut index, &request).total, 2);
    assert_eq!(bytes(&page(&mut index, root)), 33);
    assert_eq!(index.reader.reads, 3);
    drop(index);

    let mut partial = None;
    let result = open().scan_registered(1, 1, |scope| {
        partial = Some(Arc::downgrade(scope));
        Err(DirectoryError::Io)
    });
    assert!(result.is_err());
    assert!(partial.unwrap().upgrade().is_none());
}

#[test]
fn rechecking_never_searches_saved_children_or_commits_a_partial_walk() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("files");
    let sub = root.join("nested");
    fs::create_dir_all(sub.join("removed")).unwrap();
    fs::write(root.join("front.txt"), b"keep").unwrap();
    fs::write(sub.join("removed/stale.txt"), b"gone").unwrap();
    fs::write(sub.join("stable.txt"), b"kept").unwrap();
    fs::write(sub.join("replace.txt"), b"first").unwrap();
    let identity = platform::index::root_token(&root).unwrap();
    let mut db = checkpoint::Checkpoint::open(&temp.path().join("state.sqlite")).unwrap();
    let open = || {
        LocalIndex::registered(CollectRegisteredIndex {
            scope: Some(CollectIndex {
                root: Some(value(&root)),
                scope_id: vec![12; 16],
                mode: Mode::Track.into(),
                excluded: Vec::new(),
            }),
            recursive: true,
            root_identity: identity.clone(),
            ..Default::default()
        })
        .unwrap()
    };
    let mut old = open();
    old.scan().unwrap();
    old.save(&mut db, &identity, Some(7)).unwrap();
    let lookup = |tree: &LocalIndex, filename: &str| {
        tree.engine
            .entries()
            .find(|r| name(r) == OsStr::new(filename))
            .unwrap()
            .id
    };
    let stable = lookup(&old, "stable.txt");
    let replaced = lookup(&old, "replace.txt");
    let saved = old.engine.seed().unwrap();
    drop(old);
    fs::remove_file(sub.join("removed/stale.txt")).unwrap();
    fs::remove_dir(sub.join("removed")).unwrap();
    fs::rename(sub.join("replace.txt"), temp.path().join("previous")).unwrap();
    fs::write(sub.join("replace.txt"), b"replacement").unwrap();
    fs::write(sub.join("new.txt"), b"new").unwrap();

    let mut cancelled = open();
    assert_eq!(cancelled.restore(&db, &identity, true).unwrap(), Some(7));
    let mut show_first = |tree: &Arc<std::sync::Mutex<LocalIndex>>| {
        let mut tree = tree.try_lock().unwrap();
        assert_eq!(tree.engine.entries().len(), 2);
        assert!(tree.engine.seed().is_none());
        assert_eq!(
            tree.save(&mut db, &identity, None),
            Err(checkpoint::Error::Corrupt)
        );
        for (term, total) in [
            ("front.txt", 1),
            ("stable.txt", 0),
            ("stale.txt", 0),
            ("replace.txt", 0),
        ] {
            let request = query(&mut tree, term);
            assert_eq!(search(&mut tree, &request).total, total);
        }
        Err(DirectoryError::Io)
    };
    assert!(cancelled.scan_registered(1, 4, &mut show_first).is_err());
    let mut restored = open();
    restored.restore(&db, &identity, false).unwrap();
    assert_eq!(restored.engine.seed().unwrap(), saved);

    let mut index = open();
    index.restore(&db, &identity, true).unwrap();
    let mut partial = false;
    let live = index
        .scan_registered(1, 4, |tree| {
            partial = true;
            let mut tree = tree.lock().unwrap();
            let request = query(&mut tree, "ext:txt");
            assert_eq!(search(&mut tree, &request).total, 1);
            Ok(())
        })
        .unwrap();
    assert!(partial);
    let mut index = live.lock().unwrap();
    assert_matches_disk(&mut index, &root);
    assert_eq!(lookup(&index, "stable.txt"), stable);
    assert_ne!(lookup(&index, "replace.txt"), replaced);
    assert!(lookup(&index, "new.txt") >= saved.next_entry_id);
    assert!(index.engine.entry(replaced).is_none());
    index.save(&mut db, &identity, Some(9)).unwrap();
    let mut restored = open();
    assert_eq!(restored.restore(&db, &identity, false).unwrap(), Some(9));
    assert_eq!(restored.engine.seed(), index.engine.seed());
}

#[test]
fn parallel_and_serial_walks_publish_the_same_names_and_totals() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..36 {
        let child = root.join(format!("branch-{i}/nested"));
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("item.bin"), vec![42; i + 1]).unwrap();
    }
    fs::hard_link(
        root.join("branch-0/nested/item.bin"),
        root.join("alias.bin"),
    )
    .unwrap();
    let open = || {
        LocalIndex::registered(CollectRegisteredIndex {
            scope: Some(CollectIndex {
                root: Some(value(root)),
                scope_id: vec![1; 16],
                mode: Mode::Track.into(),
                excluded: vec![],
            }),
            root_identity: platform::index::root_token(root).unwrap(),
            recursive: true,
            ..Default::default()
        })
        .unwrap()
    };
    let scan = |readers| {
        let index = open();
        let mut last = 0;
        let live = index
            .scan_registered(7, readers, |tree| {
                let mut index = tree.try_lock().unwrap();
                let request = query(&mut index, "ext:bin");
                let count = search(&mut index, &request).total;
                assert!(count >= last);
                last = count;
                assert!(index.engine.scanning());
                assert!(index.engine.seed().is_none());
                Ok(())
            })
            .unwrap();
        let mut index = live.lock().unwrap();
        assert!(last > 0);
        assert_matches_disk(&mut index, root);
        let request = query(&mut index, "ext:bin");
        assert_eq!(search(&mut index, &request).total, 37);
        index
            .engine
            .entries()
            .map(|row| (index.path(row.id), row.logical_bytes))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(scan(1), scan(4));

    // Fail publication after the pool starts, with other listings in flight.
    // Closing both bounded queues must release every worker.
    let mut updates = 0;
    let result = open().scan_registered(1, 4, |_| {
        updates += 1;
        if updates == 2 {
            Err(DirectoryError::Io)
        } else {
            Ok(())
        }
    });
    assert!(matches!(result, Err(DirectoryError::Io)));
    assert_eq!(updates, 2);
}

// Feed deterministic bursts to the same reconciliation path as the real watcher.
fn manual(root: &Path) -> LocalIndex {
    let mut index = collect(root, Mode::Track, &[]);
    settle(&mut index);
    index.changes = None;
    index
}

fn settle(index: &mut LocalIndex) {
    let limit = Instant::now() + Duration::from_secs(5);
    while index.refresh().unwrap().coverage.unwrap().freshness() != Freshness::Current {
        assert!(Instant::now() < limit);
    }
}

#[test]
fn search_filters_never_change_collection_or_require_another_walk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("lib/cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(root.join("보고서.txt"), [1; 10]).unwrap();
    fs::write(root.join("lib/보고서.txt"), [1; 20]).unwrap();
    fs::write(cache.join("Data.bin"), [1; 100]).unwrap();
    let mut index = manual(root);
    let initial = index.reader.reads;
    let saved = page(&mut index, root);
    assert_eq!(bytes(&saved), 130);
    assert_eq!(
        saved
            .folder
            .as_ref()
            .unwrap()
            .direct
            .as_ref()
            .unwrap()
            .logical_bytes,
        10
    );
    assert_eq!(
        saved.children[0].confirmed_totals().unwrap().logical_bytes,
        120
    );
    let reports = query(&mut index, "보고서");
    assert_eq!(search(&mut index, &reports).total, 2);
    let mut data = query(&mut index, "data.bin");
    data.hidden_roots.push(value(&cache));
    assert_eq!(search(&mut index, &data).total, 0);
    assert_eq!(index.reader.reads, initial);
    fs::write(cache.join("Data.bin"), [1; 150]).unwrap();
    index
        .reconcile(HashSet::from([cache.clone(), cache.clone()]))
        .unwrap();
    assert_eq!(index.reader.reads, initial + 1);
    assert_eq!(bytes(&page(&mut index, root)), 180);
    assert_eq!(bytes(&page(&mut index, &root.join("lib"))), 170);
    assert_eq!(bytes(&saved), 130);
    assert_eq!(
        data.check_page(&index.search(&data)),
        Err(SearchError::Expired)
    );
    data.revisions[0] = index.snapshot().revision.unwrap();
    assert_eq!(search(&mut index, &data).total, 0);
    data.hidden_roots.clear();
    assert_eq!(search(&mut index, &data).hits[0].size_bytes, Some(150));
    assert_eq!(index.reader.reads, initial + 1);
    let mut restricted = collect(root, Mode::Once, &[cache]);
    assert_eq!(restricted.reader.reads, 2);
    assert_eq!(
        reports.check_page(&restricted.search(&reports)),
        Err(SearchError::Expired)
    );
    let all = query(&mut restricted, "");
    assert_eq!(search(&mut restricted, &all).total, 3);
    let partial = page(&mut restricted, root).folder.unwrap();
    assert!(partial.confirmed_totals().is_none());
    assert_eq!(partial.subtree.unwrap().logical_bytes, 30);
    assert_eq!(
        partial.coverage.unwrap().omissions,
        [IndexOmission::Excluded as i32]
    );
}

#[test]
fn same_count_replacement_expires_the_order_and_only_returns_a_matching_tail() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for n in 0..129 {
        fs::write(root.join(format!("[{n:03}]")), vec![0; n]).unwrap();
    }
    let mut index = manual(root);
    let mut request = query(&mut index, "[");
    let first = search(&mut index, &request);
    assert_eq!((first.total, first.hits.len()), (129, 128));
    request.page.as_mut().unwrap().offset = 128;
    assert_eq!(search(&mut index, &request).hits[0].size_bytes, Some(128));
    fs::remove_file(root.join("[000]")).unwrap();
    fs::write(root.join("[999]"), [1; 200]).unwrap();
    index.reconcile(HashSet::from([root.to_owned()])).unwrap();
    assert_eq!(
        request.check_page(&index.search(&request)),
        Err(SearchError::Expired)
    );
    request.revisions[0] = index.snapshot().revision.unwrap();
    assert_eq!(search(&mut index, &request).hits[0].size_bytes, Some(200));
    let input = request.page.as_mut().unwrap();
    input.order = Order::Size.into();
    input.descending = true;
    assert_eq!(search(&mut index, &request).hits[0].size_bytes, Some(1));
    let unsupported = query(&mut index, "content:invoice");
    assert_eq!(
        unsupported.check_page(&index.search(&unsupported)),
        Err(SearchError::UnsupportedQuery)
    );
    assert_eq!(index.reader.reads, 2);
}

#[test]
fn directory_moves_reuse_children_and_hard_links_update_each_name_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = root.join("a");
    let b = root.join("b");
    let child = a.join("sub");
    fs::create_dir_all(&child).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(child.join("file"), [1; 5]).unwrap();
    fs::hard_link(child.join("file"), b.join("link")).unwrap();
    let mut index = manual(root);
    assert_eq!(bytes(&page(&mut index, root)), 10);
    fs::write(child.join("file"), [1; 20]).unwrap();
    index.reconcile(HashSet::from([child.clone()])).unwrap();
    assert_eq!(bytes(&page(&mut index, root)), 40);
    assert_eq!(bytes(&page(&mut index, &b)), 20);
    let reads = index.reader.reads;
    let moved = b.join("moved");
    fs::rename(&child, &moved).unwrap();
    index
        .reconcile(HashSet::from([a.clone(), b.clone()]))
        .unwrap();
    assert_eq!(index.reader.reads - reads, 2);
    assert_eq!(bytes(&page(&mut index, &a)), 0);
    assert_eq!(bytes(&page(&mut index, &b)), 40);
    let request = query(&mut index, "file");
    assert_eq!(
        search(&mut index, &request).hits[0].path,
        Some(value(&moved.join("file")))
    );
    fs::remove_dir_all(&moved).unwrap();
    index.reconcile(HashSet::from([b.clone(), moved])).unwrap();
    assert_eq!(bytes(&page(&mut index, root)), 20);
    assert_matches_disk(&mut index, root);
}

pub(super) fn direct(root: &Path) -> BTreeMap<PathBuf, u64> {
    fn visit(path: &Path, map: &mut BTreeMap<PathBuf, u64>) -> u64 {
        let mut bytes = 0;
        for item in fs::read_dir(path).unwrap() {
            let row = item.unwrap();
            let meta = row.metadata().unwrap();
            assert!(!meta.is_symlink(), "comparison requires an ordinary tree");
            if meta.is_dir() {
                bytes += visit(&row.path(), map)
            } else {
                bytes += meta.len()
            }
        }
        map.insert(path.to_owned(), bytes);
        bytes
    }
    let mut map = BTreeMap::new();
    visit(root, &mut map);
    map
}

fn assert_matches_disk(index: &mut LocalIndex, root: &Path) {
    let actual = direct(root);
    assert_eq!(actual.len(), index.engine.folder_count());
    for (path, size) in actual {
        assert_eq!(bytes(&page(index, &path)), size, "{}", path.display());
    }
}

#[test]
fn changing_two_names_of_one_object_in_one_burst_does_not_apply_a_delta_twice() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut index = manual(root);
    let links = |size| IndexBatch {
        upserts: [1, 2]
            .into_iter()
            .map(|id| IndexedEntry {
                id,
                object_id: vec![1],
                name: Some(value(Path::new(if id == 1 { "x" } else { "y" }))),
                logical_bytes: Some(size),
                kind: drift_core::v1::ItemKind::File.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let apply = |index: &mut LocalIndex, size| index.publish(Update::Batch(links(size))).unwrap();
    apply(&mut index, 10);
    apply(&mut index, 20);
    assert_eq!(bytes(&page(&mut index, root)), 40);
    apply(&mut index, u64::MAX);
    let overflow = page(&mut index, root).folder.unwrap();
    assert!(overflow.confirmed_totals().is_none());
    assert_eq!(
        overflow.coverage.unwrap().omissions,
        [IndexOmission::Overflow as i32]
    );
    apply(&mut index, 0);
    assert_eq!(bytes(&page(&mut index, root)), 0);
}

#[test]
fn mixed_changes_match_a_new_walk_and_expire_both_views_on_watch_loss() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = root.join("first");
    let b = root.join("second");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(a.join("file"), [1; 30]).unwrap();
    fs::write(b.join("file"), [1; 10]).unwrap();
    let mut index = manual(root);
    assert_eq!(
        page(&mut index, root).children[0].name,
        Some(value(Path::new("first")))
    );
    fs::remove_file(a.join("file")).unwrap();
    fs::write(a.join("file"), [1; 2]).unwrap();
    fs::create_dir_all(b.join("sub/deep")).unwrap();
    fs::write(b.join("sub/deep/new"), [1; 50]).unwrap();
    index
        .reconcile(HashSet::from([a, b.clone(), b.join("sub")]))
        .unwrap();
    let distribution = page(&mut index, root);
    assert_eq!(
        distribution.children[0].name,
        Some(value(Path::new("second")))
    );
    assert_eq!(bytes(&distribution), 62);
    assert_matches_disk(&mut index, root);
    let mut rebuilt = manual(root);
    let all = query(&mut index, "");
    let mut hits = search(&mut index, &all).hits;
    let check = query(&mut rebuilt, "");
    let mut fresh = search(&mut rebuilt, &check).hits;
    let by_path =
        |row: &drift_core::v1::SearchHit| platform::decode(row.path.as_ref().unwrap()).unwrap();
    hits.sort_by_key(by_path);
    fresh.sort_by_key(by_path);
    assert_eq!(hits.len(), fresh.len());
    for (left, right) in hits.iter().zip(fresh.iter()) {
        assert_eq!(left, right);
    }
    let size = FolderSizeRequest {
        request_id: 1,
        revision: Some(all.revisions[0].clone()),
        folder: Some(value(root)),
        limit: 1,
        ..Default::default()
    };
    assert!(size.matches_page(&index.folder_size(&size)));
    index.invalidate();
    assert_eq!(
        all.check_page(&index.search(&all)),
        Err(SearchError::Expired)
    );
    assert!(matches!(
        index.folder_size(&size).outcome,
        Some(Outcome::Expired(_))
    ));
    assert_eq!(
        index.snapshot().coverage.unwrap().freshness(),
        Freshness::Recheck
    );
    assert!(index.engine.entries().len() == 0);
}

#[test]
fn recursive_watch_marks_results_pending_until_the_parent_is_reconciled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let child = root.join("one/two");
    fs::create_dir_all(&child).unwrap();
    let file = child.join("file.bin");
    fs::write(&file, [1; 4]).unwrap();
    let mut index = collect(root, Mode::Track, &[]);
    settle(&mut index);
    assert_eq!(bytes(&page(&mut index, root)), 4);
    fs::write(&file, [1; 19]).unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    let before = index.snapshot();
    while index.changes.as_ref().unwrap().pending() == Some(false) {
        assert!(Instant::now() < limit, "no change received");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(index.snapshot(), before);
    assert_eq!(bytes(&page(&mut index, root)), 4);
    index.poll();
    let partial = page(&mut index, root).folder.unwrap();
    assert!(partial.confirmed_totals().is_none());
    assert_eq!(partial.coverage.unwrap().freshness(), Freshness::Pending);
    settle(&mut index);
    assert_matches_disk(&mut index, root);
    let reads = index.reader.reads;
    index.refresh().unwrap();
    assert_eq!(index.reader.reads, reads);
}

#[test]
#[ignore = "explicit release timing on an unchanged source tree"]
fn measure_local_index() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let start = Instant::now();
    let mut index = collect(root, Mode::Once, &[]);
    let build = start.elapsed();
    let reads = index.reader.reads;
    let start = Instant::now();
    let request = query(&mut index, ".rs");
    let result = search(&mut index, &request);
    let matches = result.total;
    let search_time = start.elapsed();
    let mut tail = request.clone();
    tail.page.as_mut().unwrap().offset = result.hits.len() as u32;
    let start = Instant::now();
    let next = search(&mut index, &tail);
    let next_time = start.elapsed();
    assert_eq!(next.total, matches);
    let start = Instant::now();
    let total = bytes(&page(&mut index, root));
    for _ in 0..999 {
        black_box(page(&mut index, root));
    }
    let cached = start.elapsed() / 1000;
    let start = Instant::now();
    let baseline = direct(root);
    let walk = start.elapsed();
    assert_eq!(total, baseline[root]);
    assert_eq!(reads, baseline.len());
    for (path, size) in &baseline {
        assert_eq!(bytes(&page(&mut index, path)), *size);
    }
    assert_eq!(index.reader.reads, reads);
    println!(
        "entries={} dirs={reads} bytes={total} build={build:?} search={search_time:?} next={next_time:?} matches={matches} size_page={cached:?} direct={walk:?}",
        index.engine.entries().len()
    );
}

fn analyze(root: &Path) -> FolderSizePage {
    measured(root).0
}

fn measured(root: &Path) -> (FolderSizePage, Vec<drift_core::v1::FolderMeasurement>) {
    let start = Instant::now();
    let mut first = None;
    use drift_core::v1::{AnalyzeFolders, folder_analysis_event::Update};
    let reply = analysis::start(AnalyzeFolders {
        force_rescan: false,
        request_id: 7,
        folders: vec![crate::filesystem::item_target(root, true)],
    })
    .unwrap();
    let mut observations = Vec::new();
    while let Ok(event) = reply.recv_blocking() {
        assert_eq!((event.request_id, event.target_index), (7, 0));
        match event.update.unwrap() {
            Update::Progress(batch) => {
                if first.is_none() && !batch.measurements.is_empty() {
                    first = Some(start.elapsed());
                }
                observations.extend(batch.measurements);
            }
            Update::Tree(root) => {
                eprintln!("first measurements at {first:?}");
                assert!(root.valid_tree());
                return (root.page(0, 0, u32::MAX).unwrap(), observations);
            }
            other => panic!("analysis failed: {other:?}"),
        }
    }
    panic!("no terminal result")
}

#[test]
fn analysis_detail_rejects_relative_paths_and_retains_native_names() {
    use analysis::files::{self, Failure};
    use std::os::windows::ffi::OsStringExt;
    let scope = files::Scope {
        request_id: 1,
        ..Default::default()
    };
    let request = files::Request {
        scope: Some(scope),
        path: Some(value(Path::new("relative"))),
        directory_object_id: vec![7],
        revision: None,
        direct: Some(drift_core::v1::FolderTotals {
            files: 1,
            ..Default::default()
        }),
    };
    let error = files::start(request.clone(), None)
        .recv_blocking()
        .unwrap()
        .into_files(&request)
        .unwrap_err();
    assert!(matches!(error, Failure::InvalidRequest(_)));
    let original = std::ffi::OsString::from_wide(&[0xd800, 65]);
    let row = files::File {
        name: Some(platform::encode(&original)),
        logical_bytes: Some(0),
        hidden: true,
    };
    let valid = files::Request {
        path: Some(value(Path::new(r"C:\example"))),
        ..request
    };
    for name in [
        platform::encode(r"..\other".as_ref()),
        platform::encode(r"C:\other".as_ref()),
        platform::encode("..".as_ref()),
        drift_core::v1::path_value::Representation::Octets(vec![65]).into(),
    ] {
        let reply = valid.listed(vec![files::File {
            name: Some(name),
            ..row.clone()
        }]);
        assert!(matches!(
            files::checked(&valid, reply),
            Err(Failure::InvalidRequest(_))
        ));
    }
    let rows = files::checked(&valid, valid.listed(vec![row])).unwrap();
    assert_eq!(&*files::name(&rows[0]), original.as_os_str());
    assert!(rows[0].hidden);
}

#[test]
fn captured_analysis_keeps_one_generation_and_pages_without_the_source() {
    use drift_core::v1::{
        AnalysisResult, AnalyzeFolders, ReadAnalysisPage, folder_analysis_event::Update,
    };
    use prost::Message;
    use std::sync::{Arc, Mutex};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("one/two")).unwrap();
    fs::write(root.join("one/two/file"), [1; 23]).unwrap();
    let mut index = collect(root, Mode::Track, &[]);
    settle(&mut index);
    let snapshot = index.snapshot();
    let source = Arc::new(Mutex::new(index));
    let analyze = |force_rescan| {
        let rx = analysis::start_with_index(
            AnalyzeFolders {
                request_id: 5,
                folders: vec![crate::filesystem::item_target(root, true)],
                force_rescan,
            },
            Some(source.clone()),
        )
        .unwrap();
        std::iter::from_fn(|| rx.recv_blocking().ok())
            .find_map(|event| match event.update? {
                Update::Tree(root) => Some(root),
                _ => None,
            })
            .unwrap()
    };
    let indexed = analyze(false);
    assert_eq!(indexed.revision, snapshot.revision);
    assert_eq!(indexed.observed_unix_ms, snapshot.observed_unix_ms);
    let direct = analyze(true);
    assert!(direct.revision.is_none());
    source.lock().unwrap().changes = None;
    assert!(analyze(false).revision.is_none());

    // The same index generation supplies names offline. A live fallback
    // must reject a changed total or even a same-size replacement directory.
    let folder = root.join("one/two");
    let read = |tree: &drift_core::v1::AnalysisRoot| {
        let node = &tree.nodes[2];
        let scope = analysis::files::Scope {
            request_id: 1,
            target_index: 0,
            folder_id: 2,
        };
        let request = analysis::files::Request {
            scope: Some(scope),
            path: Some(crate::platform::encode(folder.as_os_str())),
            directory_object_id: node.directory_object_id.clone(),
            revision: tree.revision.clone(),
            direct: node.size.as_ref().unwrap().direct,
        };
        assert!(!request.directory_object_id.is_empty());
        let reply = analysis::files::start(request.clone(), Some(source.clone()))
            .recv_blocking()
            .unwrap();
        analysis::files::checked(&request, reply)
    };
    let detail = read(&direct).unwrap();
    assert_eq!(detail.len(), 1);
    assert_eq!(&*analysis::files::name(&detail[0]), "file");
    assert_eq!(detail[0].logical_bytes, Some(23));
    fs::write(folder.join("file"), [0; 24]).unwrap();
    assert_eq!(
        read(&direct).unwrap_err(),
        analysis::files::Failure::Changed(Default::default())
    );
    fs::rename(&folder, root.join("old")).unwrap();
    assert_eq!(
        read(&direct).unwrap_err(),
        analysis::files::Failure::Read(DirectoryError::NotFound.into())
    );
    assert_eq!(read(&indexed).unwrap()[0].logical_bytes, Some(23));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("other"), [1; 23]).unwrap();
    assert_eq!(
        read(&direct).unwrap_err(),
        analysis::files::Failure::Changed(Default::default())
    );
    drop(source);
    drop(dir);
    for tree in [direct, indexed] {
        let result = AnalysisResult {
            request_id: 23,
            started_unix_ms: 1,
            finished_unix_ms: 2,
            roots: vec![tree],
        };
        let mut result = AnalysisResult::decode(result.encode_to_vec().as_slice()).unwrap();
        assert!(result.valid());
        let mut read = ReadAnalysisPage {
            request_id: 23,
            limit: 1,
            ..Default::default()
        };
        for i in 0..=2 {
            read.folder_id = i;
            let page = result.page(&read).unwrap();
            let folder = page.folder.unwrap();
            assert_eq!(folder.subtree.unwrap().logical_bytes, 23);
            assert_eq!(
                folder.direct.unwrap().logical_bytes,
                if i == 2 { 23 } else { 0 }
            );
            assert_eq!(page.children.len(), usize::from(i != 2));
        }
        read.request_id += 1;
        assert!(result.page(&read).is_err());
        result.roots[0].nodes.pop();
        assert!(!result.valid());
    }
}

#[test]
fn manual_analysis_counts_direct_files_and_each_subtree_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert_eq!(bytes(&analyze(root)), 0);
    fs::create_dir_all(root.join("자료/nested")).unwrap();
    fs::create_dir(root.join("empty")).unwrap();
    fs::write(root.join("direct"), [0; 9]).unwrap();
    fs::write(root.join("자료/nested/file"), [0; 23]).unwrap();
    fs::hard_link(root.join("direct"), root.join("자료/link")).unwrap();
    let result = analyze(root);
    let totals = result.folder.unwrap();
    // Windows can deliver the preceding link/metadata notifications after
    // watch registration. Count observed bytes independently of freshness.
    let coverage = totals.coverage.as_ref().unwrap();
    assert!(coverage.omissions.is_empty());
    assert!(matches!(
        coverage.freshness(),
        Freshness::Current | Freshness::Pending
    ));
    assert_eq!(
        totals.confirmed_totals().is_some(),
        coverage.freshness() == Freshness::Current
    );
    assert_eq!(totals.subtree.as_ref().unwrap().logical_bytes, 41);
    assert_eq!(totals.direct.unwrap().logical_bytes, 9);
    assert_eq!(totals.subtree.unwrap().folders, 3);
    assert_eq!(result.children.len(), 2);
    let first = &result.children[0];
    assert_eq!(first.name, Some(value(Path::new("자료"))));
    assert_eq!(first.direct.as_ref().unwrap().logical_bytes, 9);
    assert_eq!(first.subtree.as_ref().unwrap().logical_bytes, 32);
    assert_eq!(
        result.children[1].subtree.as_ref().unwrap().logical_bytes,
        0
    );
}

#[test]
fn manual_analysis_reports_matching_listing_identities_at_every_depth() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path();
    let root = parent.join("top");
    let lower = root.join("dir");
    let deep = lower.join("sub");
    fs::create_dir_all(&deep).unwrap();
    fs::create_dir(root.join("empty")).unwrap();
    fs::write(deep.join("item"), [1; 12]).unwrap();
    fs::write(root.join("direct"), [2; 8]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let observations = loop {
        let (result, observed) = measured(&root);
        if result.folder.as_ref().unwrap().confirmed_totals().is_some() {
            assert_eq!(bytes(&result), 20);
            break observed;
        }
        assert!(Instant::now() < deadline);
        assert!(
            observed
                .iter()
                .filter(|item| item.parent == Some(value(parent)))
                .all(|item| !item.coverage.as_ref().unwrap().is_complete_and_current())
        );
    };
    assert_eq!(observations.len(), 4);
    for (folder, bytes) in [
        (&root, 20),
        (&lower, 12),
        (&deep, 12),
        (&root.join("empty"), 0),
    ] {
        let parent = folder.parent().unwrap();
        let identity = platform::entries(parent, || false)
            .unwrap()
            .map(Result::unwrap)
            .find(|row| {
                row.name.as_ref().and_then(platform::decode).as_deref() == folder.file_name()
            })
            .unwrap()
            .identity
            .unwrap();
        let sample = observations
            .iter()
            .find(|value| value.identity.as_ref() == Some(&identity))
            .unwrap();
        assert_eq!(sample.parent, Some(value(parent)));
        assert_eq!(sample.logical_bytes, bytes);
    }
}

#[test]
fn manual_analysis_isolates_failures_and_keeps_the_original_target_indices() {
    use drift_core::v1::{AnalyzeFolders, folder_analysis_event::Update};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let selected = root.join("selected");
    fs::create_dir(&selected).unwrap();
    let mut stale = crate::filesystem::item_target(&selected, true);
    let original = platform::entries(root, || false)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    stale.expected_identity = Some(Box::new(original.identity.unwrap()));
    fs::rename(&selected, root.join("previous")).unwrap();
    fs::create_dir_all(selected.join("child")).unwrap();
    fs::write(selected.join("child/file"), [1; 11]).unwrap();
    let reply = analysis::start(AnalyzeFolders {
        force_rescan: false,
        request_id: 8,
        folders: vec![stale, crate::filesystem::item_target(&selected, true)],
    })
    .unwrap();
    let first = reply.recv_blocking().unwrap();
    assert_eq!(first.target_index, 0);
    assert_eq!(
        first.update,
        Some(Update::Failed(DirectoryError::NotFound.into()))
    );
    let second = std::iter::from_fn(|| reply.recv_blocking().ok())
        .find(|event| !matches!(event.update, Some(Update::Progress(_))))
        .unwrap();
    assert_eq!(second.target_index, 1);
    let Some(Update::Tree(tree)) = second.update else {
        panic!("missing second result")
    };
    assert!(tree.valid_tree());
    let root = tree.nodes[0].size.as_ref().unwrap();
    assert_eq!(root.direct.unwrap().logical_bytes, 0);
    assert_eq!(root.subtree.unwrap().logical_bytes, 11);
    assert!(reply.recv_blocking().is_err());
}

#[test]
#[ignore = "read-only analysis coverage for an explicitly chosen folder"]
fn observe_analysis_coverage() {
    let root = PathBuf::from(std::env::var_os("DRIFT_INDEX_TREE").expect("choose a folder"));
    let start = Instant::now();
    let (page, samples) = measured(&root);
    let size = page.folder.unwrap();
    let coverage = size.coverage.unwrap();
    let parent = root.parent().expect("select a folder below a drive");
    let row = platform::entries(parent, || false)
        .unwrap()
        .map(Result::unwrap)
        .find(|row| row.name.as_ref().and_then(platform::decode).as_deref() == root.file_name())
        .unwrap();
    let sample = samples
        .iter()
        .find(|s| s.parent == Some(value(parent)) && s.identity == row.identity)
        .unwrap();
    assert_eq!(sample.coverage.as_ref(), Some(&coverage));
    assert_eq!(
        sample.logical_bytes,
        size.subtree.as_ref().unwrap().logical_bytes
    );
    assert_eq!(sample.observed_unix_ms, page.observed_unix_ms);
    let reasons = coverage
        .omissions
        .iter()
        .map(|&id| IndexOmission::try_from(id).unwrap())
        .collect::<Vec<_>>();
    println!(
        "elapsed={:?} freshness={:?} omissions={reasons:?} seen={:?} samples={}",
        start.elapsed(),
        coverage.freshness(),
        size.subtree,
        samples.len()
    );
}

#[test]
#[ignore = "one-shot folder analysis on the same stable dependency tree"]
fn measure_large_analysis() {
    let root = PathBuf::from(std::env::var_os("DRIFT_INDEX_TREE").expect("choose a fixed tree"));
    let before = memory_mib();
    let started = Instant::now();
    let (page, observations) = measured(&root);
    let elapsed = started.elapsed();
    let folders = observations.len();
    let start = Instant::now();
    let sizes = crate::listing::FolderSizes::from_measurements(observations);
    let grouping = start.elapsed();
    let after = memory_mib();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("folder-sizes.pb");
    let start = Instant::now();
    let mut cache = crate::listing::SizeCache::new(file.clone());
    cache.save(&sizes);
    drop(cache);
    smol::block_on(crate::storage::cache_writes(Some(&file)));
    let save = start.elapsed();
    let disk = fs::metadata(&file).unwrap().len();
    let start = Instant::now();
    let restored = smol::block_on(crate::listing::SizeCache::new(file).load());
    let restore = start.elapsed();
    assert!(sizes == restored);
    println!("cache save={save:?} restore={restore:?} disk={disk}");
    let total = bytes(&page);
    println!(
        "analysis={elapsed:?} grouping={grouping:?} folders={folders} children={} bytes={total} before={before:.2?} after={after:.2?}",
        page.children.len()
    );
    assert_eq!(total, direct(&root)[&root]);
}

#[test]
#[ignore = "read-only benchmark on an explicit stable dependency tree"]
fn measure_large_tree() {
    let root = PathBuf::from(std::env::var_os("DRIFT_INDEX_TREE").expect("choose a fixed tree"));
    let before = memory_mib();
    let started = Instant::now();
    let mut index = collect(&root, Mode::Track, &[]);
    settle(&mut index);
    let build = started.elapsed();
    let loaded = memory_mib();
    let count = index.engine.entries().len();
    let reads = index.reader.reads;
    let request = query(&mut index, ".rs");
    let started = Instant::now();
    let matches = search(&mut index, &request).total;
    let search_time = started.elapsed();
    let total = page(&mut index, &root);
    let observed = total.folder.as_ref().unwrap();
    let after = memory_mib();
    println!(
        "items={count} folders={} reads={reads} build={build:?} search={search_time:?} matches={matches} before={before:.2?} loaded={loaded:.2?} queried={after:.2?} total={:?} coverage={:?}",
        index.engine.folder_count(),
        observed.subtree,
        observed.coverage
    );
    assert_eq!(reads, index.reader.reads);
    let expected = bytes(&total);
    drop(index);
    let start = Instant::now();
    let baseline = direct(&root);
    println!(
        "direct={:?} folders={} bytes={}",
        start.elapsed(),
        baseline.len(),
        baseline[&root]
    );
    assert_eq!(expected, baseline[&root]);
}

#[test]
#[ignore = "runs rustc twice in a disposable incremental build tree"]
fn measure_large_build() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("out");
    fs::create_dir(&root).unwrap();
    let mut index = collect(&root, Mode::Track, &[]);
    for modules in [256, 257] {
        let source: String = (0..modules)
            .map(|i| format!("pub mod m{i} {{ pub fn f(x:u64)->u64 {{x.wrapping_add({i})}} }}\n"))
            .collect();
        fs::write(temp.path().join("sample.rs"), source).unwrap();
        let reads = index.reader.reads;
        let start = Instant::now();
        let mut child = Command::new("rustc")
            .current_dir(temp.path())
            .args([
                "--crate-type=lib",
                "--out-dir=out",
                "-Cincremental=out/cache",
                "sample.rs",
            ])
            .spawn()
            .unwrap();
        let mut refreshes = Vec::new();
        loop {
            if let Some(exit) = child.try_wait().unwrap() {
                assert!(exit.success());
                break;
            }
            if index.changes.as_ref().unwrap().pending() == Some(true) {
                let t = Instant::now();
                index.refresh().unwrap();
                refreshes.push(t.elapsed());
            }
            thread::sleep(Duration::from_millis(2));
        }
        let build = start.elapsed();
        let drained = Instant::now();
        settle(&mut index);
        let tail = drained.elapsed();
        assert_matches_disk(&mut index, &root);
        println!(
            "modules={modules} build={build:?} batches={} slowest={:?} tail={tail:?} entries={} reads={}",
            refreshes.len(),
            refreshes.iter().max(),
            index.engine.entries().len(),
            index.reader.reads - reads
        );
    }
}

#[test]
#[ignore = "real recursive watch on a disposable build tree"]
fn measure_large_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    const DIRS: usize = 32;
    const FILES: usize = 128;
    for n in 0..DIRS {
        let folder = root.join(format!("unit-{n}"));
        fs::create_dir(&folder).unwrap();
        for i in 0..FILES {
            fs::write(folder.join(format!("{i}.obj")), [0; 16]).unwrap();
        }
    }
    let mut index = collect(root, Mode::Track, &[]);
    settle(&mut index);
    let mut total = bytes(&page(&mut index, root));
    let reads = index.reader.reads;
    let mut samples = Vec::new();
    for n in 0..DIRS {
        let folder = root.join(format!("unit-{n}"));
        for i in 0..16 {
            fs::write(folder.join(format!("{i}.obj")), [1; 80]).unwrap();
            total += 64;
        }
        let start = Instant::now();
        loop {
            index.refresh().unwrap();
            let snap = index.snapshot();
            if snap.coverage.unwrap().is_complete_and_current()
                && index
                    .engine
                    .size(0)
                    .unwrap()
                    .confirmed_totals()
                    .unwrap()
                    .logical_bytes
                    == total
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "watch failed to converge"
            );
            thread::sleep(Duration::from_millis(1));
        }
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    println!(
        "files={} bursts={DIRS} changed=16 reads={} median={:?} p95={:?} max={:?}",
        DIRS * FILES,
        index.reader.reads - reads,
        samples[DIRS / 2],
        samples[(DIRS * 95).div_ceil(100) - 1],
        samples[DIRS - 1]
    );
    assert_matches_disk(&mut index, root);
}
