use drift_core::{
    edit_shortcuts,
    v1::{
        Empty, PathValue, Shortcut, ShortcutEdit, ShortcutOutcome, ShortcutState,
        ShortcutTransition, path_value::Representation, placement_preview::Outcome,
        shortcut_edit::Operation,
    },
};
use prost::Message;

fn item(name: &str, key: &[u8]) -> Shortcut {
    Shortcut {
        folder: Some(PathValue::from(Representation::Text(name.into()))),
        key: key.to_vec(),
    }
}

fn apply(state: &mut ShortcutState, target: Shortcut, op: Operation, expected: ShortcutOutcome) {
    let edit = ShortcutEdit {
        target: Some(target),
        operation: Some(op),
    };
    let replayed = edit_shortcuts(
        ShortcutState::decode(state.encode_to_vec().as_slice()).unwrap(),
        ShortcutEdit::decode(edit.encode_to_vec().as_slice()).unwrap(),
    );
    let result = edit_shortcuts(std::mem::take(state), edit);
    assert_eq!(result.outcome(), expected);
    assert_eq!(
        ShortcutTransition::decode(result.encode_to_vec().as_slice()).unwrap(),
        replayed
    );
    *state = result.state.unwrap();
}

#[test]
fn a_drag_captures_the_path_and_dropping_outside_has_no_effect() {
    let state = ShortcutState {
        fixed_keys: vec![b"drive".to_vec()],
        ..Default::default()
    };
    assert!(state.pick(item("fixed", b"drive")).is_none());
    let folder = item("folder", b"folder");
    let mut drag = state.pick(folder.clone()).unwrap();
    assert!(drag.clone().release().is_none());
    assert_eq!(drag.aim(0, Some(0)).outcome, Some(Outcome::InsertAt(0)));
    let replay = drift_core::v1::ShortcutDrag::decode(drag.encode_to_vec().as_slice()).unwrap();
    assert_eq!(
        replay.release(),
        Some(ShortcutEdit {
            target: Some(folder),
            operation: Some(Operation::Put(0)),
        })
    );
    assert_eq!(drag.aim(0, None).outcome, Some(Outcome::Outside(Empty {})));
    assert!(drag.release().is_none());
}

#[test]
fn edits_use_visible_gaps_and_keep_original_paths_across_replay() {
    let a = item("A", b"a");
    let alias = item("alias", b"a");
    let b = item("B", b"b");
    let hidden = item("unavailable", b"");
    let fixed = item("system", b"fixed");
    let mut state = ShortcutState {
        entries: vec![hidden.clone(), a.clone(), fixed.clone(), alias.clone()],
        fixed_keys: vec![fixed.key.clone()],
    };
    assert_eq!(state.visible().collect::<Vec<_>>(), [&a]);
    apply(
        &mut state,
        b.clone(),
        Operation::Put(1),
        ShortcutOutcome::Added,
    );
    apply(
        &mut state,
        item("another spelling", b"a"),
        Operation::Put(2),
        ShortcutOutcome::Moved,
    );
    assert_eq!(state.visible().collect::<Vec<_>>(), [&b, &a]);
    assert_eq!(
        state.entries,
        [hidden.clone(), fixed.clone(), b.clone(), a, alias.clone()]
    );
    apply(
        &mut state,
        alias,
        Operation::Remove(Empty {}),
        ShortcutOutcome::Removed,
    );
    assert_eq!(state.entries, [hidden, fixed, b]);
}

#[test]
fn ensure_is_idempotent_and_preserves_existing_order_and_spelling() {
    let entries = vec![
        item("My home", b"h"),
        item("Work", b"w"),
        item("Hidden", b""),
    ];
    let mut state = ShortcutState {
        entries: entries.clone(),
        ..Default::default()
    };
    let downloads = item("Downloads", b"d");
    apply(
        &mut state,
        item("Home", b"h"),
        Operation::Ensure(Empty {}),
        ShortcutOutcome::Unchanged,
    );
    apply(
        &mut state,
        downloads.clone(),
        Operation::Ensure(Empty {}),
        ShortcutOutcome::Added,
    );
    apply(
        &mut state,
        downloads.clone(),
        Operation::Ensure(Empty {}),
        ShortcutOutcome::Unchanged,
    );
    assert_eq!(state.entries, [entries, vec![downloads]].concat());
}

#[test]
fn rejected_edits_and_drops_on_either_side_preserve_the_input() {
    let a = item("A", b"a");
    let original = ShortcutState {
        entries: vec![a.clone()],
        fixed_keys: vec![b"root".to_vec()],
    };
    let mut state = original.clone();
    for (target, op, outcome) in [
        (a.clone(), Operation::Put(0), ShortcutOutcome::Unchanged),
        (a.clone(), Operation::Put(1), ShortcutOutcome::Unchanged),
        (a, Operation::Put(u64::MAX), ShortcutOutcome::InvalidEdit),
        (
            item("root", b"root"),
            Operation::Put(0),
            ShortcutOutcome::Fixed,
        ),
        (
            item("unknown", b""),
            Operation::Put(0),
            ShortcutOutcome::InvalidEdit,
        ),
        (
            item("absent", b"x"),
            Operation::Remove(Empty {}),
            ShortcutOutcome::Unchanged,
        ),
    ] {
        apply(&mut state, target, op, outcome);
        assert_eq!(state, original);
    }
}
