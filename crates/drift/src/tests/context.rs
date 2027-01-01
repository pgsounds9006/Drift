use super::*;
use crate::context::resolve;
use drift_core::v1::{
    NoContextReason, ReadCurrentContext, SearchHit, SearchPage, SelectionUnavailableReason,
    WorkContext, context_result::Outcome, context_selection::State, context_target::Kind,
};

use drift_core::v1::{MoveTab, ReadTabContext, event::Action, read_resource::Query};

#[gpui_kit::test]
fn the_app_advertises_resources_and_tools_and_scopes_detail_to_the_original_window(
    cx: &mut TestAppContext,
) {
    use crate::context::mcp;
    use drift_core::v1::{McpCall, mcp_reply::Outcome as Reply, mcp_request::Operation as Op};
    use serde_json::Value;

    fn invoke(view: &Explorer, op: Op) -> Reply {
        mcp::prepare(op, "bridge-test".into(), Some(view)).finish()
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
        assert_eq!(
            value["schemaVersion"],
            if uri == "drift://locations" { 3 } else { 2 }
        );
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
        assert_eq!(
            decode(&templates)["resourceTemplates"][1]["uriTemplate"],
            "drift://tabs/{id}/items"
        );
        let Reply::Tools(tools) = invoke(first, Op::ListTools(Default::default())) else {
            panic!()
        };
        let catalog = decode(&tools);
        let names: Vec<_> = catalog["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["set_search", "set_usage_analysis", "set_collection"]
        );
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

fn read_locations(view: &Explorer) -> serde_json::Value {
    use drift_core::v1::{mcp_reply::Outcome as Reply, mcp_request::Operation};
    let request = Operation::ReadResource("drift://locations".into());
    let Reply::Resource(bytes) =
        crate::context::mcp::prepare(request, "test".into(), Some(view)).finish()
    else {
        panic!("locations unavailable");
    };
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    serde_json::from_str(reply["contents"][0]["text"].as_str().unwrap()).unwrap()
}

#[gpui_kit::test]
fn locations_follow_sidebar_order_and_keep_collapsed_descendants(cx: &mut TestAppContext) {
    use crate::{
        localization::text,
        places::{DriveInfo, DriveSpace, Drives, SyncRoot},
    };
    use serde_json::json;

    let app = open(cx, &[r"C:\"]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, cx| {
            v.replace_drives(
                Drives {
                    visible: vec![r"C:\".into()],
                    ..Default::default()
                },
                cx,
            );
            v.host.places.update_volume(
                b'C',
                DriveInfo {
                    label: Some("Data".into()),
                    kind: text::DRIVE_LOCAL,
                    space: Some(DriveSpace { used: 188, total: 200 }),
                },
                cx,
            );
            v.put_shortcut(r"D:\도면".as_ref(), 0, cx);
            v.put_shortcut(r"D:\cloud".as_ref(), 1, cx);
            v.create_group(0, true, vec![1, 2], w, cx);
        });
        w.press("escape", cx);
        app.view.update(cx, |v, cx| {
            v.update_group(3, |g| g.name = "프로젝트".into(), cx);
            v.create_group(3, false, vec![1, 2], w, cx);
        });
        w.press("escape", cx);
        app.view.update(cx, |v, cx| {
            v.update_group(4, |g| { g.name = "설계".into(); g.collapsed = true; }, cx);
            v.replace_sync_roots(vec![SyncRoot {
                path: r"D:\cloud".into(), name: "팀 공유".into(), icon: None,
            }], cx);
            let original = v.tree.snapshot();
            let snapshot = read_locations(v);
            let roots = v.tree.fixed_roots();
            assert_eq!(snapshot, json!({
                "schemaVersion":3, "status":"ok", "items":[
                    {"id":format!("root:{}",roots[0].id), "kind":"drive", "name":"C:", "label":"Data", "path":{"text":r"C:\"},
                     "usedBytes":188, "totalBytes":200, "freeBytes":12},
                    {"id":format!("root:{}",roots[1].id), "kind":"sync_root", "name":"팀 공유", "path":{"text":r"D:\cloud"}},
                    {"id":"3", "kind":"section", "name":"프로젝트", "collapsed":false},
                    {"id":"4", "parentId":"3", "kind":"group", "name":"설계", "collapsed":true},
                    {"id":"1", "parentId":"4", "kind":"folder", "name":"도면", "path":{"text":r"D:\도면"}},
                    {"id":"trash", "kind":"trash", "name":v.locale.text(text::TRASH_TITLE), "uri":"drift://trash"}
                ]
            }));
            let tab = items(v, &format!("drift://tabs/{}-{}", v.window_id, v.tabs.active_id()));
            for key in ["usedBytes", "totalBytes", "freeBytes"] {
                assert_eq!(tab["target"][key], snapshot["items"][0][key]);
            }
            assert_eq!(v.tree.snapshot(), original);
            v.update_group(3, |g| g.collapsed = true, cx);
            v.replace_sync_roots(vec![], cx);
            let again = read_locations(v);
            let section = &again["items"][1];
            assert_eq!(section["collapsed"], true);
            assert_eq!(again["items"][2], snapshot["items"][3]);
            assert_eq!(again["items"][3], snapshot["items"][4]);
            assert_eq!(again["items"][4]["name"], "cloud");
            assert_eq!(again["items"][4]["parentId"], "4");
        });
    })
    .unwrap();
    assert!(app.requests.is_empty() && app.opened.is_empty() && app.commands.is_empty());
}

#[gpui_kit::test]
fn registered_drive_uses_the_same_title_as_a_system_drive(cx: &mut TestAppContext) {
    use crate::places::Drives;
    let app = open(cx, &[LOCAL]);
    cx.update(|cx| {
        app.view.update(cx, |v, cx| {
            let drive = PathBuf::from(r"Q:\");
            v.put_shortcut(&drive, 0, cx);
            let saved = read_locations(v);
            let folder = &saved["items"][1];
            assert_eq!(folder["kind"], "folder");
            assert_eq!(folder["name"], "Q:");
            assert_eq!(folder["path"]["text"], r"Q:\");
            assert!(folder.get("freeBytes").is_none());
            v.replace_drives(
                Drives {
                    visible: vec![drive],
                    ..Default::default()
                },
                cx,
            );
            let connected = read_locations(v);
            let root = &connected["items"][0];
            assert_eq!(root["kind"], "drive");
            assert_eq!(root["name"], folder["name"]);
            assert_eq!(root["path"], folder["path"]);
            assert_eq!(connected["items"].as_array().unwrap().len(), 2);
            v.replace_drives(Drives::default(), cx);
            assert_eq!(read_locations(v)["items"][0], *folder);
        });
    });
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
            let locations = read_locations(v);
            let items = &locations["items"];
            assert_eq!(items[1]["kind"], "group");
            assert_eq!(items[1]["collapsed"], true);
            assert_eq!(items[2]["parentId"], items[1]["id"]);
            assert!(items[3].get("parentId").is_none());
            assert_ne!(items[2]["id"], items[3]["id"]);
            assert_eq!(items[2]["path"], items[3]["path"]);
            assert_eq!(items[2]["path"]["text"], pin.to_str().unwrap());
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
    let mut expected: drift_core::v1::ContextItem =
        filesystem::item_target(r"C:\work\b.txt".as_ref(), false).into();
    expected.name = Some("b.txt".into());
    expected.modified_at_ms = Some(1_700_000_000_000);
    expected.size_bytes = Some(2048);
    assert!(matches!(selection(old), State::Resolved(s) if s.items == [expected]));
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
            assert!(matches!(selection(read(view)), State::Resolved(s)
                if s.items.len() == 1 && s.items[0].visited_at_ms.is_some()));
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
            let mut expected: drift_core::v1::ContextItem =
                filesystem::item_target(&remote, false).into();
            expected.name = Some("report.pdf".into());
            assert!(matches!(selection(result), State::Resolved(s) if s.items == [expected]));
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

pub(super) fn tool(
    name: &str,
    args: serde_json::Value,
) -> Result<crate::context::mcp::tools::Prepared, drift_core::v1::mcp_reply::Outcome> {
    crate::context::mcp::tools::prepare(drift_core::v1::McpCall {
        name: name.into(),
        arguments_json: Some(args.to_string().into_bytes()),
    })
}

pub(super) fn apply_tool(
    app: &Fixture,
    name: &str,
    args: serde_json::Value,
    cx: &mut TestAppContext,
) -> Result<crate::context::mcp::tools::Operation, drift_core::v1::mcp_reply::Outcome> {
    let prepared = tool(name, args).unwrap();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |view, cx| prepared.apply(view, w, cx))
    })
    .unwrap()
}

pub(super) fn tool_result(
    op: Result<crate::context::mcp::tools::Operation, drift_core::v1::mcp_reply::Outcome>,
) -> serde_json::Value {
    let reply = match op {
        Ok(op) => smol::block_on(op.finish()),
        Err(reply) => reply,
    };
    let drift_core::v1::mcp_reply::Outcome::Tool(bytes) = reply else {
        panic!()
    };
    serde_json::from_slice(&bytes).unwrap()
}

#[gpui_kit::test]
fn tools_bind_to_one_kind_and_window_without_stealing_focus(cx: &mut TestAppContext) {
    use serde_json::json;
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let folder = dir.path().join("sub");
    let b = folder.join("a.txt");
    std::fs::create_dir(&folder).unwrap();
    for path in [&a, &b] {
        std::fs::write(path, "original").unwrap();
    }
    for args in [
        json!({"title":"","paths":[a]}),
        json!({"title":"bad","paths":[a,a]}),
        json!({"title":"bad","paths":[a,"relative"]}),
        json!({"title":"bad","paths":[a,dir.path().join("missing")]}),
        json!({"title":"bad","paths":[a],"id":null}),
    ] {
        assert!(tool("set_collection", args).is_err());
    }
    let create = |name: &str, args, cx: &mut TestAppContext| apply_tool(&app, name, args, cx);
    let original = cx.update(|cx| app.view.read(cx).tabs.active_id());
    let created = tool_result(create(
        "set_collection",
        json!({"title":"검토","paths":[a,b,folder]}),
        cx,
    ));
    let id = created["structuredContent"]["id"].clone();
    let uri = created["structuredContent"]["itemsUri"].as_str().unwrap();
    let (tab, old) = cx
        .update_window(app.window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("result", 1_u64)).is_some());
            app.view.update(cx, |v, cx| {
                let tab = v.tabs.active_id();
                assert_ne!(original, tab);
                assert_eq!(v.active().rows.len(), 3);
                let row = &items(v, uri)["items"][1];
                assert_eq!(row["path"]["text"], json!(b));
                assert_eq!(row["sizeBytes"], 8);
                assert!(row["modifiedAtMs"].is_number());
                assert_eq!(v.active().result_hit(1).unwrap().path, b);
                assert!(v.active().result_hit(2).unwrap().directory);
                v.tabs.active_mut().select(1, false, false);
                let snap = resolve(v.current_context(&v.window_id, Default::default()));
                let Some(Outcome::Context(context)) = snap.outcome else {
                    panic!()
                };
                let path = crate::platform::encode(b.as_os_str());
                let State::Resolved(selected) = selection(context) else {
                    panic!()
                };
                assert_eq!(selected.items[0].path, Some(path));
                assert_eq!(selected.items[0].size_bytes, Some(8));
                assert_eq!(
                    selected.items[0].modified_at_ms,
                    row["modifiedAtMs"].as_i64()
                );
                v.tabs.active_mut().begin_filter();
                v.tabs.active_mut().filter_by("txt".into(), tab, cx);
                assert_eq!(v.active().rows.len(), 2);
                (tab, v.tabs.origin())
            })
        })
        .unwrap();
    let wrong = create("set_search", json!({"id":id,"query":"bad"}), cx);
    assert_eq!(tool_result(wrong)["isError"], true);
    let opened = create("set_search", json!({"query":"ext:mp3"}), cx);
    let search_id = json!(opened.unwrap().uri);
    let replaced = create(
        "set_collection",
        json!({"id":id,"title":"교체","paths":[folder,a]}),
        cx,
    );
    assert_eq!(tool_result(replaced)["structuredContent"]["id"], id);
    cx.update_window(app.window.into(), |_, w, cx| {
        use gpui_kit::Focusable;
        app.view.update(cx, |v, cx| {
            let input = &v.active().field.as_ref().unwrap().input;
            assert!(input.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(items(v, uri)["status"], "stale");
            assert!(v.tabs.at_mut(old).is_none());
            let list = v.tabs.listing(tab).unwrap();
            assert_eq!(list.rows.len(), 1);
            assert!(list.selection.ordinals.is_empty());
            assert_eq!(list.result_hit(1).unwrap().path, a);
            v.dispatch(Action::ActivateTab(original), w, cx);
        });
    })
    .unwrap();
    let foreign = json!(format!(
        "drift://tabs/00000000000000000000000000000000-{tab}"
    ));
    for wrong in [search_id, foreign] {
        let rejected = create(
            "set_collection",
            json!({"id":wrong,"title":"x","paths":[a]}),
            cx,
        );
        assert_eq!(tool_result(rejected)["isError"], true);
    }
    assert!(app.opened.is_empty() && app.commands.is_empty());
}

pub(super) fn items(view: &Explorer, uri: &str) -> serde_json::Value {
    use drift_core::v1::{mcp_reply::Outcome, mcp_request::Operation};
    let op = Operation::ReadResource(uri.to_owned());
    let Outcome::Resource(bytes) =
        crate::context::mcp::prepare(op, String::new(), Some(view)).finish()
    else {
        panic!("missing {uri}")
    };
    let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    serde_json::from_str(result["contents"][0]["text"].as_str().unwrap()).unwrap()
}

#[gpui_kit::test]
fn selection_and_page_share_visible_folder_measurements_without_new_work(cx: &mut TestAppContext) {
    use crate::listing::{FolderSizes, Sizes};
    use drift_core::v1::{
        EntryIdentity, FolderMeasurement, IndexCoverage, index_coverage::Freshness,
    };
    use serde_json::json;
    let app = open(cx, &[LOCAL]);
    let identity = EntryIdentity {
        folder_key: vec![1],
        entry_key: vec![2],
    };
    scan(
        &app,
        vec![DirectoryEntry {
            directory: true,
            identity: Some(identity.clone()),
            size_bytes: None,
            ..entry(0, "drift")
        }],
    );
    cx.run_until_parked();
    cx.update(|cx| {
        app.view.update(cx, |v, _| {
            v.tabs.active_mut().select(0, false, false);
            let uri = format!("drift://tabs/{}-{}", v.window_id, v.tabs.active_id());
            let row = |view: &Explorer| {
                let tab = items(view, &uri);
                let page = items(view, tab["itemsUri"].as_str().unwrap());
                assert_eq!(tab["selection"]["items"], page["items"]);
                page["items"][0].clone()
            };
            assert!(row(v).get("sizeBytes").is_none());
            v.folder_sizes = FolderSizes::from_measurements([FolderMeasurement {
                parent: Some(crate::platform::encode(LOCAL.as_ref())),
                identity: Some(identity.clone()),
                logical_bytes: 0,
                observed_unix_ms: 1000,
                coverage: Some(IndexCoverage { freshness: Freshness::Pending.into(), omissions: vec![] }),
            }]);
            let partial = row(v);
            assert_eq!(partial.get("sizeBytes"), Some(&serde_json::Value::Null));
            assert_eq!(partial["sizePartial"], true);
            assert_eq!(partial["changedSinceMeasurement"], true);
            let indexed = |bytes| Sizes::default().updated_index(crate::index::analysis::usage::Totals {
                entries: vec![(identity.clone(), bytes)],
                observed_ms: 1_700_000_000_001,
            });
            v.tabs.active_mut().indexed_sizes = indexed(0);
            let empty = row(v);
            assert_eq!(empty["sizeBytes"], 0);
            assert_eq!(empty["sizePartial"], false);
            v.tabs.active_mut().indexed_sizes = indexed(161_920_267_059);
            assert_eq!(row(v), json!({
                "path":{"text":r"C:\work\drift"}, "name":"drift", "kind":"folder",
                "modifiedAtMs":1_700_000_000_000_i64, "sizeBytes":161_920_267_059_u64,
                "sizeObservedAtMs":1_700_000_000_001_i64, "sizePartial":false, "changedSinceMeasurement":false
            }));
            let snapshot = v.current_context(&v.window_id, Default::default());
            let previous = &v.active().indexed_sizes;
            let refreshed = previous.updated_index(crate::index::analysis::usage::Totals {
                entries: vec![(identity.clone(), 161_920_267_059)],
                observed_ms: 1_700_000_005_000,
            });
            assert!(previous.same_indexed_amounts(&refreshed));
            v.tabs.active_mut().indexed_sizes = refreshed;
            assert_eq!(row(v)["sizeObservedAtMs"], 1_700_000_005_000_i64);
            let prefs = v.settings.values.file_columns.get_or_insert_default();
            prefs.hide_modified = true;
            prefs.hide_size = true;
            v.tabs.active_mut().indexed_sizes = Sizes::default();
            assert_eq!(row(v), json!({"path":{"text":r"C:\work\drift"}, "name":"drift", "kind":"folder"}));
            let Some(Outcome::Context(old)) = resolve(snapshot).outcome else { panic!() };
            assert!(matches!(selection(old), State::Resolved(s) if s.items[0].size_bytes == Some(161_920_267_059)));
        });
    });
    assert!(app.requests.is_empty() && app.searches.is_empty() && app.opened.is_empty());
}

#[gpui_kit::test]
fn set_search_returns_the_accepted_page_status_and_reuses_the_exact_tab(cx: &mut TestAppContext) {
    use serde_json::json;
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![entry(0, "original.txt")]);
    cx.run_until_parked();
    let run = |args, cx: &mut TestAppContext| apply_tool(&app, "set_search", args, cx);
    for args in [
        json!({"query":""}),
        json!({"query":"a","open":true}),
        json!({"query":"a","id":null}),
    ] {
        assert!(tool("set_search", args).is_err());
    }
    assert!(tool("search", json!({"query":"a"})).is_err());
    let original = cx.update(|cx| {
        let v = app.view.read(cx);
        let tab = v.tabs.active_id();
        let uri = format!("drift://tabs/{}-{tab}/items", v.window_id);
        assert_eq!(
            items(v, &uri)["items"][0]["path"]["text"],
            r"C:\work\original.txt"
        );
        tab
    });
    let opened = run(json!({"query":"ext:mp3"}), cx);
    app.busy_after_ms(cx, 180);
    let (req, tx) = app.searches.try_recv().unwrap();
    assert_eq!(req.query, "ext:mp3");
    let hit = |i| SearchHit {
        path: Some(crate::platform::encode(format!(r"C:\test{i}.mp3").as_ref())),
        modified_unix_ms: Some(1234),
        size_bytes: Some(i as u64),
        ..Default::default()
    };
    let total = req.limit + 1;
    let hits = (0..req.limit).map(hit).collect();
    tx.try_send(req.reply(Ok(SearchPage { total, hits })))
        .unwrap();
    cx.run_until_parked();
    let result = tool_result(opened);
    let value = &result["structuredContent"];
    assert_eq!(value["status"], "ready");
    assert_eq!(value["total"], total);
    let uri = value["itemsUri"].as_str().unwrap();
    let id = &value["id"];
    let search = cx
        .update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |v, cx| {
                let search = v.tabs.active_id();
                let page = items(v, uri);
                assert_eq!(page["items"][0]["path"]["text"], r"C:\test0.mp3");
                assert_eq!(page["items"][0]["name"], "test0.mp3");
                assert_eq!(page["items"][0]["modifiedAtMs"], 1234);
                assert_eq!(page["items"][0]["sizeBytes"], 0);
                assert_eq!(
                    items(v, id.as_str().unwrap())["selection"]["items"][0],
                    page["items"][0]
                );
                assert_eq!(page["items"].as_array().unwrap().len(), req.limit as usize);
                assert!(app.searches.is_empty());
                let queue = app.searches.clone();
                let worker = std::thread::spawn(move || {
                    let (next, reply) = smol::block_on(smol::future::or(
                        async { queue.recv().await.ok() },
                        async {
                            smol::Timer::after(std::time::Duration::from_secs(2)).await;
                            None
                        },
                    ))
                    .unwrap();
                    assert_eq!(next.query_id, req.query_id);
                    assert_eq!(next.offset, req.limit);
                    reply
                        .try_send(next.reply(Ok(SearchPage {
                            total,
                            hits: vec![hit(next.offset)],
                        })))
                        .unwrap();
                });
                let last = items(v, page["nextUri"].as_str().unwrap());
                worker.join().unwrap();
                assert_eq!(last["items"].as_array().unwrap().len(), 1);
                assert_eq!(last["items"][0]["sizeBytes"], req.limit);
                assert_eq!(last["items"][0]["modifiedAtMs"], 1234);
                assert!(last.get("nextUri").is_none());
                assert_eq!(v.active().selection.single(), Some(0));
                v.dispatch(Action::ActivateTab(original), w, cx);
                search
            })
        })
        .unwrap();
    assert!(app.searches.is_empty());
    let old = run(json!({"id":id,"query":"old"}), cx);
    let update = run(json!({"id":id,"query":"ext:pdf"}), cx);
    assert_eq!(
        tool_result(old)["structuredContent"]["status"],
        "superseded"
    );
    app.busy_after_ms(cx, 180);
    let (req, tx) = app.searches.try_recv().unwrap();
    assert_eq!(req.query, "ext:pdf");
    tx.try_send(req.reply(Ok(SearchPage::default()))).unwrap();
    cx.run_until_parked();
    let reply = tool_result(update);
    assert_eq!(reply["structuredContent"]["id"], *id);
    assert_eq!(reply["structuredContent"]["total"], 0);
    let failed = run(json!({"id":id,"query":"invalid"}), cx);
    app.busy_after_ms(cx, 180);
    let (bad, tx) = app.searches.try_recv().unwrap();
    tx.try_send(bad.reply(Err(drift_core::v1::SearchError::UnsupportedQuery)))
        .unwrap();
    cx.run_until_parked();
    let error = tool_result(failed);
    assert_eq!(error["isError"], true);
    assert_eq!(error["structuredContent"]["status"], "failed");
    assert!(error["structuredContent"].get("total").is_none());
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, cx| {
            assert_eq!(v.tabs.active_id(), original);
            assert!(v.focus.is_focused(w));
            assert_eq!(v.tabs.ordered().len(), 2);
            assert_eq!(items(v, uri)["status"], "stale");
            let input = &v
                .tabs
                .listing(search)
                .unwrap()
                .field
                .as_ref()
                .unwrap()
                .input;
            assert_eq!(input.read(cx).text().to_string(), "invalid");
            v.dispatch(Action::CloseTab(search), w, cx);
        });
    })
    .unwrap();
    let closed = run(json!({"id":id,"query":"closed"}), cx);
    assert_eq!(tool_result(closed)["isError"], true);
    cx.update(|cx| assert_eq!(app.view.read(cx).tabs.ordered().len(), 1));
}

#[gpui_kit::test]
fn revealing_a_background_search_does_not_replace_its_first_page(cx: &mut TestAppContext) {
    use crate::explorer::TabExecution;
    use drift_core::v1::{SetTab, set_tab};
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    keys(&app, cx, &["ctrl-p"]);
    let id = cx.update(|cx| app.view.read(cx).tabs.active_id());
    keys(&app, cx, &["ctrl-1"]);
    let (run, first) = cx
        .update_window(app.window.into(), |_, w, cx| {
            app.view.update(cx, |v, cx| {
                // A restored background tab has not mounted a query field yet.
                v.tabs.listing_mut(id).unwrap().field = None;
                let before = v.tabs.active_id();
                let request = SetTab {
                    tab_id: Some(id),
                    content: Some(set_tab::Content::Query("report".into())),
                };
                let TabExecution::Search { run, first, .. } = v.set_tab(request, w, cx).unwrap()
                else {
                    panic!()
                };
                assert_eq!(run.tab_id, id);
                assert_eq!(v.tabs.active_id(), before);
                (run, first)
            })
        })
        .unwrap();
    app.busy_after_ms(cx, 180);
    let (query, reply) = app.searches.try_recv().unwrap();
    assert_eq!(query.query_id, run.generation);
    keys(&app, cx, &["ctrl-2"]);
    app.busy_after_ms(cx, 180);
    assert!(
        app.searches.is_empty(),
        "focus restarted the pending search"
    );
    reply
        .try_send(query.reply(Ok(SearchPage::default())))
        .unwrap();
    cx.run_until_parked();
    let page = first.try_recv().unwrap();
    assert_eq!(page.query_id, run.generation);
    assert_eq!(page.result, Ok(0));
}

#[gpui_kit::test]
fn tab_operations_reject_before_changing_the_window(cx: &mut TestAppContext) {
    use drift_core::v1::{
        Collection, Outcome, SetTab,
        set_tab::{Content, Listing},
    };
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    cx.update_window(app.window.into(), |_, w, cx| {
        app.view.update(cx, |v, cx| {
            let before = v.tabs.state().clone();
            let query = Some(Content::Query("query".to_owned()));
            let mut check = |id, content, reason| {
                let rejected = v
                    .set_tab(
                        SetTab {
                            tab_id: id,
                            content,
                        },
                        w,
                        cx,
                    )
                    .err();
                assert_eq!(rejected, Some(reason));
                assert_eq!(v.tabs.state(), &before);
            };
            check(
                Some(before.active_tab_id),
                query.clone(),
                Outcome::InvalidEvent,
            );
            check(Some(u64::MAX), query.clone(), Outcome::TabNotFound);
            let listing = Listing {
                collection: Some(Collection {
                    title: "valid".into(),
                    items: vec![crate::filesystem::item_target(
                        std::path::Path::new(LOCAL),
                        true,
                    )],
                }),
                entries: vec![],
            };
            check(None, Some(Content::Listing(listing)), Outcome::InvalidEvent);
            v.host.search = None;
            assert_eq!(
                v.set_tab(
                    SetTab {
                        tab_id: None,
                        content: query
                    },
                    w,
                    cx
                )
                .err(),
                Some(Outcome::SearchUnavailable)
            );
            assert_eq!(v.tabs.state(), &before);
        });
    })
    .unwrap();
    assert!(app.searches.is_empty());
}

#[gpui_kit::test]
fn a_pending_tool_search_follows_index_updates_but_never_another_input(cx: &mut TestAppContext) {
    use serde_json::json;
    let app = open(cx, &[LOCAL]);
    scan(&app, vec![]);
    cx.run_until_parked();
    let run = |args, cx: &mut TestAppContext| apply_tool(&app, "set_search", args, cx);
    let search = run(json!({"query":"first"}), cx);
    let id = search.as_ref().unwrap().uri.clone();
    app.busy_after_ms(cx, 180);
    let (first, old) = app.searches.try_recv().unwrap();
    cx.update(|cx| app.view.update(cx, |v, cx| v.index_changed(true, cx)));
    cx.run_until_parked();
    let (next, reply) = app.searches.try_recv().unwrap();
    assert!(old.is_closed());
    assert_ne!(first.query_id, next.query_id);
    assert_eq!(first.query, next.query);
    reply
        .try_send(next.reply(Ok(SearchPage::default())))
        .unwrap();
    cx.run_until_parked();
    let result = tool_result(search);
    let value = &result["structuredContent"];
    assert_eq!(value["status"], "ready");
    assert_eq!(
        value["itemsUri"],
        format!("{id}/items?generation={}&offset=0", next.query_id)
    );
    cx.update(|cx| {
        assert_eq!(
            items(app.view.read(cx), value["itemsUri"].as_str().unwrap())["status"],
            "ready"
        )
    });

    let replaced = run(json!({"id":id,"query":"replaced"}), cx);
    let stale = replaced.as_ref().unwrap().target().unwrap();
    let current = run(json!({"id":id,"query":"current"}), cx);
    let cancel = current.as_ref().unwrap().target().unwrap();
    cx.update(|cx| app.view.update(cx, |v, cx| stale.cancel(v, cx)));
    assert_eq!(
        tool_result(replaced)["structuredContent"]["status"],
        "superseded"
    );
    app.busy_after_ms(cx, 180);
    let (req, waiting) = app.searches.try_recv().unwrap();
    assert_eq!(req.query, "current");
    assert!(!waiting.is_closed());
    keys(&app, cx, &["ctrl-1"]);
    cx.update(|cx| app.view.update(cx, |v, cx| v.index_changed(true, cx)));
    cx.run_until_parked();
    let (refreshed, active) = app.searches.try_recv().unwrap();
    assert_ne!(req.query_id, refreshed.query_id);
    assert!(waiting.is_closed());
    cx.update(|cx| app.view.update(cx, |v, cx| cancel.cancel(v, cx)));
    cx.run_until_parked();
    assert!(active.is_closed());
    let result = tool_result(current);
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["status"], "stopped");
    cx.update(|cx| {
        app.view.update(cx, |v, cx| {
            assert!(v.active().is_directory());
            assert_eq!(v.tabs.ordered().len(), 2);
            v.index_changed(true, cx);
        })
    });
    app.busy_after_ms(cx, 180);
    assert!(app.searches.is_empty());
    let retried = run(json!({"id":id,"query":"retry"}), cx);
    app.busy_after_ms(cx, 180);
    let (req, reply) = app.searches.try_recv().unwrap();
    assert_eq!(req.query, "retry");
    reply
        .try_send(req.reply(Ok(SearchPage::default())))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(tool_result(retried)["structuredContent"]["status"], "ready");
}

#[test]
fn slow_calls_return_one_terminal_result_without_an_intermediate_read() {
    use crate::{
        context::mcp::tools::Operation, explorer::TabExecution, listing::analysis::Observation,
        search::FirstPage,
    };
    use drift_core::v1::{TabRun, mcp_reply::Outcome};
    let (matches, first) = async_channel::bounded(1);
    let (done, completion) = async_channel::bounded(1);
    let (_updates, progress) = async_channel::bounded(1);
    let search = Operation {
        uri: "drift://tabs/test-1".into(),
        execution: TabExecution::Search {
            run: TabRun {
                tab_id: 1,
                generation: 2,
            },
            query: "ext:mp3".into(),
            first,
        },
    };
    let scan = Operation {
        uri: "drift://tabs/test-3".into(),
        execution: TabExecution::Analysis {
            run: TabRun {
                tab_id: 3,
                generation: 4,
            },
            count: 2,
            observation: Observation {
                completion,
                progress,
            },
        },
    };
    let (search, scan, ()) = smol::block_on(async {
        futures_util::join!(search.finish(), scan.finish(), async {
            // Neither the old app cutoff nor the old whole-request timeout
            // should turn a still-running operation into a polling protocol.
            smol::Timer::after(std::time::Duration::from_millis(2100)).await;
            matches
                .try_send(FirstPage {
                    query_id: 2,
                    result: Ok(193),
                })
                .unwrap();
            done.try_send(Ok(2)).unwrap();
        })
    });
    for (reply, total) in [(search, 193), (scan, 2)] {
        let Outcome::Tool(bytes) = reply else {
            panic!()
        };
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["isError"], false);
        let execution = &value["structuredContent"];
        assert_eq!(execution["status"], "ready");
        assert_eq!(execution["total"], total);
        assert!(execution["itemsUri"].is_string());
        assert!(execution.get("items").is_none());
    }
}
