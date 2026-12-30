//! Explicit public projection. Internal revisions and future protobuf fields
//! do not automatically become part of the resource.
use super::{ABOUT, APPEARANCE, INTERACTION, LOCATIONS, SETTINGS, SHORTCUTS, TAB_SETTINGS};
use base64::{Engine, engine::general_purpose::STANDARD};
use drift_core::v1::{
    ContextError, ContextItem, ItemKind, NoContextReason, PathValue,
    SelectionUnavailableReason as Reason, context_result::Outcome, context_selection::State,
    context_target::Kind, path_value::Representation,
};
use drift_core::v1::{SettingsContext, SidebarLocation, TabRef};
use serde_json::{Value, json};

pub(super) fn path(path: Option<PathValue>) -> Option<Value> {
    let path = path?;
    Some(match path.representation? {
        Representation::Text(text) => json!({ "text": text }),
        Representation::UnitsLe(bytes) => json!({ "unitsLe": STANDARD.encode(bytes) }),
        Representation::Octets(bytes) => json!({ "octets": STANDARD.encode(bytes) }),
    })
}

pub(super) fn item(item: ContextItem) -> Option<Value> {
    let kind = match item.kind() {
        ItemKind::File => "file",
        ItemKind::Folder => "folder",
        ItemKind::Unspecified => return None,
    };
    let mut value = json!({ "kind": kind, "path": path(item.path)? });
    if let Some(name) = item.name {
        value["name"] = json!(name);
    }
    if let Some(time) = item.modified_at_ms {
        value["modifiedAtMs"] = json!(time);
    }
    if let Some(time) = item.visited_at_ms {
        value["visitedAtMs"] = json!(time);
    }
    if item.size_bytes.is_some() || item.measurement.is_some() {
        value["sizeBytes"] = json!(item.size_bytes);
    }
    if let Some(measurement) = item.measurement {
        value["sizeObservedAtMs"] = json!(measurement.observed_at_ms);
        value["sizePartial"] = json!(measurement.partial);
        value["changedSinceMeasurement"] = json!(measurement.changed_since_measurement);
    }
    Some(value)
}

fn with_space(mut value: Value, space: Option<drift_core::v1::ContextDriveSpace>) -> Value {
    if let Some(space) = space
        && space.total_bytes > 0
        && let Some(free) = space.total_bytes.checked_sub(space.used_bytes)
    {
        value["totalBytes"] = json!(space.total_bytes);
        value["usedBytes"] = json!(space.used_bytes);
        value["freeBytes"] = json!(free);
    }
    value
}

fn target(target: Kind) -> Option<Value> {
    Some(match target {
        Kind::Folder(folder) => with_space(
            json!({
                "kind": "folder", "path": path(folder.path)?, "filter": folder.filter,
            }),
            folder.space,
        ),
        Kind::Search(search) => json!({
            "kind": "search", "provider": search.provider, "query": search.query,
        }),
        Kind::Collection(c) => {
            json!({"kind":"collection","title":c.title,"count":c.count,"filter":c.filter})
        }
        Kind::UsageAnalysis(a) => json!({"kind":"usage_analysis","count":a.count}),
        Kind::Recent(recent) => json!({ "kind": "recent", "filter": recent.filter }),
    })
}

pub(super) fn selection(state: State) -> Option<Value> {
    match state {
        State::Resolved(resolved) => {
            let items = resolved
                .items
                .into_iter()
                .map(item)
                .collect::<Option<Vec<_>>>()?;
            Some(json!({ "status": "resolved", "items": items }))
        }
        State::Unavailable(code) => {
            let reason = match Reason::try_from(code).ok()? {
                Reason::Pending => "pending",
                Reason::Stale => "stale",
                Reason::Unresolved => "unresolved",
                Reason::TooLarge => "too_large",
                Reason::Unspecified => return None,
            };
            Some(json!({ "status": "unavailable", "reason": reason }))
        }
    }
}

fn settings(uri: &str, s: SettingsContext) -> Option<Value> {
    let mut sections = serde_json::Map::new();
    if uri == SETTINGS {
        sections.insert("general".into(), json!({
            "language": s.language, "followsSystemLanguage": s.follows_system_language,
            "foldersFirst": s.folders_first, "showTreePaths": s.show_tree_paths,
            "pinInSystemFavorites": s.pin_in_system_favorites, "updateSourceConfigured": s.update_source_configured,
            "quickLaunch": s.quick_launch, "launchShortcut": s.launch_shortcut,
            "showModified": s.show_modified, "showSize": s.show_size,
        }));
    }
    if matches!(uri, SETTINGS | INTERACTION) {
        sections.insert(
            "interaction".into(),
            json!({
                "showNavigationButtons": s.show_navigation_buttons,
                "dragExtraWidth": s.drag_extra_width,
            }),
        );
    }
    if matches!(uri, SETTINGS | APPEARANCE) {
        sections.insert(
            "appearance".into(),
            json!({
                "colorMode": s.color_mode, "uiScale": s.ui_scale, "tabBackdrop": s.tab_backdrop,
                "acrylicStrength": s.acrylic_strength, "design": s.design,
                "accentColor": s.accent_color.map(|c| format!("#{c:06X}")),
            }),
        );
    }
    if matches!(uri, SETTINGS | TAB_SETTINGS) {
        sections.insert(
            "tabs".into(),
            json!({
                "alwaysShowNumbers": s.always_show_tab_numbers,
                "alwaysShowCloseButtons": s.always_show_close_buttons,
            }),
        );
    }
    if matches!(uri, SETTINGS | SHORTCUTS) {
        let mut keys = std::collections::BTreeMap::<_, Vec<_>>::new();
        for binding in s.bindings {
            keys.entry(binding.command).or_default().push(binding.chord);
        }
        sections.insert("shortcuts".into(), json!(keys));
    }
    (!sections.is_empty()).then_some(Value::Object(sections))
}

fn pointer(window: &str, id: u64) -> Result<Value, ContextError> {
    let tab = TabRef::checked(window, id).ok_or(ContextError::Unavailable)?;
    Ok(json!({"tabId": tab.key(), "uri": tab.uri()}))
}

fn locations(items: Vec<SidebarLocation>) -> Result<Value, ContextError> {
    use drift_core::v1::sidebar_location::Kind;

    let invalid = ContextError::Unavailable;
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let mut row = match item.kind.ok_or(invalid)? {
            Kind::Drive(d) => {
                json!({"kind":"drive", "label":d.label, "path":path(d.path).ok_or(invalid)?})
            }
            Kind::SyncRoot(p) => json!({"kind":"sync_root", "path":path(Some(p)).ok_or(invalid)?}),
            Kind::Folder(p) => json!({"kind":"folder", "path":path(Some(p)).ok_or(invalid)?}),
            Kind::Section(s) => json!({"kind":"section", "collapsed":s.collapsed}),
            Kind::Group(g) => json!({"kind":"group", "collapsed":g.collapsed}),
            Kind::Trash(_) => {
                json!({"kind":"trash", "uri":drift_core::InternalUri::Trash.to_string()})
            }
        };
        row["id"] = json!(item.id);
        if let Some(parent) = item.parent_id {
            row["parentId"] = json!(parent);
        }
        row["name"] = json!(item.name);
        rows.push(with_space(row, item.space));
    }
    Ok(Value::Array(rows))
}

// The resource layout has its own version, independent of the IPC envelope.
pub(super) const SCHEMA: u32 = 2;
const LOCATIONS_SCHEMA: u32 = 3;

pub(super) fn project(
    uri: &str,
    outcome: Outcome,
    bridge_version: &str,
) -> Result<Value, ContextError> {
    let invalid = ContextError::Unavailable;
    let schema = if uri == LOCATIONS {
        LOCATIONS_SCHEMA
    } else {
        SCHEMA
    };
    let mut value = match outcome {
        Outcome::Error(reason) => {
            return Err(ContextError::try_from(reason).unwrap_or(invalid));
        }
        Outcome::NoContext(code) => {
            let reason = match NoContextReason::try_from(code).map_err(|_| invalid)? {
                NoContextReason::NoWindow => "no_window",
                NoContextReason::Settings => "settings",
                NoContextReason::UnsupportedView => "unsupported_view",
                NoContextReason::Unspecified => return Err(invalid),
            };
            return Ok(
                json!({ "schemaVersion": schema, "status": "no_context", "reason": reason }),
            );
        }
        Outcome::Current(view) => {
            let tab = view.tab.ok_or(invalid)?;
            let mut link = pointer(&tab.window_id, tab.tab_id)?;
            link["windowId"] = json!(tab.window_id);
            if let Some(page) = view.page {
                if !matches!(
                    page.as_str(),
                    SETTINGS
                        | INTERACTION
                        | APPEARANCE
                        | TAB_SETTINGS
                        | SHORTCUTS
                        | ABOUT
                        | TabRef::COLLECTION
                ) {
                    return Err(invalid);
                }
                link["page"] = json!(page);
            }
            link
        }
        Outcome::Tabs(list) => {
            let mut tabs = Vec::with_capacity(list.tabs.len());
            for tab in list.tabs {
                let mut link = pointer(&list.window_id, tab.tab_id)?;
                link["title"] = json!(tab.title);
                link["dormant"] = json!(tab.dormant);
                tabs.push(link);
            }

            json!({"windowId": list.window_id, "activeTabId": TabRef::checked(&list.window_id, list.active_tab_id).ok_or(invalid)?.key(),
                   "tabs": tabs})
        }
        Outcome::Context(context) => {
            let tab = context.tab.ok_or(invalid)?;
            let kind = context.target.and_then(|t| t.kind).ok_or(invalid)?;
            let state = context.selection.and_then(|s| s.state).ok_or(invalid)?;
            let has_items = !matches!(kind, Kind::Recent(_));
            let mut detail = json!({
                "windowId": tab.window_id, "tabId": tab.key(),
                "target": target(kind).ok_or(invalid)?,
                "selection": selection(state).ok_or(invalid)?,
            });
            if has_items {
                detail["itemsUri"] = json!(format!("{}/items", tab.uri()));
            }
            detail
        }
        Outcome::Settings(s) => settings(uri, s).ok_or(invalid)?,
        Outcome::Locations(l) => {
            let mut tree = json!({});
            tree["items"] = locations(l.items)?;
            tree
        }
        Outcome::History(h) => {
            let mut visits = Vec::with_capacity(h.visits.len());
            for visit in h.visits {
                visits.push(json!({"path":path(visit.path).ok_or(invalid)?, "visitedAtMs":visit.visited_at_ms}));
            }
            json!({"visits": visits})
        }
        Outcome::About(a) => {
            json!({"version":a.version, "mcpVersion":bridge_version})
        }
    };
    value["schemaVersion"] = json!(schema);
    value["status"] = json!("ok");
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::super::{CURRENT, ReadTabContext, TABS, query};
    use super::*;
    use drift_core::v1::{
        ContextResult, ContextSelection, ContextTarget, RecentContext, ResolvedSelection, TabRef,
        WorkContext, read_resource::Query,
    };

    fn from_wire(uri: &str, query: Query, result: ContextResult) -> Result<Value, ContextError> {
        super::project(uri, result.for_query(&query)?, "test")
    }

    #[test]
    fn offline_reply_uses_the_same_no_window_shape() {
        let offline: Value = serde_json::from_str(NoContextReason::NO_WINDOW_JSON).unwrap();
        let result = Outcome::NoContext(NoContextReason::NoWindow.into());
        assert_eq!(super::project(CURRENT, result, "test").unwrap(), offline);
    }

    #[test]
    fn current_and_tab_list_link_to_the_same_detail_without_disclosing_selection() {
        use drift_core::v1::{OpenTab, OpenTabsContext};
        let window = "0123456789abcdef0123456789abcdef".to_string();
        let tab = TabRef {
            window_id: window.clone(),
            tab_id: u64::MAX,
        };
        let link = from_wire(
            CURRENT,
            Query::Current(Default::default()),
            ContextResult {
                outcome: Some(Outcome::Current(drift_core::v1::CurrentView {
                    tab: Some(tab.clone()),
                    page: None,
                })),
            },
        )
        .unwrap();
        let index = from_wire(
            TABS,
            Query::Tabs(Default::default()),
            ContextResult {
                outcome: Some(Outcome::Tabs(OpenTabsContext {
                    window_id: window,
                    active_tab_id: tab.tab_id,
                    tabs: vec![OpenTab {
                        tab_id: tab.tab_id,
                        title: "docs".into(),
                        dormant: false,
                    }],
                })),
            },
        )
        .unwrap();
        assert_eq!(link["tabId"], index["activeTabId"]);
        assert_eq!(link["uri"], index["tabs"][0]["uri"]);
        assert!(link.get("selection").is_none() && link.get("target").is_none());
        let uri = link["uri"].as_str().unwrap();
        let lookup = query(uri).unwrap();
        assert_eq!(lookup, Query::Tab(ReadTabContext { tab: Some(tab) }));
        assert_eq!(
            from_wire(
                uri,
                lookup,
                ContextResult {
                    outcome: Some(Outcome::History(Default::default()))
                }
            ),
            Err(ContextError::Unavailable)
        );
        for suffix in ["?query=x", "/other", "#fragment", "0"] {
            assert!(query(&format!("{uri}{suffix}")).is_none());
        }
    }

    #[test]
    fn reading_one_settings_section_excludes_other_fields() {
        let result = ContextResult {
            outcome: Some(Outcome::Settings(SettingsContext {
                ui_scale: 125,
                show_navigation_buttons: Some(true),
                drag_extra_width: Some(0),
                always_show_tab_numbers: true,
                ..Default::default()
            })),
        };
        let value = from_wire(APPEARANCE, query(APPEARANCE).unwrap(), result.clone()).unwrap();
        assert_eq!(value["appearance"]["uiScale"], 125);
        assert!(value.get("tabs").is_none() && value.get("general").is_none());
        let interaction =
            from_wire(INTERACTION, query(INTERACTION).unwrap(), result.clone()).unwrap();
        assert_eq!(interaction["interaction"]["showNavigationButtons"], true);
        assert_eq!(interaction["interaction"]["dragExtraWidth"], 0);
        assert!(interaction.get("appearance").is_none() && interaction.get("general").is_none());
        let all = from_wire(SETTINGS, query(SETTINGS).unwrap(), result).unwrap();
        assert_eq!(interaction["interaction"], all["interaction"]);
        assert_eq!(value["appearance"], all["appearance"]);
        assert_eq!(all["tabs"]["alwaysShowNumbers"], true);
    }

    fn project(state: State) -> Result<Value, ContextError> {
        let work = WorkContext {
            tab: Some(TabRef {
                window_id: "0123456789abcdef0123456789abcdef".into(),
                tab_id: u64::MAX,
            }),
            target: Some(ContextTarget {
                kind: Some(Kind::Recent(RecentContext { filter: None })),
            }),
            selection: Some(ContextSelection { state: Some(state) }),
            revision: Some(987),
        };
        let query = Query::Tab(ReadTabContext {
            tab: work.tab.clone(),
        });
        from_wire(
            "",
            query,
            ContextResult {
                outcome: Some(Outcome::Context(work)),
            },
        )
    }

    #[test]
    fn public_shape_retains_uint64_and_raw_units_without_exposing_revision() {
        let items = vec![ContextItem {
            kind: ItemKind::File.into(),
            path: Some(Representation::UnitsLe(vec![67, 0, 58, 0, 92, 0, 0, 216]).into()),
            ..Default::default()
        }];
        let value = project(State::Resolved(ResolvedSelection { items })).unwrap();
        assert_eq!(
            value,
            json!({
                "schemaVersion": 2,
                "status": "ok",
                "windowId": "0123456789abcdef0123456789abcdef",
                "tabId": "0123456789abcdef0123456789abcdef-18446744073709551615",
                "target": { "kind": "recent", "filter": null },
                "selection": {
                    "status": "resolved",
                    "items": [{ "kind": "file", "path": { "unitsLe": "QwA6AFwAANg=" } }]
                }
            })
        );
    }

    #[test]
    fn unavailable_has_no_items_and_bad_data_never_becomes_an_empty_selection() {
        let value = project(State::Unavailable(Reason::Pending.into())).unwrap();
        assert_eq!(
            value["selection"],
            json!({ "status": "unavailable", "reason": "pending" })
        );
        let items = vec![ContextItem::default()];
        assert_eq!(
            project(State::Resolved(ResolvedSelection { items })),
            Err(ContextError::Unavailable)
        );
        assert_eq!(
            project(State::Unavailable(999)),
            Err(ContextError::Unavailable)
        );
        assert_eq!(
            from_wire(
                TABS,
                Query::Tabs(Default::default()),
                ContextResult::default()
            ),
            Err(ContextError::Unavailable)
        );
    }
}
