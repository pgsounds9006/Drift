use drift_core::transition;
use drift_core::v1::{
    DirectoryError, DirectoryEvent, Empty, Event, Location, MoveTab, Outcome, PathValue,
    SessionState, SnapshotRef, directory_event::Update, effect::Command, event::Action,
    location::Kind, path_value::Representation, tab::Load,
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
fn search_preserves_the_origin_and_navigation_opens_a_separate_tab() {
    let mut state = SessionState::default();
    let pending = open(&mut state, LOCAL);
    let origin = state.active_tab_id;
    open(&mut state, SHARE);
    apply(&mut state, Action::ActivateTab(origin));
    assert!(apply(&mut state, Action::OpenSearch(Empty {})).is_empty());
    let search = state.active_tab_id;
    rejected(&state, Action::CopyPath(Empty {}), Outcome::NoPath);
    assert_eq!(
        state.active_tab().unwrap().location(),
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
    assert_eq!(state.tabs[2].snapshot, Some(snapshot(100, 1)));
    assert_eq!(state.tabs[0].snapshot, None);
}

#[test]
fn copying_is_independent_of_network_status() {
    let mut state = SessionState::default();
    let id = open(&mut state, SHARE);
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
    assert_eq!(state.active_tab().unwrap().snapshot, Some(snapshot(9, 6)));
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
    assert_eq!(state.tabs[1].snapshot, Some(snapshot(2, 3)));
    let mut corrupt = state.clone();
    corrupt.tabs[1].snapshot = visible.snapshot;
    rejected(&corrupt, Action::ActivateTab(second), Outcome::InvalidState);
    corrupt.tabs[1].snapshot = None;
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
        state.active_tab().unwrap().snapshot,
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
    assert_eq!(tab.load, Some(Load::Ready(Empty {})));
    assert_eq!(tab.snapshot, Some(snapshot(5, 0)));
    rejected(
        &state,
        reply(refresh, 3, Update::Cancelled(Empty {})),
        Outcome::Stale,
    );
    apply(&mut state, Action::Navigate(location(SHARE)));
    assert_eq!(state.active_tab().unwrap().snapshot, None);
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
    assert_eq!(state.active_tab().unwrap().history.len(), 2);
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
            let from_disk = SessionState::decode(state.encode_to_vec().as_slice()).unwrap();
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
        state.active_tab().unwrap().load,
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
    rejected(&state, Action::ActivateTab(99), Outcome::TabNotFound);
    state.last_id = u64::MAX;
    rejected(
        &state,
        Action::OpenTab(location(LOCAL)),
        Outcome::IdExhausted,
    );
    rejected(&state, Action::Refresh(Empty {}), Outcome::IdExhausted);
    state.tabs[0].cursor = 4;
    rejected(&state, Action::CopyPath(Empty {}), Outcome::InvalidState);
}
