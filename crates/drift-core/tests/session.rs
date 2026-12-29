use drift_core::transition;
use drift_core::v1::{
    DirectoryError, DirectoryEvent, Empty, Event, Location, MoveTab, Outcome, PathValue,
    SessionState, SnapshotRef, directory_event::Update, effect::Command, event::Action,
    location::Kind, navigation_session::Load, path_value::Representation,
};
use prost::Message;

const LOCAL: &str = r"D:\실적\12월";
const SHARE: &str = r"\\fileserver\공유자료\설계팀\승인 도면";

fn location(path: &str) -> Location {
    PathValue::from(Representation::Text(path.to_owned())).into()
}

fn snapshot(id: u64, count: u64) -> SnapshotRef {
    SnapshotRef {
        id,
        entry_count: count,
    }
}

fn reply(request_id: u64, sequence: u64, update: Update) -> Action {
    Action::Directory(DirectoryEvent {
        request_id,
        sequence,
        update: Some(update),
    })
}

fn apply(state: &mut SessionState, action: Action) -> Vec<Command> {
    let result = transition(
        std::mem::take(state),
        Event {
            action: Some(action),
        },
    );
    assert_eq!(result.outcome(), Outcome::Applied);
    *state = result.state.unwrap();
    result
        .effects
        .into_iter()
        .map(|e| e.command.unwrap())
        .collect()
}

fn rejected(state: &SessionState, action: Action, expected: Outcome) {
    let result = transition(
        state.clone(),
        Event {
            action: Some(action),
        },
    );
    assert_eq!(result.outcome(), expected);
    assert_eq!(result.state.as_ref(), Some(state));
    assert!(result.effects.is_empty());
}

fn request(commands: &[Command]) -> u64 {
    let Some(Command::ListDirectory(list)) = commands.last() else {
        panic!("missing directory request")
    };
    list.request_id
}

fn open(state: &mut SessionState, path: &str) -> u64 {
    request(&apply(state, Action::OpenTab(location(path))))
}

#[test]
fn old_search_replay_keeps_its_origin_without_a_phantom_return_tab() {
    // v1 display order, search 3 started in Trash by the now-closed tab 1.
    let bytes = b"\x08\x03\x10\x03\x1a\x08\x08\x03\x12\x02\x12\x00\x48\x01";
    let mut state = SessionState::decode_replay(bytes).unwrap();
    let search = state.active_tab().unwrap();
    assert!(search.search().is_some() && search.location().is_none());
    assert!(search.new_tab_location().unwrap().is_trash());
    assert_eq!(search.return_to, None);
    rejected(&state, Action::CopyPath(Empty {}), Outcome::NoPath);
    open(&mut state, LOCAL);
    let next = state.active_tab_id;
    apply(&mut state, Action::ActivateTab(3));
    apply(&mut state, Action::CloseTab(3));
    assert_eq!(state.active_tab_id, next);
}

#[test]
fn analysis_restores_only_its_targets_and_rejects_old_replies() {
    use drift_core::v1::{AnalysisTargets, EndAnalysis, ItemKind, ItemTarget, SavedTabs};
    let mut state = SessionState::default();
    open(&mut state, LOCAL);
    let origin = state.active_tab_id;
    let folders = [LOCAL, SHARE].map(|path| ItemTarget {
        path: Some(PathValue::from(Representation::Text(path.into()))),
        kind: ItemKind::Folder.into(),
        expected_identity: Some(Box::new(drift_core::v1::EntryIdentity {
            folder_key: vec![1],
            entry_key: path.as_bytes().to_vec(),
        })),
    });
    let mut malformed = folders[0].clone();
    malformed.expected_identity = Some(Default::default());
    rejected(
        &state,
        Action::OpenAnalysis(AnalysisTargets {
            folders: vec![malformed],
        }),
        Outcome::InvalidEvent,
    );
    apply(
        &mut state,
        Action::OpenAnalysis(AnalysisTargets {
            folders: folders.to_vec(),
        }),
    );
    assert_eq!(state.tabs.len(), 2);
    let tab_id = state.active_tab_id;
    let finish = |request_id| Action::EndAnalysis(EndAnalysis { tab_id, request_id });
    apply(&mut state, Action::StartAnalysis(tab_id));
    let request_id = state.last_id;
    apply(&mut state, Action::ActivateTab(origin));
    apply(&mut state, Action::CloseTab(origin));
    apply(&mut state, finish(request_id));
    assert_eq!(
        state.active_tab().unwrap().analysis().unwrap().folders,
        folders
    );
    apply(&mut state, Action::StartAnalysis(tab_id));
    rejected(&state, finish(request_id), Outcome::Stale);
    let bytes = state.saved_tabs().encode_to_vec();
    let saved = SavedTabs::from_storage(&bytes).unwrap().resume().unwrap();
    let restored = saved.active_tab().unwrap().analysis().unwrap();
    assert_eq!(restored.request_id, 0);
    assert_eq!(
        restored.folders,
        folders.map(|mut f| {
            f.expected_identity = None;
            f
        })
    );
    let pending = state.last_id;
    open(&mut state, LOCAL);
    apply(&mut state, Action::CloseTab(tab_id));
    rejected(&state, finish(pending), Outcome::Stale);
    assert_eq!(state.saved_tabs().tabs.len(), 1);
}

#[test]
fn legacy_archive_tabs_leave_the_other_tabs_in_display_order() {
    use drift_core::v1::{
        LegacySavedAnalysis, SavedTab, SavedTabs, legacy_saved_analysis, saved_tab,
    };
    let mut state = SessionState::default();
    open(&mut state, LOCAL);
    open(&mut state, SHARE);
    let mut saved = state.saved_tabs();
    saved.tabs[0].position = 2;
    saved.tabs[1].position = 0;
    saved.active_position = 2;
    saved.tabs.push(SavedTab {
        position: 1,
        content: Some(saved_tab::Content::LegacyAnalysis(LegacySavedAnalysis {
            input: Some(legacy_saved_analysis::Input::ResultId(7)),
        })),
        ..Default::default()
    });
    let cleaned = SavedTabs::from_storage(&saved.encode_to_vec()).unwrap();
    let resumed = cleaned.resume().unwrap();
    assert_eq!(resumed.tabs.len(), 2);
    assert_eq!(resumed.tabs[0].location(), Some(&location(SHARE)));
    assert_eq!(
        resumed.active_tab().unwrap().location(),
        Some(&location(LOCAL))
    );
}

#[test]
fn locationless_search_and_history_restore_without_inventing_a_file_target() {
    use drift_core::v1::{SavedSearch, SavedTab, SavedTabs, saved_tab::Content};
    let mut saved = SavedTabs {
        tabs: vec![SavedTab {
            content: Some(Content::Search(SavedSearch::default())),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut state = saved.resume().unwrap();
    apply(&mut state, Action::OpenRecent(Empty {}));
    let recent = state.active_tab_id;
    apply(&mut state, Action::OpenSearch(Empty {}));
    let search = state.active_tab_id;
    apply(&mut state, Action::OpenRecent(Empty {}));
    assert_eq!(state.active_tab_id, recent);
    assert_eq!(state.active_tab().unwrap().return_to, Some(search));
    let state = state.saved_tabs().resume().unwrap();
    assert!(state.tabs.iter().all(|t| t.new_tab_location().is_none()));
    rejected(&state, Action::CopyPath(Empty {}), Outcome::NoPath);
    rejected(&state, Action::RefreshTab(recent), Outcome::NoPath);
    saved.tabs[0].content = Some(Content::Search(SavedSearch {
        origin: Some(Default::default()),
        ..Default::default()
    }));
    assert!(saved.resume().is_none());
}

#[test]
fn failed_search_retries_in_place_and_never_accepts_an_older_answer() {
    use drift_core::v1::{
        SearchError, SearchStatus, StartSearch, search_request::Order, search_session::Load,
    };
    let mut state = SessionState::default();
    open(&mut state, LOCAL);
    let folder = state.active_tab_id;
    apply(&mut state, Action::OpenSearch(Empty {}));
    let tab_id = state.active_tab_id;
    let query = Action::StartSearch(StartSearch {
        tab_id,
        query: "report".into(),
        order: Order::Location.into(),
        descending: true,
    });
    let finish = |query_id, error| {
        Action::SearchStatus(SearchStatus {
            tab_id,
            query_id,
            error,
        })
    };
    apply(&mut state, query.clone());
    let old = state.last_id;
    apply(
        &mut state,
        finish(old, Some(SearchError::Disconnected.into())),
    );
    let tab = state.active_tab().unwrap();
    assert_eq!(tab.search().unwrap().query, "report");
    assert_eq!(
        tab.search().unwrap().error(),
        Some(SearchError::Disconnected)
    );
    assert_eq!(tab.return_to, Some(folder));
    apply(&mut state, query);
    let current = state.last_id;
    apply(&mut state, Action::CloseTab(folder));
    assert_eq!(state.active_tab().unwrap().return_to, None);
    rejected(&state, finish(old, None), Outcome::Stale);
    apply(&mut state, finish(current, None));
    let replay = SessionState::decode_replay(&state.encode_to_vec()).unwrap();
    let result = replay.tab(tab_id).unwrap().search().unwrap();
    assert!(matches!(result.load, Some(Load::Ready(_))));
    assert_eq!(result.order(), Order::Location);
    assert!(result.descending);
}

#[test]
fn search_preserves_the_origin_and_navigation_opens_a_separate_tab() {
    let mut state = SessionState::default();
    let pending = open(&mut state, LOCAL);
    let origin = state.active_tab_id;
    open(&mut state, SHARE);
    apply(&mut state, Action::ActivateTab(origin));
    assert!(apply(&mut state, Action::OpenSearch(Empty {})).is_empty());
    let search = state.active_tab_id;
    assert!(state.active_tab().unwrap().location().is_none());
    rejected(&state, Action::CopyPath(Empty {}), Outcome::NoPath);
    assert_eq!(
        state.active_tab().unwrap().new_tab_location(),
        Some(&location(LOCAL))
    );
    apply(
        &mut state,
        reply(pending, 1, Update::Completed(snapshot(1, 7))),
    );
    let saved = state.tabs[0].clone();
    let next = request(&apply(&mut state, Action::Navigate(location(SHARE))));
    assert_ne!(next, pending);
    assert_ne!(state.active_tab_id, search);
    apply(&mut state, Action::ActivateTab(search));
    assert!(apply(&mut state, Action::CloseTab(search)).is_empty());
    assert_eq!(state.active_tab(), Some(&saved));
}

#[test]
fn reordering_tabs_moves_the_original_request_and_preserves_the_active_tab() {
    let mut state = SessionState::default();
    open(&mut state, LOCAL);
    let first = state.active_tab_id;
    let pending = request(&apply(&mut state, Action::Navigate(location(SHARE))));
    open(&mut state, SHARE);
    open(&mut state, LOCAL);
    let original = state.clone();
    let movement = |tab_id, gap| Action::MoveTab(MoveTab { tab_id, gap });
    rejected(&state, movement(0, 0), Outcome::TabNotFound);
    rejected(&state, movement(first, 4), Outcome::InvalidEvent);
    let event = Event {
        action: Some(movement(first, 3)),
    };
    let replay = Event::decode(event.encode_to_vec().as_slice()).unwrap();
    assert!(apply(&mut state, replay.action.unwrap()).is_empty());
    assert_eq!(state.tabs[2], original.tabs[0]);
    assert_eq!(state.active_tab_id, original.active_tab_id);
    assert!(apply(&mut state, movement(first, 0)).is_empty());
    assert_eq!(state, original);
    apply(&mut state, movement(first, 3));
    apply(
        &mut state,
        reply(pending, 1, Update::Completed(snapshot(100, 1))),
    );
    assert_eq!(state.tabs[2].snapshot(), Some(snapshot(100, 1)));
    assert_eq!(state.tabs[0].snapshot(), None);
}

#[test]
fn every_open_identifies_the_active_session_and_reuse_needs_no_new_id() {
    use drift_core::v1::{AnalysisTargets, ItemKind, ItemTarget, tab::Content};
    let mut state = SessionState::default();
    open(&mut state, LOCAL);
    let analysis = Action::OpenAnalysis(AnalysisTargets {
        folders: vec![ItemTarget {
            path: Some(Representation::Text(LOCAL.into()).into()),
            kind: ItemKind::Folder.into(),
            expected_identity: None,
        }],
    });
    let actions = [
        Action::OpenTab(location(SHARE)),
        Action::OpenSearch(Empty {}),
        analysis,
        Action::OpenRecent(Empty {}),
    ];
    let mut exhausted = state.clone();
    exhausted.last_id = u64::MAX;
    for action in actions {
        assert!(action.is_open_request());
        rejected(&exhausted, action.clone(), Outcome::IdExhausted);
        let effects = apply(&mut state, action.clone());
        let active = state.active_tab().unwrap();
        match (action, active.content.as_ref().unwrap()) {
            (Action::OpenTab(target), Content::Navigation(nav)) => {
                assert_eq!(nav.location(), Some(&target));
                assert!(matches!(effects.as_slice(), [Command::ListDirectory(_)]));
            }
            (Action::OpenSearch(_), Content::Search(_))
            | (Action::OpenRecent(_), Content::Recent(_)) => assert!(effects.is_empty()),
            (Action::OpenAnalysis(targets), Content::Analysis(tab)) => {
                assert_eq!(tab.folders, targets.folders);
                assert_eq!(tab.request_id, 0);
                assert!(effects.is_empty());
            }
            _ => panic!("open selected another kind of session"),
        }
    }
    let recent = state.active_tab_id;
    let count = state.tabs.len();
    let original = state.tabs[0].id;
    apply(&mut state, Action::ActivateTab(original));
    state.last_id = u64::MAX;
    assert!(apply(&mut state, Action::OpenRecent(Empty {})).is_empty());
    assert_eq!(state.active_tab_id, recent);
    assert_eq!(state.tabs.len(), count);
    assert_eq!(state.active_tab().unwrap().return_to, Some(original));
}

#[test]
fn opening_a_share_commits_the_tab_and_copyable_path_before_the_reply() {
    let mut state = SessionState::default();
    open(&mut state, LOCAL);
    let origin = state.active_tab_id;
    rejected(
        &state,
        Action::OpenTab(Location::default()),
        Outcome::InvalidEvent,
    );

    let id = open(&mut state, SHARE);
    let share = state.active_tab_id;
    assert_ne!(share, origin);
    assert!(matches!(
        state.active_tab().unwrap().directory_load(),
        Some(Load::Pending(p)) if p.request_id == id
    ));
    let expected = Command::CopyPath(Representation::Text(SHARE.to_owned()).into());
    let before = state.clone();
    assert_eq!(
        apply(&mut state, Action::CopyPath(Empty {})),
        std::slice::from_ref(&expected)
    );
    assert_eq!(state, before);
    apply(
        &mut state,
        reply(id, 1, Update::Failed(DirectoryError::AccessDenied.into())),
    );
    assert_eq!(state.active_tab_id, share);
    assert_eq!(
        state.active_tab().unwrap().directory_load(),
        Some(Load::Failed(DirectoryError::AccessDenied.into()))
    );
    assert_eq!(apply(&mut state, Action::CopyPath(Empty {})), [expected]);
    rejected(
        &state,
        reply(id, 2, Update::Completed(snapshot(72, 5))),
        Outcome::Stale,
    );
}

#[test]
fn late_a_cannot_overwrite_a_after_a_b_a() {
    let mut state = SessionState::default();
    let a = open(&mut state, SHARE);
    let b = apply(&mut state, Action::Navigate(location(LOCAL)));
    assert_eq!(b[0], Command::CancelDirectory(a));
    let second_a = apply(&mut state, Action::Back(Empty {}));
    assert_eq!(second_a[0], Command::CancelDirectory(request(&b)));
    assert_ne!(request(&second_a), a);
    rejected(
        &state,
        reply(a, 1, Update::Completed(snapshot(7, 3))),
        Outcome::Stale,
    );
    rejected(
        &state,
        reply(request(&b), 1, Update::Cancelled(Empty {})),
        Outcome::Stale,
    );
    apply(
        &mut state,
        reply(request(&second_a), 1, Update::Completed(snapshot(9, 6))),
    );
    assert_eq!(state.active_tab().unwrap().snapshot(), Some(snapshot(9, 6)));
}

#[test]
fn tab_focus_does_not_own_the_request() {
    let mut state = SessionState::default();
    let local = open(&mut state, LOCAL);
    let first = state.active_tab_id;
    let unc = open(&mut state, SHARE);
    let second = state.active_tab_id;
    assert!(apply(&mut state, Action::ActivateTab(first)).is_empty());
    apply(
        &mut state,
        reply(local, 1, Update::Completed(snapshot(1, 9))),
    );
    let visible = state.active_tab().unwrap().clone();
    rejected(
        &state,
        reply(unc, 1, Update::Progress(snapshot(1, 3))),
        Outcome::InvalidEvent,
    );
    apply(&mut state, reply(unc, 1, Update::Progress(snapshot(2, 3))));
    assert_eq!(state.active_tab(), Some(&visible));
    assert_eq!(state.tabs[1].snapshot(), Some(snapshot(2, 3)));
    let mut corrupt = state.clone();
    corrupt.tabs[1].navigation_mut().unwrap().snapshot = visible.snapshot();
    rejected(&corrupt, Action::ActivateTab(second), Outcome::InvalidState);
    corrupt.tabs[1].navigation_mut().unwrap().snapshot = None;
    rejected(&corrupt, Action::ActivateTab(second), Outcome::InvalidState);
    assert_eq!(
        apply(&mut state, Action::CloseTab(second)),
        [Command::CancelDirectory(unc)]
    );
    rejected(&state, Action::CloseTab(first), Outcome::LastTab);
    open(&mut state, SHARE);
    assert_ne!(state.active_tab_id, second);
    rejected(
        &state,
        reply(unc, 2, Update::Completed(snapshot(3, 5))),
        Outcome::Stale,
    );
}

#[test]
fn cumulative_progress_and_terminal_events_are_ordered() {
    let mut state = SessionState::default();
    let id = open(&mut state, LOCAL);
    apply(
        &mut state,
        reply(id, 3, Update::Progress(snapshot(1, 100_000))),
    );
    for seq in [1, 3] {
        rejected(
            &state,
            reply(id, seq, Update::Progress(snapshot(2, 8))),
            Outcome::Stale,
        );
    }
    for invalid in [
        Update::Progress(snapshot(1, 110_000)),
        Update::Progress(snapshot(2, 99_999)),
        Update::Completed(snapshot(2, 0)),
    ] {
        rejected(&state, reply(id, 4, invalid), Outcome::InvalidEvent);
    }
    apply(
        &mut state,
        reply(id, 5, Update::Completed(snapshot(3, 1_000_000))),
    );
    let refresh = request(&apply(&mut state, Action::Refresh(Empty {})));
    assert_eq!(
        state.active_tab().unwrap().snapshot(),
        Some(snapshot(3, 1_000_000))
    );
    // A refresh starts its own accumulation even while the old list is visible.
    apply(
        &mut state,
        reply(refresh, 1, Update::Progress(snapshot(4, 0))),
    );
    apply(
        &mut state,
        reply(refresh, 2, Update::Completed(snapshot(5, 0))),
    );
    let tab = state.active_tab().unwrap();
    assert_eq!(tab.directory_load(), Some(Load::Ready(Empty {})));
    assert_eq!(tab.snapshot(), Some(snapshot(5, 0)));
    rejected(
        &state,
        reply(refresh, 3, Update::Cancelled(Empty {})),
        Outcome::Stale,
    );
    apply(&mut state, Action::Navigate(location(SHARE)));
    assert_eq!(state.active_tab().unwrap().snapshot(), None);
}

#[test]
fn branching_history_is_local_to_each_tab() {
    let mut state = SessionState::default();
    open(&mut state, LOCAL);
    let tab = state.active_tab_id;
    apply(&mut state, Action::Navigate(location(SHARE)));
    apply(&mut state, Action::Back(Empty {}));
    open(&mut state, SHARE);
    rejected(&state, Action::Forward(Empty {}), Outcome::NoHistory);
    apply(&mut state, Action::ActivateTab(tab));
    apply(&mut state, Action::Forward(Empty {}));
    assert_eq!(
        state.active_tab().unwrap().location(),
        Some(&location(SHARE))
    );
    apply(&mut state, Action::Back(Empty {}));
    apply(&mut state, Action::Navigate(location(r"C:\work")));
    rejected(&state, Action::Forward(Empty {}), Outcome::NoHistory);
    assert_eq!(
        state
            .active_tab()
            .unwrap()
            .navigation()
            .unwrap()
            .history
            .len(),
        2
    );
}

#[test]
fn replay_preserves_text_native_names_and_early_v1_history() {
    use Representation::{Octets, Text, UnitsLe};
    let units = vec![b'C', 0, b':', 0, b'\\', 0, 0, 0xd8];
    // An early v1 Location with tag 1, including an unpaired surrogate.
    let legacy = Location::decode([&[0x0a, 8][..], &units].concat().as_slice()).unwrap();
    let mut state = SessionState::default();
    open(&mut state, SHARE);
    for (target, path) in [
        (location("/home/작업"), Text("/home/작업".into())),
        (
            PathValue::from(Octets(b"/f\xff".to_vec())).into(),
            Octets(b"/f\xff".to_vec()),
        ),
        (legacy, UnitsLe(units)),
    ] {
        for action in [
            Action::Navigate(target),
            Action::CopyPath(Empty {}),
            Action::Refresh(Empty {}),
            Action::Back(Empty {}),
        ] {
            let copy = matches!(action, Action::CopyPath(_));
            let event = Event {
                action: Some(action),
            };
            let from_disk = SessionState::decode_replay(&state.encode_to_vec()).unwrap();
            let replay = Event::decode(event.encode_to_vec().as_slice()).unwrap();
            let actual = transition(from_disk, replay);
            assert_eq!(actual, transition(state, event));
            assert_eq!(actual.outcome(), Outcome::Applied);
            if copy {
                assert_eq!(
                    actual.effects[0].command,
                    Some(Command::CopyPath(path.clone().into()))
                );
            }
            state = actual.state.unwrap();
        }
    }
}

#[test]
fn virtual_locations_have_no_fake_clipboard_path() {
    let mut state = SessionState::default();
    let bin = Location {
        kind: Some(Kind::Trash(Empty {})),
    };
    let id = request(&apply(&mut state, Action::OpenTab(bin)));
    apply(&mut state, reply(id, 1, Update::Cancelled(Empty {})));
    assert_eq!(
        state.active_tab().unwrap().directory_load(),
        Some(Load::Cancelled(Empty {}))
    );
    rejected(&state, Action::CopyPath(Empty {}), Outcome::NoPath);
}

#[test]
fn malformed_events_and_exhausted_ids_never_partially_commit() {
    let mut state = SessionState::default();
    let id = open(&mut state, LOCAL);
    for value in [
        Representation::Text(String::new()),
        Representation::Text("/a\0b".into()),
        Representation::Octets(vec![1, 0]),
        Representation::UnitsLe(vec![1]),
        Representation::UnitsLe(vec![1, 0, 0, 0]),
    ] {
        let invalid = PathValue::from(value).into();
        rejected(&state, Action::Navigate(invalid), Outcome::InvalidEvent);
    }
    rejected(
        &state,
        reply(id, 1, Update::Completed(snapshot(0, 0))),
        Outcome::InvalidEvent,
    );
    for code in [0, i32::MAX] {
        rejected(
            &state,
            reply(id, 1, Update::Failed(code)),
            Outcome::InvalidEvent,
        );
        let mut malformed = state.clone();
        malformed.tabs[0].navigation_mut().unwrap().load = Some(Load::Failed(code));
        rejected(&malformed, Action::Refresh(Empty {}), Outcome::InvalidState);
    }
    rejected(&state, Action::ActivateTab(99), Outcome::TabNotFound);
    state.last_id = u64::MAX;
    rejected(
        &state,
        Action::OpenTab(location(LOCAL)),
        Outcome::IdExhausted,
    );
    rejected(&state, Action::Refresh(Empty {}), Outcome::IdExhausted);
    state.tabs[0].navigation_mut().unwrap().cursor = 4;
    rejected(&state, Action::CopyPath(Empty {}), Outcome::InvalidState);
}

#[test]
fn collection_replacement_is_atomic_and_transient_tabs_do_not_shift_saved_positions() {
    use drift_core::v1::{Collection, ItemKind, ItemTarget, ReplaceCollection};
    let mut state = SessionState::default();
    apply(&mut state, Action::OpenTab(location(LOCAL)));
    let origin = state.active_tab_id;
    let collection = Collection {
        title: "검토".into(),
        items: vec![ItemTarget {
            path: Some(Representation::Text(LOCAL.into()).into()),
            kind: ItemKind::Folder.into(),
            ..Default::default()
        }],
    };
    let replace = |tab_id| {
        Action::ReplaceCollection(ReplaceCollection {
            tab_id,
            collection: Some(collection.clone()),
        })
    };
    rejected(&state, replace(origin), Outcome::InvalidEvent);
    rejected(
        &state,
        Action::OpenCollection(Default::default()),
        Outcome::InvalidEvent,
    );
    assert!(apply(&mut state, Action::OpenCollection(collection.clone())).is_empty());
    let tab = state.active_tab_id;
    apply(&mut state, Action::OpenTab(location(SHARE)));
    let other = state.active_tab_id;
    apply(&mut state, replace(tab));
    assert_eq!(state.active_tab_id, other);
    assert!(state.tab(tab).unwrap().collection().unwrap().generation > tab);
    apply(
        &mut state,
        Action::MoveTab(MoveTab {
            tab_id: tab,
            gap: 0,
        }),
    );
    apply(&mut state, Action::ActivateTab(tab));
    let restored = state.saved_tabs().resume().unwrap();
    assert_eq!(restored.tabs.len(), 2);
    assert_eq!(
        restored.active_tab().unwrap().location(),
        Some(&location(LOCAL))
    );
    apply(&mut state, Action::CloseTab(tab));
    assert_eq!(state.active_tab_id, origin);
    rejected(&state, replace(tab), Outcome::TabNotFound);
}
