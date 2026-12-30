use drift_context::v1::{
    ContextError, ContextItem, ContextResult, ContextSelection, ContextTarget, ItemKind, OpenTab,
    OpenTabsContext, ReadTabContext, TabRef, WorkContext, context_result::Outcome,
    context_selection::State, context_target::Kind, read_resource::Query,
};
use prost::Message;

fn reply(outcome: Outcome) -> ContextResult {
    ContextResult {
        outcome: Some(outcome),
    }
}

const WINDOW: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn locations_require_unique_ids_and_group_parents_in_preorder() {
    use drift_context::v1::{
        LocationsContext, MAX_LOCATION_GROUP_DEPTH, SidebarLocation,
        path_value::Representation,
        sidebar_location::{Branch, Kind},
    };
    let node = |id: &str, parent: Option<&str>, kind| SidebarLocation {
        id: id.into(),
        parent_id: parent.map(str::to_owned),
        name: "item".into(),
        space: None,
        kind: Some(kind),
    };
    let trash = node("trash", None, Kind::Trash(Default::default()));
    let group = |id, parent| node(id, parent, Kind::Group(Branch { collapsed: true }));
    let valid = |items| {
        let bytes = reply(Outcome::Locations(LocationsContext { items })).encode_to_vec();
        ContextResult::decode(bytes.as_slice())
            .unwrap()
            .for_query(&Query::Locations(Default::default()))
            .is_ok()
    };
    assert!(valid(vec![trash.clone()]));
    assert!(!valid(vec![]));
    assert!(!valid(vec![trash.clone(), trash.clone()]));
    let a = group("a", None);
    let b = group("b", Some("a"));
    let c = group("c", None);
    assert!(valid(vec![a.clone(), b.clone(), c.clone(), trash.clone()]));
    assert!(!valid(vec![a.clone(), a.clone(), trash.clone()]));
    assert!(!valid(vec![a.clone(), c, b.clone(), trash.clone()]));
    assert!(!valid(vec![b.clone(), a.clone(), trash.clone()]));
    let folder = node(
        "a",
        None,
        Kind::Folder(Representation::Text("folder".into()).into()),
    );
    assert!(!valid(vec![folder, b, trash.clone()]));
    for invalid in [
        Kind::Folder(Default::default()),
        Kind::Section(Default::default()),
        Kind::Trash(Default::default()),
    ] {
        assert!(!valid(vec![
            a.clone(),
            node("child", Some("a"), invalid),
            trash.clone()
        ]));
    }
    let mut items = Vec::new();
    for depth in 0..=MAX_LOCATION_GROUP_DEPTH {
        let parent = depth.checked_sub(1).map(|i| i.to_string());
        items.push(node(
            &depth.to_string(),
            parent.as_deref(),
            Kind::Group(Branch::default()),
        ));
    }
    items.push(trash);
    assert!(!valid(items.clone()));
    items.remove(MAX_LOCATION_GROUP_DEPTH);
    assert!(valid(items));
}

#[test]
fn rejects_a_different_resource_tab_or_window() {
    let tab = TabRef::checked(WINDOW, 5).unwrap();
    let query = Query::Tab(ReadTabContext {
        tab: Some(tab.clone()),
    });
    let mut work = WorkContext {
        tab: Some(tab),
        target: Some(ContextTarget {
            kind: Some(Kind::Recent(Default::default())),
        }),
        selection: Some(ContextSelection {
            state: Some(State::Resolved(Default::default())),
        }),
        ..Default::default()
    };
    let answer = reply(Outcome::Context(work.clone()));
    assert!(answer.clone().for_query(&query).is_ok());
    assert!(
        answer
            .for_query(&Query::Current(Default::default()))
            .is_err()
    );
    work.tab.as_mut().unwrap().tab_id += 1;
    assert!(
        reply(Outcome::Context(work.clone()))
            .for_query(&query)
            .is_err()
    );
    work.tab = TabRef::checked("1123456789abcdef0123456789abcdef", 5);
    assert!(reply(Outcome::Context(work)).for_query(&query).is_err());
    assert!(
        reply(Outcome::History(Default::default()))
            .for_query(&query)
            .is_err()
    );
    assert!(
        reply(Outcome::Error(ContextError::TabNotFound.into()))
            .for_query(&query)
            .is_ok()
    );
    assert!(reply(Outcome::NoContext(0)).for_query(&query).is_err());
}

#[test]
fn the_active_tab_must_occur_exactly_once_in_the_same_window() {
    let query = Query::Tabs(Default::default());
    for (ids, active, valid) in [
        ([2, 3], 2, true),
        ([2, 2], 2, false),
        ([0, 3], 3, false),
        ([2, 3], 4, false),
    ] {
        let list = OpenTabsContext {
            window_id: WINDOW.into(),
            active_tab_id: active,
            tabs: ids
                .into_iter()
                .map(|tab_id| OpenTab {
                    tab_id,
                    ..Default::default()
                })
                .collect(),
        };
        assert_eq!(reply(Outcome::Tabs(list)).for_query(&query).is_ok(), valid);
    }
}

#[test]
fn v1_selection_retains_path_and_kind_but_drops_operation_evidence() {
    let public = b"\x0a\x04\x0a\x02/a\x10\x01";
    let mut legacy = public.to_vec();
    legacy.extend_from_slice(b"\x1a\x06\x0a\x01f\x12\x01e");
    let item = ContextItem::decode(legacy.as_slice()).unwrap();
    assert_eq!(item.kind(), ItemKind::File);
    assert_eq!(item.encode_to_vec(), public);
}
