use drift_core::v1::{
    CollectIndex, Empty, FolderSize, FolderSizePage, FolderSizeRequest, FolderSizeResult,
    FolderTotals, IndexBatch, IndexCoverage, IndexEvent, IndexOmission, IndexRevision,
    IndexSearchRequest, IndexSearchResult, IndexSnapshot, IndexedEntry, ItemKind, PathValue,
    SearchError, SearchHit, SearchPage, SearchRequest, SearchResult, collect_index::Mode,
    folder_size_result::Outcome, index_coverage::Freshness, index_event::Update,
    path_value::Representation,
};
use prost::Message;

fn replay<T: Message + Default>(value: &T) -> T {
    T::decode(value.encode_to_vec().as_slice()).unwrap()
}

fn revision(scope: u8, generation: u64) -> IndexRevision {
    IndexRevision {
        scope_id: vec![scope],
        generation,
    }
}

#[test]
fn command_acknowledges_a_revision_even_when_it_is_zero() {
    use drift_core::v1::{IndexConfigurationResult, index_configuration_result::Outcome};
    for revision in [0, u64::MAX] {
        let reply = IndexConfigurationResult {
            outcome: Some(Outcome::Revision(revision)),
        };
        assert_eq!(replay(&reply), reply);
    }
}

#[test]
fn direct_files_are_bound_to_the_analysis_and_original_totals() {
    use drift_core::v1::{
        AnalysisFile, AnalysisFolderRef, DirectoryError, ReadAnalysisFiles,
        analysis_files_result::failure::Reason,
    };
    let scope = AnalysisFolderRef {
        request_id: 8,
        target_index: 2,
        folder_id: 13,
    };
    let mut read = replay(&ReadAnalysisFiles {
        scope: Some(scope),
        path: Some(path(r"C:\folder")),
        directory_object_id: vec![1],
        revision: Some(revision(1, 7)),
        direct: Some(FolderTotals {
            files: 2,
            logical_bytes: 7,
            folders: 3,
        }),
    });
    let file = |n, logical_bytes| AnalysisFile {
        name: Some(path(n)),
        logical_bytes,
        hidden: true,
    };
    let entries = vec![file("one", Some(7)), file("two", None)];
    let ok = replay(&read.listed(entries.clone()));
    assert_eq!(ok.clone().into_files(&read).unwrap(), entries);
    // A consumer can receive a wire result that bypassed the producer helper.
    for name in [None, Some(path("")), Some(path("bad\0name"))] {
        let mut received = ok.clone();
        let Some(drift_core::v1::analysis_files_result::Outcome::Files(files)) =
            &mut received.outcome
        else {
            panic!("files expected");
        };
        files.entries[0].name = name;
        assert!(matches!(
            replay(&received).into_files(&read),
            Err(Reason::InvalidRequest(_))
        ));
    }
    let mut differing = read.clone();
    differing.direct.as_mut().unwrap().logical_bytes += 1;
    assert!(matches!(
        ok.clone().into_files(&differing),
        Err(Reason::Changed(_))
    ));
    for code in [0, i32::MAX] {
        assert!(matches!(
            replay(&read.failed(Reason::Read(code))).into_files(&read),
            Err(Reason::InvalidRequest(_))
        ));
    }
    for other in [
        AnalysisFolderRef {
            request_id: 9,
            ..scope
        },
        AnalysisFolderRef {
            target_index: 1,
            ..scope
        },
        AnalysisFolderRef {
            folder_id: 0,
            ..scope
        },
    ] {
        assert!(matches!(
            ok.clone().into_files(&ReadAnalysisFiles {
                scope: Some(other),
                ..read.clone()
            }),
            Err(Reason::InvalidRequest(_))
        ));
    }
    for changed in [
        vec![file("one", Some(7))],
        vec![file("one", Some(7)), file("two", Some(1))],
        vec![file("one", Some(u64::MAX)), file("two", Some(8))],
    ] {
        assert!(matches!(
            replay(&read.listed(changed)).into_files(&read),
            Err(Reason::Changed(_))
        ));
    }
    let failure = Reason::Read(DirectoryError::AccessDenied.into());
    assert_eq!(
        replay(&read.failed(failure)).into_files(&read),
        Err(failure)
    );
    read.directory_object_id.clear();
    assert!(!read.valid());
    assert!(matches!(
        read.listed(entries).into_files(&read),
        Err(Reason::InvalidRequest(_))
    ));
}

fn path(name: &str) -> PathValue {
    Representation::Text(name.to_owned()).into()
}

fn current() -> IndexCoverage {
    IndexCoverage {
        freshness: Freshness::Current.into(),
        omissions: vec![],
    }
}

#[test]
fn scan_end_cannot_skip_a_batch_or_cross_a_rebuild() {
    let request = CollectIndex {
        scope_id: vec![1],
        root: Some(path("/work")),
        mode: Mode::Track.into(),
        excluded: vec![path("/work/private")],
    };
    let entry = |id, name| IndexedEntry {
        id,
        name: Some(name),
        object_id: vec![7],
        kind: ItemKind::File.into(),
        logical_bytes: Some(0),
        ..Default::default()
    };
    let names = vec![
        entry(1, path("보고서")),
        entry(2, Representation::Octets(vec![0xff]).into()),
    ];
    let first = replay(&IndexEvent {
        revision: Some(revision(1, 1)),
        update: Some(Update::Batch(IndexBatch {
            upserts: names.clone(),
            ..Default::default()
        })),
        ..Default::default()
    });
    assert!(request.in_sequence(None, &first));
    let Some(Update::Batch(batch)) = &first.update else {
        panic!()
    };
    assert_eq!(batch.upserts, names);
    let finish = |scope, generation| IndexEvent {
        revision: Some(revision(scope, generation)),
        update: Some(Update::ScanFinished(Empty {})),
        ..Default::default()
    };
    let last = first.revision.as_ref();
    assert!(!request.in_sequence(last, &first));
    assert!(!request.in_sequence(last, &finish(1, 3)));
    assert!(!request.in_sequence(last, &finish(2, 2)));
    assert!(request.in_sequence(last, &finish(1, 2)));
}

#[test]
fn a_search_page_must_prove_its_range_even_for_zero_hits_and_errors() {
    let request = SearchRequest {
        query_id: 7,
        offset: 1,
        limit: 2,
        ..Default::default()
    };
    let page = SearchPage {
        total: 2,
        hits: vec![SearchHit {
            path: Some(path("/report")),
            ..Default::default()
        }],
    };
    let reply = request.reply(Ok(page.clone()));
    assert_eq!(request.check_page(&replay(&reply)), Ok(&page));
    let invalid = Err(SearchError::InvalidResult);
    for malformed in [
        SearchResult {
            outcome: None,
            ..reply.clone()
        },
        SearchResult {
            query_id: 8,
            ..reply.clone()
        },
        SearchResult {
            offset: 2,
            ..request.reply(Err(SearchError::TimedOut))
        },
        request.reply(Err(SearchError::Unspecified)),
        request.reply(Ok(SearchPage::default())),
        request.reply(Ok(SearchPage {
            total: 3,
            ..page.clone()
        })),
        request.reply(Ok(SearchPage {
            total: 2,
            hits: vec![SearchHit::default()],
        })),
    ] {
        assert_eq!(request.check_page(&replay(&malformed)), invalid);
    }
    // Legacy success tags alone carry no proof of completion in the new protocol.
    let old = SearchResult::decode(&[8, 7, 16, 1, 24, 1][..]).unwrap();
    assert_eq!(request.check_page(&old), invalid);
    let tail = SearchPage {
        total: 1,
        hits: vec![],
    };
    assert_eq!(
        request.check_page(&request.reply(Ok(tail.clone()))),
        Ok(&tail)
    );
}

#[test]
fn zero_hits_still_require_every_pinned_source_and_its_coverage() {
    let request = IndexSearchRequest {
        page: Some(SearchRequest {
            query_id: 7,
            query: "보고서".into(),
            limit: 128,
            ..Default::default()
        }),
        revisions: vec![revision(1, 3), revision(2, 8)],
        hidden_roots: vec![path("/work/cache")],
    };
    let mut reply = IndexSearchResult {
        page: Some(
            request
                .page
                .as_ref()
                .unwrap()
                .reply(Ok(SearchPage::default())),
        ),
        sources: request
            .revisions
            .iter()
            .map(|r| IndexSnapshot {
                revision: Some(r.clone()),
                observed_unix_ms: 12,
                coverage: Some(current()),
            })
            .collect(),
    };
    reply.sources[1]
        .coverage
        .as_mut()
        .unwrap()
        .omissions
        .push(IndexOmission::Scanning.into());
    assert_eq!(
        request.check_page(&replay(&reply)),
        Ok(&SearchPage::default())
    );
    reply.sources[1].revision = Some(revision(2, 9));
    assert_eq!(request.check_page(&reply), Err(SearchError::Expired));
    reply.sources.pop();
    assert_eq!(request.check_page(&reply), Err(SearchError::InvalidResult));
    reply.page = Some(
        request
            .page
            .as_ref()
            .unwrap()
            .reply(Err(SearchError::UnsupportedQuery)),
    );
    assert_eq!(request.check_page(&reply), Err(SearchError::InvalidResult));
    reply.sources.clear();
    assert_eq!(
        request.check_page(&replay(&reply)),
        Err(SearchError::UnsupportedQuery)
    );
}

#[test]
fn a_matching_partial_page_may_be_read_but_cannot_confirm_zero_bytes() {
    let request = FolderSizeRequest {
        request_id: 11,
        revision: Some(revision(2, 8)),
        folder: Some(path("/work")),
        offset: 0,
        limit: 10,
    };
    let page = |coverage| FolderSizeResult {
        request_id: 11,
        revision: request.revision.clone(),
        offset: 0,
        outcome: Some(Outcome::Page(FolderSizePage {
            observed_unix_ms: 1,
            folder: Some(FolderSize {
                direct: Some(FolderTotals::default()),
                subtree: Some(FolderTotals::default()),
                coverage: Some(coverage),
                ..Default::default()
            }),
            ..Default::default()
        })),
    };
    for coverage in [
        IndexCoverage {
            omissions: vec![IndexOmission::AccessDenied.into()],
            ..current()
        },
        IndexCoverage {
            freshness: Freshness::Pending.into(),
            ..current()
        },
        IndexCoverage {
            freshness: Freshness::Recheck.into(),
            ..current()
        },
        IndexCoverage {
            freshness: 999,
            ..current()
        },
        IndexCoverage::default(),
        current(),
    ] {
        let reply = replay(&page(coverage.clone()));
        assert!(request.matches_page(&reply));
        let Some(Outcome::Page(result)) = reply.outcome else {
            panic!()
        };
        let folder = result.folder.unwrap();
        assert_eq!(
            folder.confirmed_totals().map(|t| t.logical_bytes),
            (coverage == current()).then_some(0)
        );
    }
    let mut wrong = page(current());
    wrong.revision = Some(revision(2, 9));
    assert!(!request.matches_page(&wrong));
    let mut expired = page(current());
    expired.outcome = Some(Outcome::Expired(Empty {}));
    assert!(!request.matches_page(&expired));
}

#[test]
fn offline_tree_and_index_share_a_page_but_not_a_revision_or_retry_policy() {
    use drift_core::v1::{
        AnalysisNode, AnalysisReadError, AnalysisResult, AnalysisRoot, ItemTarget, ReadAnalysisPage,
    };
    let node = |id, name, bytes, files, folders| {
        let total = FolderTotals {
            logical_bytes: bytes,
            files,
            folders,
        };
        AnalysisNode {
            parent_id: 0,
            directory_object_id: vec![],
            size: Some(FolderSize {
                folder_id: id,
                name,
                direct: Some(if id == 0 {
                    FolderTotals {
                        folders,
                        ..Default::default()
                    }
                } else {
                    total
                }),
                subtree: Some(total),
                coverage: Some(current()),
            }),
        }
    };
    let root = AnalysisRoot {
        target: Some(ItemTarget {
            kind: ItemKind::Folder.into(),
            path: Some(path("/work")),
            ..Default::default()
        }),
        observed_unix_ms: 4,
        nodes: vec![
            node(0, None, 13, 3, 3),
            node(1, Some(path("a")), 1, 1, 0),
            node(2, Some(path("b")), 6, 1, 0),
            node(3, Some(path("c")), 6, 1, 0),
        ],
        revision: None,
    };
    let mut result = replay(&AnalysisResult {
        request_id: 3,
        started_unix_ms: 1,
        finished_unix_ms: 5,
        roots: vec![root],
    });
    assert!(result.valid());
    let read = ReadAnalysisPage {
        request_id: 3,
        limit: 2,
        ..Default::default()
    };
    let mut page = result.page(&read).unwrap();
    assert_eq!(
        page.children
            .iter()
            .map(|child| child.folder_id)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    let index = FolderSizeRequest {
        request_id: 8,
        folder: Some(path("/work")),
        revision: Some(revision(4, 1)),
        limit: 2,
        offset: 0,
    };
    let accepts = |page: FolderSizePage| {
        let index = FolderSizeRequest {
            limit: page.children.len() as u32,
            ..index.clone()
        };
        index.matches_page(&FolderSizeResult {
            request_id: 8,
            revision: index.revision.clone(),
            offset: 0,
            outcome: Some(Outcome::Page(page)),
        })
    };
    assert!(accepts(page.clone()));
    // Even a short page proves a lower bound and all of its children's
    // omissions. Missing siblings cannot erase that evidence.
    let mut short = page.clone();
    short
        .folder
        .as_mut()
        .unwrap()
        .subtree
        .as_mut()
        .unwrap()
        .logical_bytes = 11;
    assert!(!accepts(short));
    let mut partial = page.clone();
    partial.children[0]
        .coverage
        .as_mut()
        .unwrap()
        .omissions
        .push(IndexOmission::AccessDenied.into());
    assert!(!accepts(partial.clone()));
    partial.folder.as_mut().unwrap().coverage = partial.children[0].coverage.clone();
    assert!(accepts(partial));
    let mut all = result.page(&ReadAnalysisPage { limit: 3, ..read }).unwrap();
    all.folder
        .as_mut()
        .unwrap()
        .subtree
        .as_mut()
        .unwrap()
        .logical_bytes = 14;
    assert!(!accepts(all));
    page.children.reverse();
    assert!(!accepts(page.clone()));
    page.children[0] = page.children[1].clone();
    assert!(!accepts(page));
    assert_eq!(
        result.page(&ReadAnalysisPage {
            request_id: 8,
            ..read
        }),
        Err(AnalysisReadError::StaleRequest)
    );
    assert_eq!(
        result.page(&ReadAnalysisPage { offset: 4, ..read }),
        Err(AnalysisReadError::InvalidRange)
    );
    let nodes = &mut result.roots[0].nodes;
    nodes[1]
        .size
        .as_mut()
        .unwrap()
        .coverage
        .as_mut()
        .unwrap()
        .omissions
        .push(IndexOmission::AccessDenied.into());
    assert!(!result.valid());
    result.roots[0].nodes[1] = node(1, Some(path("a")), 2, 1, 0);
    assert!(!result.valid());
    result.roots[0].nodes.pop();
    assert_eq!(result.page(&read), Err(AnalysisReadError::InvalidTree));
}
