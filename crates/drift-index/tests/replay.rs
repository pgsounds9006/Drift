//! Pure replay tests. Only the opt-in checkpoint benchmark touches disk.
use drift_core::v1::{
    collect_index::Mode,
    index_apply_result::{Outcome, Rejection},
    index_coverage::Freshness,
    index_event::Update,
    index_matches::Outcome as Matches,
    index_seed::Origin,
    path_value::Representation,
    search_index_entries::Source,
    search_request::Order,
    *,
};
use drift_index::{Engine, Search};
use prost::Message;

fn wire<T: Message + Default>(value: T) -> T {
    T::decode(value.encode_to_vec().as_slice()).unwrap()
}
fn text(s: &str) -> PathValue {
    Representation::Text(s.into()).into()
}
fn row(id: u64, parent: u64, name: &str, bytes: Option<u64>) -> IndexedEntry {
    IndexedEntry {
        id,
        parent_id: parent,
        name: Some(text(name)),
        object_id: vec![if bytes.is_some() { 10 } else { id as u8 }],
        kind: if bytes.is_some() {
            ItemKind::File
        } else {
            ItemKind::Folder
        }
        .into(),
        logical_bytes: bytes,
        ..Default::default()
    }
}
fn report(folder_id: u64, freshness: Freshness) -> IndexFolderReport {
    IndexFolderReport {
        folder_id,
        coverage: Some(IndexCoverage {
            freshness: freshness.into(),
            omissions: vec![],
        }),
    }
}
fn changes(upserts: Vec<IndexedEntry>, removed_ids: Vec<u64>) -> Update {
    Update::Batch(IndexBatch {
        upserts,
        removed_ids,
        ..Default::default()
    })
}
fn event(scope: u8, n: u64, update: Update) -> IndexEvent {
    IndexEvent {
        revision: Some(IndexRevision {
            scope_id: vec![scope],
            generation: n,
        }),
        observed_unix_ms: n as i64 * 2,
        update: Some(update),
    }
}
fn submit(index: &mut Engine, input: IndexEvent) -> IndexSnapshot {
    let result = index.apply(input);
    let Some(Outcome::Published(snapshot)) = result.outcome else {
        panic!("{result:?}")
    };
    assert_eq!(snapshot, index.snapshot());
    snapshot
}
fn initial(scope: u8, mode: Mode) -> Engine {
    let mut index = Engine::from_seed(wire(IndexSeed {
        mode: mode.into(),
        next_entry_id: 1,
        origin: Some(Origin::NewScopeId(vec![scope])),
        ..Default::default()
    }))
    .unwrap();
    let mut right = row(4, 2, "y", Some(100));
    right.name = Some(Representation::UnitsLe(vec![0, 216]).into());
    let rows = vec![
        right,
        row(2, 0, "B", None),
        row(3, 1, "x", Some(100)),
        row(1, 0, "A", None),
    ];
    let reports = (0..3).map(|id| report(id, Freshness::Current)).collect();
    let first = submit(
        &mut index,
        wire(event(
            scope,
            1,
            Update::Batch(IndexBatch {
                upserts: rows,
                reports,
                ..Default::default()
            }),
        )),
    );
    assert_eq!(
        first.coverage.unwrap().omissions,
        [IndexOmission::Scanning as i32]
    );
    submit(&mut index, event(scope, 2, Update::ScanFinished(Empty {})));
    index
}
fn page(engine: &Engine, folder_id: u64) -> FolderSizePage {
    let result = engine.folder_size(&ReadIndexFolderSize {
        revision: Some(engine.revision().clone()),
        folder_id,
        request_id: 1,
        offset: 0,
        limit: 20,
    });
    let Some(folder_size_result::Outcome::Page(page)) = result.outcome else {
        panic!("{result:?}")
    };
    page
}
fn bytes(engine: &Engine, id: u64) -> u64 {
    page(engine, id)
        .folder
        .unwrap()
        .subtree
        .unwrap()
        .logical_bytes
}
fn query(engines: &[&Engine]) -> SearchIndexEntries {
    SearchIndexEntries {
        page: Some(SearchRequest {
            query_id: 1,
            limit: 50,
            ..Default::default()
        }),
        sources: engines
            .iter()
            .map(|index| Source {
                revision: Some(index.revision().clone()),
                root_sort_key: Some(text("root")),
                ..Default::default()
            })
            .collect(),
        common: None,
        ..Default::default()
    }
}

#[test]
fn snapshot_and_event_replay_agree_after_alias_change_and_removal() {
    let mut original = initial(1, Mode::Track);
    let mut copy = Engine::from_seed(wire(original.seed().unwrap())).unwrap();
    assert_eq!(bytes(&original, 0), 200);
    let change = event(1, 3, changes(vec![row(3, 1, "x", Some(130))], vec![]));
    submit(&mut original, change.clone());
    submit(&mut copy, wire(change));
    for id in 0..3 {
        assert_eq!(bytes(&copy, id), if id == 0 { 260 } else { 130 });
        assert_eq!(page(&original, id), page(&copy, id));
    }
    let aliases = copy.read_entries(&ReadIndexEntries {
        revision: Some(copy.revision().clone()),
        selection: Some(read_index_entries::Selection::ObjectId(vec![10])),
    });
    let Some(index_entries_result::Outcome::Entries(result)) = aliases.outcome else {
        panic!()
    };
    assert_eq!(
        result.items.iter().map(|e| e.id).collect::<Vec<_>>(),
        [3, 4]
    );
    assert_eq!(
        Search::default().page(&[&copy], &query(&[&copy])),
        Search::default().page(&[&original], &query(&[&original]))
    );
    submit(&mut original, event(1, 4, changes(vec![], vec![4])));
    let mut restored = Engine::from_seed(wire(original.seed().unwrap())).unwrap();
    assert_eq!(restored.next_entry_id(), 5);
    let mut new = row(5, 1, "data", Some(7));
    new.object_id.clear();
    new.name = Some(Representation::Octets(vec![0xfe]).into());
    let next = event(1, 5, changes(vec![new], vec![]));
    submit(&mut restored, wire(next.clone()));
    submit(&mut original, next);
    assert_eq!(restored.seed(), original.seed());
    assert_eq!(bytes(&restored, 0), 137);
}

#[test]
fn rejection_is_atomic_and_does_not_consume_a_generation() {
    use Rejection::*;
    let mut e = initial(1, Mode::Track);
    let before = e.seed();
    let empty = changes(vec![], vec![]);
    for (bad, code) in [
        (event(1, 2, empty.clone()), OutOfSequence),
        (event(1, 4, empty.clone()), OutOfSequence),
        (event(2, 3, empty), WrongScope),
        (
            event(
                1,
                3,
                changes(vec![row(1, 2, "A", None), row(2, 1, "B", None)], vec![]),
            ),
            InvalidTree,
        ),
        (
            event(1, 3, changes(vec![row(5, 3, "child", None)], vec![])),
            InvalidTree,
        ),
        (
            event(1, 3, changes(vec![row(5, 1, "x", None)], vec![])),
            InvalidTree,
        ),
        (
            event(
                1,
                3,
                changes(
                    vec![row(3, 1, "x", Some(10)), row(4, 2, "y", Some(20))],
                    vec![],
                ),
            ),
            ConflictingMetadata,
        ),
        (
            event(1, 3, changes(vec![row(3, 1, "x", Some(10))], vec![1])),
            InvalidTree,
        ),
    ] {
        assert_eq!(e.apply(bad).outcome, Some(Outcome::Rejected(code.into())));
        assert_eq!(e.seed(), before);
        assert_eq!(bytes(&e, 0), 200);
    }
    submit(&mut e, event(1, 3, changes(vec![], vec![4])));
    let old = event(1, 4, changes(vec![row(4, 2, "z", Some(40))], vec![]));
    assert_eq!(
        e.apply(old).outcome,
        Some(Outcome::Rejected(InvalidTree.into()))
    );
    let mut corrupt = e.seed().unwrap();
    corrupt.next_entry_id = 3;
    assert!(Engine::from_seed(corrupt).is_err());
}

#[test]
fn moves_out_of_removed_subtrees_are_independent_of_batch_order() {
    let mut a = initial(1, Mode::Track);
    let mut b = initial(1, Mode::Track);
    let mut rows = vec![
        row(3, 2, "x", Some(15)),
        row(2, 5, "B", None),
        row(5, 0, "new", None),
    ];
    for engine in [&mut a, &mut b] {
        submit(
            engine,
            event(
                1,
                3,
                Update::Batch(IndexBatch {
                    upserts: rows.clone(),
                    removed_ids: vec![1],
                    reports: vec![report(5, Freshness::Current)],
                }),
            ),
        );
        rows.reverse();
        for id in [0, 2, 5] {
            assert_eq!(bytes(engine, id), 30);
        }
        assert_eq!(engine.members(2).count(), 2);
        assert!(engine.entry(1).is_none());
        assert!(
            engine
                .snapshot()
                .coverage
                .unwrap()
                .is_complete_and_current()
        );
    }
    assert_eq!(a.seed(), b.seed());
    submit(
        &mut a,
        event(1, 4, changes(vec![row(2, 0, "survivor", None)], vec![5])),
    );
    assert_eq!(bytes(&a, 0), 30);
    assert_eq!(page(&a, 0).children[0].folder_id, 2);
}

#[test]
fn once_completes_and_tracking_stays_readable_until_cancelled() {
    let mut once = initial(1, Mode::Once);
    let update = event(1, 3, changes(vec![], vec![]));
    assert_eq!(
        once.apply(update).outcome,
        Some(Outcome::Rejected(Rejection::Terminated.into()))
    );
    assert_eq!(bytes(&once, 0), 200);
    assert!(once.seed().is_none());
    for end in [
        Update::Failed(DirectoryError::AccessDenied.into()),
        Update::Cancelled(Empty {}),
    ] {
        let mut e = initial(1, Mode::Track);
        let pending = event(
            1,
            3,
            Update::Batch(IndexBatch {
                reports: vec![report(0, Freshness::Pending)],
                ..Default::default()
            }),
        );
        let before = submit(&mut e, pending);
        let input = query(&[&e]);
        let mut search = Search::default();
        for _ in 0..3 {
            assert!(matches!(
                search.page(&[&e], &input).outcome,
                Some(Matches::Page(_))
            ));
            assert_eq!(
                page(&e, 0).folder.unwrap().coverage.unwrap().freshness(),
                Freshness::Pending
            );
            assert_eq!(before, e.snapshot());
        }
        e.apply(event(1, 4, end));
        assert_eq!(
            search.page(&[&e], &input).outcome,
            Some(Matches::Error(SearchError::Expired.into()))
        );
        assert_eq!(
            e.apply(event(1, 5, changes(vec![], vec![]))).outcome,
            Some(Outcome::Rejected(Rejection::Terminated.into()))
        );
        assert!(e.seed().is_none());
    }
}

#[test]
fn multi_scope_order_precedes_pagination_and_hiding_never_changes_totals() {
    let a = initial(1, Mode::Track);
    let b = initial(2, Mode::Track);
    let engines = [&b, &a];
    let mut input = query(&engines);
    let mut search = Search::default();
    for order in [Order::Name, Order::Location, Order::Size, Order::Modified] {
        for descending in [false, true] {
            input.page = Some(SearchRequest {
                query_id: 1,
                order: order.into(),
                limit: 30,
                descending,
                ..Default::default()
            });
            let Some(Matches::Page(all)) = search.page(&engines, &input).outcome else {
                panic!()
            };
            assert_eq!(all.total, 8);
            assert_eq!(all.matches[0].source_index, 1);
            let mut joined = vec![];
            for offset in [0, 3, 6, 8] {
                let req = input.page.as_mut().unwrap();
                req.limit = 3;
                req.offset = offset;
                let Some(Matches::Page(slice)) =
                    search.page(&engines, &wire(input.clone())).outcome
                else {
                    panic!()
                };
                joined.extend(slice.matches);
            }
            assert_eq!(all.matches, joined);
        }
    }
    input.page = Some(SearchRequest {
        query_id: 1,
        limit: 30,
        query: "x".into(),
        ..Default::default()
    });
    input.sources[0].hidden_ids.push(1);
    input.common = Some(IndexNameRules {
        exclude_folders: vec!["b*".into()],
        ..Default::default()
    });
    for src in &mut input.sources {
        src.case_sensitive = Some(false);
    }
    let Some(Matches::Page(hit)) = search.page(&engines, &input).outcome else {
        panic!()
    };
    assert_eq!(hit.total, 1);
    assert_eq!(hit.matches[0].parents, [text("A")]);
    assert_eq!(hit.matches[0].source_index, 1);
    input.sources[1].rules = Some(IndexNameRules {
        exclude_files: vec!["?".into()],
        ..Default::default()
    });
    let Some(Matches::Page(empty)) = search.page(&engines, &input).outcome else {
        panic!()
    };
    assert_eq!(empty.total, 0);
    assert_eq!(empty.sources, [b.snapshot(), a.snapshot()]);
    assert_eq!((bytes(&a, 0), bytes(&b, 0)), (200, 200));
    input.sources[1].revision.as_mut().unwrap().generation += 1;
    assert_eq!(
        search.page(&engines, &input).outcome,
        Some(Matches::Error(SearchError::Expired.into()))
    );
}

#[test]
fn a_warm_name_column_tracks_renames_moves_deletions_and_new_files() {
    let mut engine = initial(1, Mode::Track);
    let mut pages = Search::default();
    let names = |pages: &mut Search, index: &Engine, term: &str| {
        let mut input = query(&[index]);
        input.page.as_mut().unwrap().query = term.to_owned();
        input.sources[0].root_search_text = "docs".to_owned();
        let Some(Matches::Page(page)) = pages.page(&[index], &input).outcome else {
            panic!()
        };
        page.matches
            .into_iter()
            .map(|m| m.entry.unwrap().id)
            .collect::<Vec<_>>()
    };
    engine.prepare_search(|| true);
    assert_eq!(names(&mut pages, &engine, r"docs\a\x"), [3]);
    assert_eq!(names(&mut pages, &engine, "file:").len(), 2);
    submit(
        &mut engine,
        event(
            1,
            3,
            changes(
                vec![
                    row(2, 0, "Renamed", None),
                    row(3, 2, "Moved.txt", Some(100)),
                    row(5, 1, "New.txt", Some(100)),
                ],
                vec![4],
            ),
        ),
    );
    assert!(names(&mut pages, &engine, r"docs\a\x").is_empty());
    assert!(names(&mut pages, &engine, "exact:B").is_empty());
    assert_eq!(names(&mut pages, &engine, r"docs\renamed\moved"), [3]);
    assert_eq!(names(&mut pages, &engine, r"docs\a\new"), [5]);
    assert_eq!(names(&mut pages, &engine, "file:"), [3, 5]);
    submit(&mut engine, event(1, 4, changes(vec![], vec![2])));
    assert_eq!(names(&mut pages, &engine, "file:"), [5]);
}

#[test]
fn jumping_between_unsorted_pages_preserves_long_ties_and_source_order() {
    let build = |scope| {
        let mut index = Engine::new(vec![scope], Mode::Track).unwrap();
        let rows = (1..=1549)
            .map(|id| {
                let suffix = id * 237 % 1549;
                let prefix = if suffix % 2 == 0 {
                    "기계설계Project-"
                } else {
                    "기계설계PROJECT-"
                };
                let mut file = row(id, 0, &format!("{prefix}{suffix:04}"), Some(suffix % 5));
                file.object_id.clear();
                file
            })
            .collect();
        submit(&mut index, event(scope, 1, changes(rows, vec![])));
        index
    };
    let a = build(1);
    let b = build(2);
    let engines = [&b, &a];
    let mut input = query(&engines);
    let mut search = Search::default();
    for order in [Order::Name, Order::Size] {
        for descending in [false, true] {
            let mut expected: Vec<_> = (1..=1549_u64).collect();
            expected.sort_unstable_by_key(|id| {
                let suffix = id * 237 % 1549;
                let primary = if order == Order::Size {
                    suffix % 5
                } else {
                    suffix
                };
                (
                    if descending {
                        u64::MAX - primary
                    } else {
                        primary
                    },
                    suffix,
                )
            });
            for offset in [1413, 3000, 0, 999, 1450, 3098, 31] {
                input.page = Some(SearchRequest {
                    query_id: 1,
                    order: order.into(),
                    offset,
                    limit: 219,
                    descending,
                    ..Default::default()
                });
                let Some(Matches::Page(page)) = search.page(&engines, &input).outcome else {
                    panic!()
                };
                assert_eq!(page.total, 3098);
                assert_eq!(page.matches.len(), (3098 - offset).min(219) as usize);
                for (i, hit) in page.matches.iter().enumerate() {
                    let position = i + offset as usize;
                    assert_eq!(hit.source_index as usize, 1 - position % 2);
                    assert_eq!(hit.entry.as_ref().unwrap().id, expected[position / 2]);
                }
            }
        }
    }
}

#[test]
fn object_lookup_preserves_each_name_across_growth_deletion_and_reinsertion() {
    let mut engine = Engine::new(vec![1], Mode::Track).unwrap();
    let file = |id: u64, size: u64| {
        let mut item = row(id, 0, &format!("name-{id}"), Some(size));
        item.object_id = (id % 1024).to_le_bytes().to_vec();
        item
    };
    let names = |index: &Engine, object: u64| {
        let mut ids = index
            .aliases(&object.to_le_bytes())
            .map(|r| r.id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    };
    let batch = IndexBatch {
        upserts: (1..=4096).map(|id| file(id, 3)).collect(),
        reports: vec![report(0, Freshness::Current)],
        ..Default::default()
    };
    submit(&mut engine, event(1, 1, Update::Batch(batch)));
    submit(&mut engine, event(1, 2, Update::ScanFinished(Empty {})));
    assert_eq!(names(&engine, 1), [1, 1025, 2049, 3073]);
    submit(
        &mut engine,
        event(1, 3, changes(vec![file(2049, 8)], vec![1, 1025])),
    );
    assert_eq!(names(&engine, 1), [2049, 3073]);
    assert_eq!(bytes(&engine, 0), 4092 * 3 + 2 * 8);
    submit(
        &mut engine,
        event(1, 4, changes(vec![file(4097, 5)], vec![])),
    );
    assert_eq!(names(&engine, 1), [2049, 3073, 4097]);
    assert_eq!(bytes(&engine, 0), 4092 * 3 + 3 * 5);
    for id in 2..=1023 {
        assert_eq!(names(&engine, id), [id, id + 1024, id + 2048, id + 3072]);
    }
}

fn checkpoint_request() -> CollectIndex {
    CollectIndex {
        scope_id: vec![1],
        mode: Mode::Track.into(),
        root: Some(text("scope")),
        excluded: vec![],
    }
}

#[test]
fn saved_generations_cannot_complete_a_new_walk_or_reserve_unmatched_ids() {
    use drift_index::checkpoint::Checkpoint;
    use std::path::Path;
    let mut db = Checkpoint::open(Path::new(":memory:")).unwrap();
    let mut index = initial(1, Mode::Track);
    let request = checkpoint_request();
    db.save(&mut index, &request, b"root", Some(4), None)
        .unwrap();
    let (mut scan, _) = db
        .recheck(&request, b"root", None, |_| true)
        .unwrap()
        .unwrap();
    assert!(scan.scanning());
    assert!(scan.snapshot().revision.is_none());
    assert_eq!(scan.entries().len(), 0);
    assert_eq!(
        scan.apply(event(1, 3, Update::ScanFinished(Empty {})))
            .outcome,
        Some(Outcome::Rejected(Rejection::InvalidEvent.into()))
    );
    let mut directory = row(1, 0, "A", None);
    let addition = |entry| event(1, 3, changes(vec![entry], vec![]));
    assert_eq!(
        scan.apply(addition(directory.clone())).outcome,
        Some(Outcome::Rejected(Rejection::InvalidTree.into()))
    );
    directory.id = 0;
    scan.match_saved_entries(0, std::slice::from_mut(&mut directory));
    assert_eq!(directory.id, 1);
    directory.name = Some(text("changed"));
    assert_eq!(
        scan.apply(addition(directory)).outcome,
        Some(Outcome::Rejected(Rejection::InvalidTree.into()))
    );
    assert!(scan.seed().is_none());
    assert!(db.save(&mut scan, &request, b"root", None, None).is_err());
    let (saved, _) = db.restore(&request, b"root", None).unwrap().unwrap();
    assert_eq!(saved.seed(), index.seed());
}

#[test]
fn sparse_ids_survive_full_and_incremental_checkpoint_writes() {
    use drift_index::checkpoint::Checkpoint;
    use std::path::Path;
    let request = checkpoint_request();
    let mut db = Checkpoint::open(Path::new(":memory:")).unwrap();
    let mut index = initial(1, Mode::Track);
    for (n, id, old) in [(3, 1_000_001, 3), (4, 2_000_001, 1_000_001)] {
        let change = changes(vec![row(id, 1, "replacement", Some(100))], vec![old]);
        submit(&mut index, event(1, n, change));
        db.save(&mut index, &request, b"root", None, None).unwrap();
        let (saved, _) = db.restore(&request, b"root", None).unwrap().unwrap();
        assert_eq!(saved.seed(), index.seed());
        assert_eq!(saved.next_entry_id(), id + 1);
        assert!(saved.entry(old).is_none());
    }
}

#[test]
fn sqlite_checkpoint_preserves_pending_state_even_when_no_entry_changed() {
    use drift_index::checkpoint::Checkpoint;
    use std::path::Path;
    let mut db = Checkpoint::open(Path::new(":memory:")).unwrap();
    let mut index = initial(1, Mode::Track);
    let request = checkpoint_request();
    db.save(&mut index, &request, b"root", Some(4), None)
        .unwrap();
    for (n, state) in [(3, Freshness::Pending), (4, Freshness::Current)] {
        let batch = IndexBatch {
            reports: vec![report(0, state)],
            ..Default::default()
        };
        submit(&mut index, event(1, n, Update::Batch(batch)));
        db.save(&mut index, &request, b"root", Some(4), None)
            .unwrap();
        let (restored, last) = db.restore(&request, b"root", None).unwrap().unwrap();
        assert_eq!(last, Some(4));
        assert_eq!(restored.seed(), index.seed());
        assert_eq!(page(&restored, 0), page(&index, 0));
    }
    assert!(db.restore(&request, b"replaced", None).is_err());
}

#[test]
fn unknown_size_is_propagated_and_a_missing_report_does_not_certify_zero() {
    let mut e = initial(1, Mode::Track);
    let mut change = e.entry(3).unwrap().clone();
    change.logical_bytes = None;
    submit(
        &mut e,
        event(
            1,
            3,
            changes(vec![change, row(5, 0, "empty", None)], vec![]),
        ),
    );
    assert_eq!(e.entry(4).unwrap().logical_bytes, None);
    assert!(e.size(0).unwrap().confirmed_totals().is_none());
    assert!(e.size(5).unwrap().confirmed_totals().is_none());
    let mut zero = e.entry(4).unwrap().clone();
    zero.logical_bytes = Some(0);
    submit(
        &mut e,
        event(
            1,
            4,
            Update::Batch(IndexBatch {
                upserts: vec![zero],
                reports: vec![report(5, Freshness::Current)],
                ..Default::default()
            }),
        ),
    );
    assert_eq!(
        e.size(0).unwrap().confirmed_totals().unwrap().logical_bytes,
        0
    );
    assert_eq!(e.size(5).unwrap().confirmed_totals().unwrap().files, 0);
}

#[test]
fn search_syntax_uses_the_pinned_tree_and_time_across_pages() {
    let mut engine = Engine::new(vec![53], Mode::Track).unwrap();
    let mut rows = vec![
        row(1, 0, "Test Files", None),
        row(2, 1, "[2026] 설계 보고서.PDF", Some(1024)),
        row(3, 1, "설계 보고서 초안.docx", Some(1345)),
        row(4, 0, "Report final.pdf", Some(3_000_000)),
        row(5, 0, "report draft.pdf", Some(300)),
        row(6, 0, "Café.txt", Some(0)),
    ];
    for r in &mut rows {
        r.object_id = vec![r.id as u8];
        if r.id == 2 {
            r.modified_unix_ms = Some(1_700_000_000_000);
        }
        r.hidden = r.id == 5;
    }
    submit(
        &mut engine,
        event(
            53,
            1,
            Update::Batch(IndexBatch {
                upserts: rows,
                reports: vec![report(0, Freshness::Current), report(1, Freshness::Current)],
                ..Default::default()
            }),
        ),
    );
    submit(&mut engine, event(53, 2, Update::ScanFinished(Empty {})));
    let mut input = query(&[&engine]);
    input.reference_unix_ms = Some(1_700_000_000_000);
    input.utc_offset_seconds = 9 * 3600;
    input.sources[0].root_search_text = r"C:\Work".into();
    let mut search = Search::default();
    for (term, wanted) in [
        ("[2026]", vec![2]),
        ("설계&sp:보고서", vec![2, 3]),
        ("&#x52:eport&sp:final", vec![4]),
        ("&#82:eport", vec![4, 5]),
        ("regex:final&vert:draft", vec![4, 5]),
        ("wildcards:report", vec![]),
        ("wildcards:report*", vec![4, 5]),
        (r"C:\**\*.pdf", vec![2, 4, 5]),
        (r"C:\*\*.pdf", vec![4, 5]),
        (r#"filelist:"Report final.pdf";Café.txt"#, vec![4, 6]),
        (r#"filelist:"Report final.pdf|Café.txt""#, vec![4, 6]),
        (r#"filelist:"Report final.pdf;Café.txt""#, vec![]),
        (
            r#"filelist:"C:\Work\Report final.pdf";"Café.txt""#,
            vec![4, 6],
        ),
        (r#"filelist:*.pdf"#, vec![2, 4, 5]),
        ("*.pdf", vec![2, 4, 5]),
        (r#"file: "설계 보고서" !초안"#, vec![2]),
        ("ext:pdf;docx !draft", vec![2, 3, 4]),
        ("설계|report ext:pdf", vec![2, 4, 5]),
        ("<설계 초안> | <Report final>", vec![3, 4]),
        ("<설계|report> !<draft|초안>", vec![2, 4]),
        ("file: case:Report", vec![4]),
        ("file: case:<Report|Café>", vec![4, 6]),
        ("folder:test", vec![1]),
        ("file: ext:docx|ext:txt", vec![3, 6]),
        ("c: !d: *.pdf", vec![2, 4, 5]),
        (r#""C:\Work\Test Files\""#, vec![2, 3]),
        (r#"parent:"C:\Work" ext:pdf"#, vec![4, 5]),
        (r#"path:"Test Files" file:"#, vec![2, 3]),
        (r#"regex:"^report (draft|final)\.pdf$""#, vec![4, 5]),
        ("exact:CAFE.txt", vec![6]),
        ("diacritics:cafe", vec![]),
        ("attrib:h", vec![5]),
        ("size:1kb", vec![2, 3]),
        ("size:=1kb", vec![2]),
        ("size:>=1kb size:<2kb", vec![2, 3]),
        ("size:10..500", vec![5]),
        ("dm:today", vec![2]),
        ("dm:2023-11-15", vec![2]),
        ("dm:2023-11-14", vec![]),
        ("dm:202311", vec![2]),
        ("dm:11/2023", vec![2]),
        ("dm:231115", vec![2]),
        ("dm:2023-11-15T07", vec![2]),
        ("date-modified:20231115T0713", vec![2]),
        (r#"dm:"2023-11-15 07:13:20""#, vec![2]),
        ("dm:2023-11-15T07:13:20.000", vec![2]),
        ("dm:2023-11-15T07:13:20.001", vec![]),
        ("dm:2023-11-15T07:00..2023-11-15T07:13", vec![2]),
        ("dm:>=2023-11-15T07:13:21", vec![]),
        ("dm:>=2023-11-01 dm:<2023-12-01", vec![2]),
        ("*.??? !*.txt", vec![2, 4, 5]),
        ("report <draft|final>", vec![4, 5]),
        (r#"file: ext:pdf !attrib:h"#, vec![2, 4]),
        (r#"*.*"#, vec![2, 3, 4, 5, 6]),
        (r#"file: *.txt"#, vec![6]),
        (r#"file: file:"#, vec![2, 3, 4, 5, 6]),
        (r#"ext:pdf"#, vec![2, 4, 5]),
        (r#"file: size:2mb..3mb"#, vec![4]),
        (r#"foo|report draft"#, vec![5]),
        (r#"report | 설계 !draft"#, vec![2, 3, 4]),
        (r#"ww:report"#, vec![4, 5]),
        (r#"stem:report"#, vec![4, 5]),
        (r#"startwith:report"#, vec![4, 5]),
        (r#"endwith:.txt"#, vec![6]),
        (r#"size:empty"#, vec![6]),
        (r#"file: size:tiny"#, vec![2, 3, 5]),
        (r#"doc:"#, vec![2, 3, 4, 5, 6]),
        (r#"file: ext:"#, vec![]),
        (r#"file: *.p?f"#, vec![2, 4, 5]),
        (r#"regex:^report|café"#, vec![4, 5, 6]),
        (r#"file: !ext:pdf;txt"#, vec![3]),
        (r#"file: "*.pdf""#, vec![2, 4, 5]),
        (r#"file:!report"#, vec![2, 3, 6]),
        (r#"doc:case:Report"#, vec![4]),
        (r#"doc:<설계|Report>"#, vec![2, 3, 4, 5]),
        (r#"folder:doc:"#, vec![]),
        (r#"doc:ext:pdf"#, vec![2, 4, 5]),
        (r#"case:doc:report"#, vec![4, 5]),
        (r#"ext:*.txt"#, vec![6]),
        (r#"ext:*"#, vec![2, 3, 4, 5, 6]),
        (r#"ext:*.*"#, vec![2, 3, 4, 5, 6]),
        (r#"size:2mb..2mb"#, vec![]),
        (r#"size:1..3kb"#, vec![2, 3, 5]),
        (r#"size:1kb.."#, vec![2, 3, 4]),
        (r#"size:..1kb"#, vec![2, 5, 6]),
        (r#"size:0kb"#, vec![5, 6]),
        (r#"size:!1kb"#, vec![4, 5, 6]),
        (r#"size:!=1kb"#, vec![3, 4, 5, 6]),
        (r#"size:2.8mb"#, vec![4]),
        (r#"size:>1mb"#, vec![4]),
        (r#"size:1mb-2mb"#, vec![]),
        (r#"metric:size:1kb"#, vec![2, 3]),
        (r#"file:!*.pdf"#, vec![3, 6]),
        (r#"file:!<*.pdf|*.txt>"#, vec![3]),
        (r#"noregex:Report"#, vec![4, 5]),
        (r#"ext:pdf;*docx"#, vec![2, 3, 4, 5]),
        (r#"extension:df"#, vec![2, 4, 5]),
        (r#"extension:pdf"#, vec![2, 4, 5]),
        (r#"path:*Test*"#, vec![1, 2, 3]),
        (r#"path:*\*.pdf"#, vec![2, 4, 5]),
        (r#"**\*.pdf"#, vec![2, 4, 5]),
    ] {
        input.page.as_mut().unwrap().query = term.into();
        let Some(Matches::Page(data)) = search.page(&[&engine], &input).outcome else {
            panic!("rejected: {term}")
        };
        let mut got = data
            .matches
            .into_iter()
            .map(|m| m.entry.unwrap().id)
            .collect::<Vec<_>>();
        got.sort_unstable();
        assert_eq!(got, wanted, "{term}");
    }
    for term in [
        "content:secret",
        "size:??",
        "regex:[",
        "abc|",
        ">",
        "<a b",
        "foo:query",
        "dm:nonsense",
        "dm:last4294967295years",
        "dm:2023-02-29",
        "dm:2023-11-15T25:13",
        "dm:2023-11-15T",
        "&#xdead:",
        "&#0:",
    ] {
        input.page.as_mut().unwrap().query = term.into();
        assert_eq!(
            search.page(&[&engine], &input).outcome,
            Some(Matches::Error(SearchError::UnsupportedQuery.into())),
            "{term}"
        );
    }
    // Shift the clock 23 h 50 min forward across local midnight. A rolling
    // day can still match yesterday, while a new calendar day cannot.
    input.reference_unix_ms = Some(1_700_000_000_000 + 85_800_000);
    for (term, count) in [
        ("dm:today", 0),
        ("dm:yesterday", 1),
        ("dm:lastday", 1),
        ("dm:past24hours", 1),
        ("dm:23h", 0),
        ("dm:1day", 1),
        ("dm:lastweek", 1),
        ("dm:prevweek", 0),
        ("dm:2months", 1),
        ("dm:prevmonth", 0),
        ("dm:prevyear", 0),
        ("dm:lastyear", 1),
    ] {
        input.page.as_mut().unwrap().query = term.into();
        let Some(Matches::Page(page)) = search.page(&[&engine], &input).outcome else {
            panic!("rejected: {term}")
        };
        assert_eq!(page.total, count, "{term}");
    }
    input.page.as_mut().unwrap().query = "report".into();
    assert_eq!(
        search.page_while(&[&engine], &input, || false).outcome,
        Some(Matches::Error(SearchError::Expired.into()))
    );
}

#[test]
fn folder_conditions_and_duplicates_consider_only_visible_rows() {
    let mut engine = Engine::new(vec![54], Mode::Track).unwrap();
    let mut rows = vec![
        row(1, 0, "Test Files", None),
        row(2, 1, "mini.txt", Some(0)),
        row(3, 1, "other.txt", Some(1)),
        row(4, 0, "Empty", None),
        row(5, 0, "Empty name.txt", Some(0)),
        row(6, 0, "Duplicate.txt", Some(2)),
        row(7, 1, "Duplicate.txt", Some(3)),
        row(8, 0, "Blank", None),
        row(9, 8, "inner", None),
        row(10, 9, "picture.jpg", Some(4)),
        row(11, 0, "Alpha", None),
        row(12, 11, "two.pdf", Some(5)),
        // A directory not yet enumerated must never match empty:.
        row(13, 0, "unknown", None),
    ];
    for row in &mut rows {
        row.object_id = vec![row.id as u8];
    }
    submit(
        &mut engine,
        event(
            54,
            1,
            Update::Batch(IndexBatch {
                upserts: rows,
                reports: [0, 1, 4, 8, 9, 11]
                    .map(|id| report(id, Freshness::Current))
                    .into(),
                ..Default::default()
            }),
        ),
    );
    let mut input = query(&[&engine]);
    input.sources[0].root_search_text = r"C:\Work".into();
    let mut search = Search::default();
    let mut matches = |term: &str, hidden: Vec<u64>| {
        input.sources[0].hidden_ids = hidden;
        input.page.as_mut().unwrap().query = term.into();
        let Some(Matches::Page(data)) = search.page(&[&engine], &input).outcome else {
            panic!("rejected: {term}")
        };
        let mut ids = data
            .matches
            .into_iter()
            .map(|m| m.entry.unwrap().id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    };
    for (term, expected) in [
        (r#"empty:"#, vec![4]),
        (r#"folders: childcount:0"#, vec![4]),
        (r#"folders: childfilecount:0"#, vec![4, 8]),
        (r#"child:txt"#, vec![1]),
        (r#"child:*"#, vec![1, 8, 9, 11]),
        (r#"childfile:txt"#, vec![1]),
        (r#"childfolder:in"#, vec![8]),
        (r#"child:ext:pdf"#, vec![11]),
        (r#"dupe:"#, vec![6, 7]),
        (r#"file:dupe:"#, vec![6, 7]),
        (r#"sizedupe:"#, vec![1, 2, 4, 5, 8, 9, 11]),
        (r#"folder:dupe:"#, vec![]),
        (r#"dupe:name"#, vec![6, 7]),
        (r#"ext:*"#, vec![2, 3, 5, 6, 7, 10, 12]),
        (r#"ext:"#, vec![]),
        (r#"ext:txt;"#, vec![2, 3, 5, 6, 7]),
        (r#"ext:txt;pdf"#, vec![2, 3, 5, 6, 7, 12]),
        (r#"stem:Duplicate"#, vec![6, 7]),
        (r#"parentname:blank"#, vec![9]),
        (r#"path:empty"#, vec![4, 5]),
        (r#"path:*blank*"#, vec![8, 9, 10]),
        (r#"file:regex:^duplicate"#, vec![6, 7]),
        (r#"file:!Duplicate"#, vec![2, 3, 5, 10, 12]),
        (r#"file:!txt"#, vec![10, 12]),
        (r#"!file:txt"#, vec![1, 4, 8, 9, 10, 11, 12]),
        (r#"!folder:empty"#, vec![1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12]),
        (r#"file:empty"#, vec![5]),
        (r#"!empty:"#, vec![1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12]),
        (r#"isfolder:"#, vec![1, 4, 8, 9, 11]),
        (r#"size:empty"#, vec![2, 5]),
        (r#"size:0"#, vec![2, 5]),
        (r#"ext:txt dupe:"#, vec![6, 7]),
        (r#"folder:len:5"#, vec![4, 8, 9, 11]),
        (r#"size:!0"#, vec![3, 6, 7, 10, 12]),
        (r#"size:>=1"#, vec![3, 6, 7, 10, 12]),
        (r#"size:1-2"#, vec![3, 6]),
        (r#"size:1..2"#, vec![3, 6]),
        (r#"size:1kb-2kb"#, vec![]),
        (r#"file:case:txt"#, vec![2, 3, 5, 6, 7]),
        (r#"file:nowhole:pic"#, vec![10]),
        (r#"exact:mini.txt"#, vec![2]),
        (r#"ww:mini"#, vec![2]),
        (r#"*.pdf|*.txt"#, vec![2, 3, 5, 6, 7, 12]),
        (r#"path:**\inner\*"#, vec![10]),
        (r#"name:*.jpg"#, vec![10]),
        (r#"folder:childfoldercount:>0"#, vec![8]),
    ] {
        assert_eq!(matches(term, vec![13]), expected, "{term}");
    }
    assert_eq!(matches("empty:", vec![]), vec![4]);
    assert!(matches("dupe:", vec![1]).is_empty());
    assert!(matches("child:duplicate", vec![7]).is_empty());
    assert_eq!(matches("childcount:2", vec![7]), vec![1]);
}

/// Broad matches exercise the time to the first screen and a later page
/// separately. This fixture has no dependency on a machine's drives.
fn million_entries() -> Engine {
    let mut engine = Engine::new(vec![1], Mode::Track).unwrap();
    let mut id = 0;
    for batch in 1..=40 {
        let mut data = IndexBatch::default();
        if batch == 1 {
            data.reports.push(report(0, Freshness::Current));
        }
        for _ in 0..500 {
            id += 1;
            let folder = id;
            data.upserts
                .push(row(folder, 0, &format!("project-{id}"), None));
            data.reports.push(report(folder, Freshness::Current));
            for file in 0..49 {
                id += 1;
                let ext = ["pdf", "xlsx", "cpp", "h", "png", "rs", "txt"][file % 7];
                let prefix = if folder % 7 == 0 { "설계" } else { "Report" };
                let name = format!("{prefix}-{:08}.{ext}", id * 3929 % 1_000_003);
                let mut r = row(id, folder, &name, Some(id % 5000));
                r.object_id = id.to_le_bytes().to_vec();
                data.upserts.push(r);
            }
        }
        submit(&mut engine, event(1, batch, Update::Batch(data)));
    }
    submit(&mut engine, event(1, 41, Update::ScanFinished(Empty {})));
    engine
}

#[test]
#[ignore = "release-mode SQLite write and reload cost with one million entries"]
fn measure_large_checkpoint() {
    use drift_index::checkpoint::Checkpoint;
    use std::time::Instant;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("index.sqlite");
    let mut db = Checkpoint::open(&path).unwrap();
    let request = checkpoint_request();
    let mut engine = million_entries();
    let started = Instant::now();
    db.save(&mut engine, &request, b"root", Some(1), None)
        .unwrap();
    let write = started.elapsed();
    let end = engine.next_entry_id();
    drop((engine, db));
    let bytes = path.metadata().unwrap().len();
    let started = Instant::now();
    let db = Checkpoint::open(&path).unwrap();
    let (index, _) = db
        .recheck(&request, b"root", None, PathValue::valid)
        .unwrap()
        .unwrap();
    assert_eq!(index.next_entry_id(), end);
    assert_eq!(index.entries().len(), 0);
    eprintln!(
        "write={write:?} bytes={bytes} read_and_validate={:?}",
        started.elapsed()
    );
}

#[test]
#[ignore = "release-mode latency measurement with one million entries"]
fn measure_large_queries() {
    use std::time::Instant;
    let begin = Instant::now();
    let engine = million_entries();
    let packed = Instant::now();
    engine.prepare_search(|| true);
    eprintln!(
        "{} entries in {:?} (names {:?})",
        engine.entries().len(),
        begin.elapsed(),
        packed.elapsed()
    );
    let mut pages = Search::default();
    let mut input = SearchIndexEntries {
        sources: vec![Source {
            revision: Some(engine.revision().clone()),
            root_sort_key: Some(text("root")),
            root_search_text: r"C:\Work".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    for (n, (term, order)) in [
        ("file:", Order::Name),
        ("report", Order::Name),
        ("설계 ext:pdf", Order::Name),
        ("20261229", Order::Name),
        ("*.cpp", Order::Name),
        ("size:>100", Order::Size),
        ("path:project-1", Order::Location),
    ]
    .into_iter()
    .enumerate()
    {
        input.page = Some(SearchRequest {
            query_id: n as u64 + 1,
            query: term.into(),
            limit: 128,
            order: order.into(),
            ..Default::default()
        });
        let now = Instant::now();
        let Some(Matches::Page(first)) = pages.page(&[&engine], &input).outcome else {
            panic!("{term}")
        };
        let elapsed = now.elapsed();
        let now = Instant::now();
        input.page.as_mut().unwrap().offset = first.total / 2;
        let Some(Matches::Page(other)) = pages.page(&[&engine], &input).outcome else {
            panic!("{term}")
        };
        assert_eq!(first.total, other.total);
        eprintln!(
            "{term} {:?} {} first {:?}, middle {:?}",
            order,
            first.total,
            elapsed,
            now.elapsed()
        );
    }
}
