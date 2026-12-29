use super::*;
use crate::context::resolve;
use drift_core::v1::{
    NoContextReason, ReadCurrentContext, SearchHit, SearchPage, SelectionUnavailableReason,
    WorkContext, context_result::Outcome, context_selection::State, context_target::Kind,
};

use drift_core::v1::{MoveTab, ReadTabContext, event::Action, read_resource::Query};

#[gpui_kit::test]
fn the_app_advertises_only_readable_resources_and_scopes_detail_to_the_original_window(
    cx: &mut TestAppContext,
) {
    use crate::context::mcp;
    use drift_core::v1::{McpCall, mcp_reply::Outcome as Reply, mcp_request::Operation as Op};
    use serde_json::{Value, json};

    fn invoke(view: &Explorer, op: Op) -> Reply {
        mcp::prepare(op, "bridge-test".into(), |q| {
            view.capture(&view.window_id, Some(q))
        })
        .finish()
    }
    fn decode(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }
    fn read(view: &Explorer, uri: &str) -> Value {
        let Reply::Resource(bytes) = invoke(view, Op::ReadResource(uri.into())) else {
            panic!("missing resource {uri}");
        };
        let content = &decode(&bytes)["contents"][0];
        assert_eq!(content["uri"], uri);
        assert_eq!(content["mimeType"], "application/json");
        let value: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
        assert_eq!(value["schemaVersion"], 2);
        value
    }
    let a = open(cx, &[LOCAL]);
    let b = open(cx, &[LOCAL]);
    scan(&a, vec![entry(1, "one.txt")]);
    scan(&b, vec![entry(1, "two.txt")]);
    cx.run_until_parked();
    cx.update(|cx| {
        let first = a.view.read(cx);
        let second = b.view.read(cx);
        assert_eq!(first.tabs.active_id(), second.tabs.active_id());
        let Reply::Resources(list) = invoke(first, Op::ListResources(Default::default())) else {
            panic!()
        };
        let catalog = decode(&list);
        let resources = catalog["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 10);
        for resource in resources {
            let uri = resource["uri"].as_str().unwrap();
            assert_eq!(read(first, uri)["status"], "ok", "{uri}");
        }
        assert_eq!(read(first, "drift://about")["mcpVersion"], "bridge-test");
        let Reply::Templates(templates) = invoke(first, Op::ListTemplates(Default::default()))
        else {
            panic!()
        };
        assert_eq!(
            decode(&templates)["resourceTemplates"][0]["uriTemplate"],
            "drift://tabs/{id}"
        );
        let Reply::Tools(tools) = invoke(first, Op::ListTools(Default::default())) else {
            panic!()
        };
        assert_eq!(decode(&tools)["tools"], json!([]));
        let Reply::Error(err) = invoke(
            first,
            Op::CallTool(McpCall {
                name: "delete".into(),
                arguments_json: Some(b"{}".to_vec()),
            }),
        ) else {
            panic!()
        };
        assert_eq!(decode(&err)["code"], -32602);
        let current = read(first, "drift://current");
        let uri = current["uri"].as_str().unwrap();
        assert_eq!(read(first, uri)["tabId"], current["tabId"]);
        assert_ne!(read(second, "drift://current")["uri"], uri);
        for unknown in [uri, "drift://current?tabId=2", "file:///private"] {
            let Reply::Error(err) = invoke(second, Op::ReadResource(unknown.into())) else {
                panic!("unexpected read of {unknown}")
            };
            assert_eq!(decode(&err)["code"], -32002);
        }
    });
    for view in [a, b] {
        assert!(view.requests.is_empty() && view.opened.is_empty() && view.commands.is_empty());
    }
}

fn resource(view: &Explorer, query: Query) -> Outcome {
    crate::context::finish(view.capture("first", Some(query)))
        .outcome
        .unwrap()
}

#[gpui_kit::test]
fn resource_links_survive_reordering_but_never_follow_another_tab(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL, LOCAL]);
    scan(&app, vec![entry(1, "a.txt")]);
    scan(&app, vec![entry(1, "a.txt")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, cx| {
            let Outcome::Current(current) = resource(v, Query::Current(Default::default())) else {
                panic!()
            };
            let id = current.tab.unwrap();
            v.tabs
                .listing_mut(id.tab_id)
                .unwrap()
                .select(1, false, false);
            let other = v
                .tabs
                .ordered()
                .iter()
                .find(|t| t.id != id.tab_id)
                .unwrap()
                .id;
            let gap = if v.tabs.ordered()[0].id == id.tab_id {
                2
            } else {
                0
            };
            v.dispatch(
                Action::MoveTab(MoveTab {
                    tab_id: id.tab_id,
                    gap,
                }),
                w,
                cx,
            );
            let Outcome::Tabs(tabs) = resource(v, Query::Tabs(Default::default())) else {
                panic!()
            };
            assert_eq!(tabs.active_tab_id, id.tab_id);
            assert_eq!(tabs.tabs[usize::from(gap == 2)].tab_id, id.tab_id);
            v.dispatch(Action::ActivateTab(other), w, cx);
            let lookup = |tab| Query::Tab(ReadTabContext { tab: Some(tab) });
            let Outcome::Context(snapshot) = resource(v, lookup(id.clone())) else {
                panic!()
            };
            assert!(matches!(selection(snapshot), State::Resolved(s) if s.items.len() == 1));
            assert_eq!(v.tabs.active_id(), other);
            let mut stale = id.clone();
            stale.window_id = "another".into();
            assert_eq!(
                resource(v, lookup(stale)),
                Outcome::Error(drift_core::v1::ContextError::WindowNotFound.into())
            );
            v.dispatch(Action::CloseTab(id.tab_id), w, cx);
            assert_eq!(
                resource(v, lookup(id)),
                Outcome::Error(drift_core::v1::ContextError::TabNotFound.into())
            );
        });
    })
    .unwrap();
    assert!(app.requests.is_empty() && app.searches.is_empty() && app.opened.is_empty());
}

#[gpui_kit::test]
fn locations_history_and_settings_are_distinct_memory_snapshots(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        app.view.update(cx, |v, cx| {
            let pin = std::path::Path::new(r"D:\SavedOnly");
            v.put_shortcut(pin, 0, cx);
            v.put_shortcut(pin, 1, cx);
            v.create_group(0, false, vec![1], window, cx);
            v.update_group(3, |group| group.collapsed = true, cx);
            use drift_core::v1::RegistrationState;
            v.settings.values.ui_scale = Some(125);
            v.settings.launch.state = RegistrationState::Conflict.into();
            v.settings.quick.state = RegistrationState::RepairRequired.into();
            v.settings.values.update_source = Some(r"\\hidden-host\updates".into());
            let Outcome::Locations(saved) = resource(v, Query::Locations(Default::default()))
            else {
                panic!()
            };
            assert_eq!(
                saved.folders,
                vec![crate::platform::encode(pin.as_os_str()); 2]
            );
            let Outcome::History(history) = resource(v, Query::History(Default::default())) else {
                panic!()
            };
            assert_eq!(history.visits.len(), 1);
            assert_eq!(
                history.visits[0].path,
                Some(crate::platform::encode(LOCAL.as_ref()))
            );
            let Outcome::Settings(settings) = resource(v, Query::Settings(Default::default()))
            else {
                panic!()
            };
            for (name, chord) in [
                ("tab_1", "Ctrl+1"),
                ("location_1", "Alt+1"),
                ("launch", "Win+Alt+E"),
            ] {
                assert!(
                    settings
                        .bindings
                        .iter()
                        .any(|b| b.command == name && b.chord == chord)
                );
            }
            assert_eq!(settings.ui_scale, 125);
            assert_eq!(settings.launch_shortcut, "conflict");
            assert_eq!(settings.quick_launch, "repair_required");
            assert!(settings.update_source_configured);
            assert!(!format!("{settings:?}").contains("hidden-host"));
            assert!(
                settings
                    .bindings
                    .iter()
                    .any(|b| b.command == "copy" && b.chord.eq_ignore_ascii_case("ctrl+c"))
            );
        })
    })
    .unwrap();
    assert!(app.requests.is_empty() && app.searches.is_empty() && app.opened.is_empty());
}

fn read(view: &Explorer) -> WorkContext {
    let result = resolve(view.current_context("first", ReadCurrentContext {}));
    let Some(Outcome::Context(context)) = result.outcome else {
        panic!("expected context, got {result:?}");
    };
    context
}

fn selection(context: WorkContext) -> State {
    context.selection.unwrap().state.unwrap()
}

#[gpui_kit::test]
fn capture_is_atomic_and_revision_ignores_sort_and_settings(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(2, "b.txt"), entry(5, "a.txt")]);
    cx.run_until_parked();
    let (snapshot, revision) = cx.update(|cx| {
        app.view.update(cx, |view, cx| {
            let initial = read(view);
            assert_eq!(initial.tab.as_ref().unwrap().window_id, "first");
            let before = initial.revision;
            assert!(matches!(selection(initial), State::Resolved(s) if s.items.is_empty()));
            let listing = view.tabs.active_mut();
            listing.select(2, false, false);
            let revision = read(view).revision;
            assert!(revision > before);
            let snapshot = view.current_context("first", ReadCurrentContext {});
            view.sort(crate::listing::Column::Name, cx);
            (snapshot, revision)
        })
    });
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        assert_eq!(read(app.view.read(cx)).revision, revision);
        window.press("ctrl-,", cx);
        let view = app.view.read(cx);
        let Outcome::Current(current) = resource(view, Query::Current(Default::default())) else {
            panic!()
        };
        assert_eq!(current.tab.unwrap().tab_id, view.tabs.active_id());
        assert_eq!(current.page.as_deref(), Some("drift://settings"));
        assert_eq!(
            resolve(view.current_context("first", ReadCurrentContext {})).outcome,
            Some(Outcome::NoContext(NoContextReason::Settings.into()))
        );
        window.press("escape", cx);
        app.view.update(cx, |view, _| {
            assert_eq!(read(view).revision, revision);
            let listing = view.tabs.active_mut();
            listing.select(5, false, false);
            listing.select(2, false, false);
            assert!(read(view).revision > revision);
            view.tabs.active_mut().clear_selection();
        });
    })
    .unwrap();
    let Some(Outcome::Context(old)) = resolve(snapshot).outcome else {
        panic!()
    };
    assert!(matches!(selection(old), State::Resolved(s)
        if s.items == [filesystem::item_target(r"C:\work\b.txt".as_ref(), false).into()]));
    assert!(app.requests.is_empty() && app.searches.is_empty() && app.opened.is_empty());
}

#[gpui_kit::test]
fn navigation_moves_the_target_before_the_new_selection_is_known(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(1, "previous")]);
    cx.run_until_parked();
    let next = PathBuf::from(r"D:\other");
    let revision = cx
        .update_window(app.window.into(), |_, window, cx| {
            app.view.update(cx, |view, cx| {
                view.tabs.active_mut().select(1, false, false);
                let before = read(view);
                view.dispatch(
                    drift_core::v1::event::Action::Navigate(filesystem::location(&next)),
                    window,
                    cx,
                );
                let pending = read(view);
                assert_eq!(before.tab, pending.tab);
                assert!(pending.revision > before.revision);
                assert!(
                    matches!(&pending.target.as_ref().unwrap().kind, Some(Kind::Folder(folder))
                if folder.path == Some(crate::platform::encode(next.as_os_str())))
                );
                let revision = pending.revision;
                assert_eq!(
                    selection(pending),
                    State::Unavailable(SelectionUnavailableReason::Pending.into())
                );
                revision
            })
        })
        .unwrap();
    scan(&app, vec![entry(1, "different")]);
    cx.run_until_parked();
    cx.update(|cx| {
        let ready = read(app.view.read(cx));
        assert!(ready.revision > revision);
        assert!(matches!(selection(ready), State::Resolved(s) if s.items.is_empty()));
    });
}

#[gpui_kit::test]
fn missing_stale_and_oversized_selections_never_return_partial_items(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(2, "a.txt")]);
    cx.run_until_parked();
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            let id = view.tabs.active_id();
            let unavailable = |view: &Explorer, reason: SelectionUnavailableReason| {
                assert_eq!(selection(read(view)), State::Unavailable(reason.into()));
            };
            view.tabs.listing_mut(id).unwrap().selection.ordinals = vec![2, 9];
            unavailable(view, SelectionUnavailableReason::Unresolved);
            view.tabs.listing_mut(id).unwrap().selection.ordinals = (0..1025).collect();
            unavailable(view, SelectionUnavailableReason::TooLarge);
            view.tabs.listing_mut(id).unwrap().selection.request_id += 1;
            unavailable(view, SelectionUnavailableReason::Stale);
        })
    });
}

#[gpui_kit::test]
fn a_missing_history_selection_is_unresolved_not_empty(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-h"]);
    cx.update(|cx| {
        app.view.update(cx, |view, _| {
            assert!(view.active().is_history());
            let id = view.tabs.active_id();
            let ordinal = view.active().rows[0].ordinal;
            view.tabs
                .listing_mut(id)
                .unwrap()
                .selection
                .ordinals
                .clear();
            assert!(matches!(selection(read(view)), State::Resolved(s) if s.items.is_empty()));
            view.tabs.listing_mut(id).unwrap().selection.ordinals = vec![ordinal];
            assert!(matches!(selection(read(view)), State::Resolved(s) if s.items.len() == 1));
            view.tabs
                .listing_mut(id)
                .unwrap()
                .selection
                .ordinals
                .push(u64::MAX);
            assert_eq!(
                selection(read(view)),
                State::Unavailable(SelectionUnavailableReason::Unresolved.into())
            );
        })
    });
}

#[gpui_kit::test]
fn applied_queries_do_not_inherit_the_origin_or_old_hits(cx: &mut TestAppContext) {
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "notes.md")]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        window.input("NOTES", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        let folder = read(app.view.read(cx));
        assert!(matches!(folder.target.unwrap().kind, Some(Kind::Folder(f))
            if f.filter.as_deref() == Some("notes")));
        app.view.update(cx, |view, cx| {
            let before = read(view);
            view.sort(crate::listing::Column::Name, cx);
            assert_eq!(read(view), before);
        });
        window.press("escape", cx);
        window.press("ctrl-p", cx);
        window.render_frame(cx);
        window.input("report", cx);
    })
    .unwrap();
    app.busy_after_ms(cx, 180);
    let (request, reply) = app.searches.try_recv().unwrap();
    let remote = PathBuf::from(r"\\host\share\report.pdf");
    reply
        .try_send(request.reply(Ok(SearchPage {
            total: 1,
            hits: vec![SearchHit {
                path: Some(crate::platform::encode(remote.as_os_str())),
                ..Default::default()
            }],
        })))
        .unwrap();
    cx.run_until_parked();
    let previous = cx
        .update_window(app.window.into(), |_, window, cx| {
            let result = read(app.view.read(cx));
            let previous = result.revision;
            assert!(matches!(selection(result), State::Resolved(s)
            if s.items == [filesystem::item_target(&remote, false).into()]));
            window.input("2", cx);
            previous
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, window, cx| {
        let next = read(app.view.read(cx));
        assert!(next.revision > previous);
        assert!(
            matches!(next.target.as_ref().unwrap().kind.as_ref(), Some(Kind::Search(s))
            if s.query == "report2" && s.provider == "test-index")
        );
        assert_eq!(
            selection(next),
            State::Unavailable(SelectionUnavailableReason::Pending.into())
        );
        window.press("ctrl-h", cx);
        window.render_frame(cx);
        window.input("work", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let recent = read(app.view.read(cx));
        assert!(matches!(recent.target.unwrap().kind, Some(Kind::Recent(r))
            if r.filter.as_deref() == Some("work")));
    });
    assert!(app.requests.is_empty() && app.searches.is_empty());
}
