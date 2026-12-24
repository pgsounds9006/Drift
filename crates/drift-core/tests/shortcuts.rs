use drift_core::{
    edit_shortcuts,
    v1::{
        CreateLocationGroup, Empty, LocationGroup, PathValue, Shortcut, ShortcutEdit,
        ShortcutOutcome, ShortcutState, ShortcutTransition, Shortcuts, path_value::Representation,
        placement_preview::Outcome, shortcut_edit::Operation,
    },
};
use prost::Message;

fn item(name: &str, key: &[u8]) -> Shortcut {
    Shortcut {
        folder: Some(PathValue::from(Representation::Text(name.into()))),
        key: key.to_vec(),
        ..Default::default()
    }
}

fn apply(state: &mut ShortcutState, target: Shortcut, op: Operation, expected: ShortcutOutcome) {
    let edit = ShortcutEdit {
        target: Some(target),
        operation: Some(op),
        ..Default::default()
    };
    replay(state, edit, expected);
}

fn replay(state: &mut ShortcutState, edit: ShortcutEdit, expected: ShortcutOutcome) {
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
            ..Default::default()
        })
    );
    assert_eq!(drag.aim(0, None).outcome, Some(Outcome::Outside(Empty {})));
    assert!(drag.release().is_none());
}

#[test]
fn edits_use_visible_gaps_and_keep_original_paths_across_replay() {
    let a = Shortcut {
        id: 2,
        ..item("A", b"a")
    };
    let alias = Shortcut {
        id: 4,
        ..item("alias", b"a")
    };
    let b = Shortcut {
        id: 5,
        ..item("B", b"b")
    };
    let hidden = Shortcut {
        id: 1,
        ..item("unavailable", b"")
    };
    let fixed = Shortcut {
        id: 3,
        ..item("system", b"fixed")
    };
    let mut state = ShortcutState {
        entries: vec![hidden.clone(), a.clone(), fixed.clone(), alias.clone()],
        fixed_keys: vec![fixed.key.clone()],
        ..Default::default()
    };
    assert_eq!(state.visible().collect::<Vec<_>>(), [&a, &alias]);
    apply(
        &mut state,
        item("B", b"b"),
        Operation::Put(1),
        ShortcutOutcome::Added,
    );
    apply(
        &mut state,
        a.clone(),
        Operation::Put(3),
        ShortcutOutcome::Moved,
    );
    assert_eq!(state.visible().collect::<Vec<_>>(), [&b, &alias, &a]);
    assert_eq!(
        state.entries,
        [
            hidden.clone(),
            fixed.clone(),
            b.clone(),
            alias.clone(),
            a.clone()
        ]
    );
    apply(
        &mut state,
        alias,
        Operation::Remove(Empty {}),
        ShortcutOutcome::Removed,
    );
    assert_eq!(state.entries, [hidden, fixed, b, a]);
}

#[test]
fn ensure_is_idempotent_and_preserves_existing_order_and_spelling() {
    let entries = vec![
        Shortcut {
            id: 1,
            ..item("My home", b"h")
        },
        Shortcut {
            id: 2,
            ..item("Work", b"w")
        },
        Shortcut {
            id: 3,
            ..item("Hidden", b"")
        },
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
    assert_eq!(
        state.entries,
        [entries, vec![Shortcut { id: 4, ..downloads }]].concat()
    );
}

#[test]
fn rejected_edits_and_drops_on_either_side_preserve_the_input() {
    let a = Shortcut {
        id: 1,
        ..item("A", b"a")
    };
    let original = ShortcutState {
        entries: vec![a.clone()],
        fixed_keys: vec![b"root".to_vec()],
        ..Default::default()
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
            ShortcutOutcome::InvalidEdit,
        ),
    ] {
        apply(&mut state, target, op, outcome);
        assert_eq!(state, original);
    }
}

fn group(parent: u64, section: bool, members: &[u64]) -> ShortcutEdit {
    ShortcutEdit {
        parent,
        operation: Some(Operation::Create(CreateLocationGroup {
            group: Some(LocationGroup {
                name: "자료".into(),
                section,
                ..Default::default()
            }),
            members: members.into(),
        })),
        ..Default::default()
    }
}

#[test]
fn identical_paths_are_independent_even_after_reordering_and_unwrapping() {
    use ShortcutOutcome::*;
    let mut state = ShortcutState::default();
    let folder = item("A", b"a");
    for gap in 0..3 {
        let mut drag = state.pick(folder.clone()).unwrap();
        assert_eq!(
            drag.aim(gap, Some(gap)).outcome,
            Some(Outcome::InsertAt(gap))
        );
        replay(&mut state, drag.release().unwrap(), Added);
    }
    replay(&mut state, group(0, true, &[3, 1]), Added);
    replay(&mut state, group(4, false, &[1, 3]), Added);
    replay(&mut state, group(5, false, &[]), Added);
    let saved = state.snapshot();
    assert!(saved.valid());
    assert_eq!(
        Shortcuts::decode(saved.encode_to_vec().as_slice())
            .unwrap()
            .into_state(|_| b"a".to_vec()),
        state
    );
    assert_eq!(
        state.children(5).map(|s| s.id).collect::<Vec<_>>(),
        [1, 3, 6]
    );
    let reject = |state: &mut ShortcutState, edit| {
        let original = state.clone();
        replay(state, edit, InvalidEdit);
        assert_eq!(*state, original);
    };
    let five = state.entry(5).unwrap().clone();
    for parent in [5, 6, 1, 42] {
        reject(
            &mut state,
            ShortcutEdit {
                target: Some(five.clone()),
                parent,
                operation: Some(Operation::Put(0)),
            },
        );
    }
    reject(&mut state, group(5, true, &[]));
    reject(&mut state, group(5, false, &[1, 2]));
    let mut drag = state.pick(state.entry(3).unwrap().clone()).unwrap();
    drag.parent = 0;
    assert_eq!(drag.aim(2, Some(1)).outcome, Some(Outcome::InsertAt(1)));
    let edit = drag.release().unwrap();
    replay(&mut state, edit.clone(), Moved);
    reject(&mut state, edit);
    apply(&mut state, five, Operation::Ungroup(Empty {}), Removed);
    let section = state.entry(4).unwrap().clone();
    apply(&mut state, section, Operation::Ungroup(Empty {}), Removed);
    assert_eq!(
        state.children(0).map(|s| s.id).collect::<Vec<_>>(),
        [1, 6, 3, 2]
    );
    let middle = state.entry(3).unwrap().clone();
    apply(&mut state, middle, Operation::Remove(Empty {}), Removed);
    assert_eq!(
        state.children(0).map(|s| s.id).collect::<Vec<_>>(),
        [1, 6, 2]
    );
    assert_eq!(state.snapshot().folders.len(), 2);
}

#[test]
fn every_drop_gap_preserves_other_siblings_and_hidden_descendants() {
    use ShortcutOutcome::*;
    let mut state = ShortcutState::default();
    for (gap, name) in ["A", "Fixed", "Missing", "A", "B", "C"]
        .into_iter()
        .enumerate()
    {
        apply(
            &mut state,
            item(name, name.as_bytes()),
            Operation::Put(gap as u64),
            Added,
        );
    }
    replay(&mut state, group(0, false, &[1, 2, 3]), Added);
    replay(&mut state, group(0, true, &[4, 5]), Added);
    replay(&mut state, group(8, false, &[5]), Added);
    state.fixed_keys.push(b"Fixed".to_vec());
    state
        .entries
        .iter_mut()
        .find(|s| s.id == 3)
        .unwrap()
        .key
        .clear();
    state.entries[0].group.as_mut().unwrap().collapsed = true;

    // Try each sibling slot, including reparenting a complete subtree at
    // the exact boundary it already occupies in the flat path stream.
    for source in state.visible() {
        for parent in [0, 7, 8, 9] {
            if !state.can_place(source, parent) {
                continue;
            }
            let siblings: Vec<_> = state.children(parent).map(|s| s.id).collect();
            for gap in 0..=siblings.len() {
                let mut expected = siblings.clone();
                let old = expected.iter().position(|&id| id == source.id);
                if let Some(i) = old {
                    expected.remove(i);
                }
                expected.insert(gap - usize::from(old.is_some_and(|i| i < gap)), source.id);
                let mut drag = state.pick(source.clone()).unwrap();
                drag.parent = parent;
                let preview = drag.aim(siblings.len() as u64, Some(gap as u64));
                assert_eq!(preview.changes_order(), expected != siblings);
                if let Some(edit) = drag.release() {
                    let mut moved = state.clone();
                    replay(&mut moved, edit, Moved);
                    assert!(moved.snapshot().valid());
                    assert_eq!(
                        moved.children(parent).map(|s| s.id).collect::<Vec<_>>(),
                        expected
                    );
                    assert_eq!(moved.entries.len(), state.entries.len());
                    for item in state.entries.iter().filter(|item| item.id != source.id) {
                        assert_eq!(moved.entry(item.id), Some(item));
                    }
                } else {
                    assert_eq!(expected, siblings);
                }
            }
        }
    }
}

#[test]
fn legacy_path_stream_and_invalid_layouts() {
    // Two identical text paths encoded before layout existed.
    let saved = Shortcuts::decode(&b"\x0a\x03\x0a\x01A\x0a\x03\x0a\x01A"[..]).unwrap();
    assert!(saved.valid());
    let mut state = saved.clone().into_state(|_| b"a".to_vec());
    assert_eq!(state.snapshot(), saved);
    assert_eq!(state.children(0).count(), 2);
    replay(&mut state, group(0, true, &[1]), ShortcutOutcome::Added);
    let mut bad = state.snapshot();
    bad.layout[0].parent = 1;
    assert!(!bad.valid());
    bad = state.snapshot();
    bad.layout[2].id = 1;
    assert!(!bad.valid());
    bad = state.snapshot();
    bad.folders.pop();
    assert!(!bad.valid());
}

#[test]
fn nesting_limits_apply_to_the_whole_subtree_and_to_saved_data() {
    use ShortcutOutcome::*;
    let mut state = ShortcutState::default();
    for parent in 0..32 {
        replay(&mut state, group(parent, false, &[]), Added);
    }
    replay(&mut state, group(0, false, &[]), Added);
    let original = state.clone();
    let branch = state.entry(1).unwrap().clone();
    assert!(!state.can_place(&branch, 33));
    assert!(state.can_group(31, &[]));
    assert!(!state.can_group(32, &[]));
    assert!(!state.can_group(0, &[1, 33]));
    assert!(state.can_group(0, &[33]));
    let last = state.entry(32).unwrap().clone();
    let update = |name: &str, section| ShortcutEdit {
        target: Some(last.clone()),
        operation: Some(Operation::Update(LocationGroup {
            name: name.into(),
            section,
            ..Default::default()
        })),
        ..Default::default()
    };
    for edit in [
        group(32, false, &[]),
        group(0, false, &[1]),
        ShortcutEdit {
            target: Some(branch),
            parent: 33,
            operation: Some(Operation::Put(0)),
        },
        update(" ", false),
        update("line\nbreak", false),
        update("nested section", true),
    ] {
        replay(&mut state, edit, InvalidEdit);
        assert_eq!(state, original);
    }
    let mut saved = state.snapshot();
    assert!(saved.valid());
    saved.layout.last_mut().unwrap().parent = 32;
    assert!(!saved.valid());
    replay(
        &mut state,
        ShortcutEdit {
            target: Some(item("A", b"a")),
            operation: Some(Operation::Put(0)),
            parent: 32,
        },
        Added,
    );
    assert!(state.snapshot().valid());
}
