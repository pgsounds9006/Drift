use drift_core::v1::{
    ActionError, ItemKind, ItemTarget, MenuChoice, MenuItem, MenuKind, MenuPage, MenuRequest,
    path_value::Representation,
};
use prost::Message;

#[test]
fn single_and_group_queries_never_fall_back_to_a_different_target() {
    let path = Representation::Text("folder".into()).into();
    let mut query = MenuRequest {
        request_id: 1,
        kind: MenuKind::Folder.into(),
        path: Some(path),
        ..Default::default()
    };
    assert_eq!(query.checked_kind(), Ok(MenuKind::Folder));
    let item = |name: &str| ItemTarget {
        path: Some(Representation::Text(name.into()).into()),
        kind: ItemKind::File.into(),
        ..Default::default()
    };
    query.items = vec![item("a"), item("b")];
    assert!(query.checked_kind().is_err());
    query.kind = MenuKind::Selection.into();
    assert!(query.checked_kind().is_err());
    query.path = None;
    assert_eq!(query.checked_kind(), Ok(MenuKind::Selection));
    query.items[0].path = None;
    assert!(query.checked_kind().is_err());
    query.items.remove(0);
    assert!(query.checked_kind().is_err());
}

#[test]
fn a_page_must_identify_its_phase_and_bind_every_choice_to_the_popup() {
    let item = |request_id, token, provisional| MenuItem {
        choice: Some(MenuChoice { request_id, token }),
        provisional,
        ..Default::default()
    };
    let old = MenuPage::decode(&b"\x08\x03"[..]).unwrap();
    assert!(!old.valid_for(3));
    assert_eq!(old.failure(), Some(ActionError::Interrupted));
    assert!(MenuPage::finished(3, vec![], None).valid_for(3));
    let preview = item(3, 1, true);
    let live = item(3, 2, false);
    let page = MenuPage::progress(3, vec![preview.clone(), live.clone()]);
    assert!(page.valid_for(3));
    assert!(!page.valid_for(4));
    let partial = |items| MenuPage::finished(3, items, Some(ActionError::Unavailable));
    assert!(partial(vec![live.clone()]).valid_for(3));
    for invalid in [
        item(4, 1, false),
        item(3, 0, false),
        preview,
        live.clone(),
        MenuItem::default(),
    ] {
        assert!(!partial(vec![live.clone(), invalid]).valid_for(3));
    }
}

#[test]
fn a_reserved_row_must_have_a_fresh_choice_before_it_becomes_clickable() {
    let mut placeholder = MenuItem {
        choice: Some(MenuChoice {
            request_id: 7,
            token: 1,
        }),
        provisional: true,
        preview_slot: 1,
        ..Default::default()
    };
    let progress = |item| MenuPage::progress(7, vec![item]).valid_for(7);
    assert!(progress(placeholder.clone()));
    placeholder.enabled = true;
    assert!(!progress(placeholder.clone()));
    placeholder.provisional = false;
    assert!(!progress(placeholder.clone()));
    let mut live = placeholder;
    live.choice.as_mut().unwrap().token = 2;
    assert!(MenuPage::finished(7, vec![live.clone()], None).valid_for(7));
    let mut duplicate = live.clone();
    duplicate.choice.as_mut().unwrap().token = 3;
    assert!(!MenuPage::finished(7, vec![live.clone(), duplicate], None).valid_for(7));
    live.submenu = true;
    assert!(!progress(live));
}
