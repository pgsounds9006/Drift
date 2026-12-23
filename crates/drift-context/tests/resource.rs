use drift_context::v1::{
    ContextError, ContextItem, ContextResult, ContextSelection, ContextTarget, CurrentContextReply,
    ItemKind, OpenTab, OpenTabsContext, ReadTabContext, TabRef, WorkContext,
    context_result::Outcome, context_selection::State, context_target::Kind, read_resource::Query,
};
use prost::Message;

fn reply(outcome: Outcome) -> CurrentContextReply {
    CurrentContextReply {
        request_id: 12,
        result: Some(ContextResult {
            outcome: Some(outcome),
        }),
    }
}

const WINDOW: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn fixed_request_id_does_not_authorize_a_different_resource_tab_or_window() {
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
    assert!(answer.clone().for_request(12, &query).is_ok());
    assert!(answer.clone().for_request(11, &query).is_err());
    assert!(
        answer
            .for_request(12, &Query::Current(Default::default()))
            .is_err()
    );
    work.tab.as_mut().unwrap().tab_id += 1;
    assert!(
        reply(Outcome::Context(work.clone()))
            .for_request(12, &query)
            .is_err()
    );
    work.tab = TabRef::checked("1123456789abcdef0123456789abcdef", 5);
    assert!(
        reply(Outcome::Context(work))
            .for_request(12, &query)
            .is_err()
    );
    assert!(
        reply(Outcome::History(Default::default()))
            .for_request(12, &query)
            .is_err()
    );
    assert!(
        reply(Outcome::Error(ContextError::TabNotFound.into()))
            .for_request(12, &query)
            .is_ok()
    );
    assert!(
        reply(Outcome::NoContext(0))
            .for_request(12, &query)
            .is_err()
    );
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
        assert_eq!(
            reply(Outcome::Tabs(list)).for_request(12, &query).is_ok(),
            valid
        );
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
