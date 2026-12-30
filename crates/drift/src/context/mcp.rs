//! The running explorer owns discovery, URI resolution and the public MCP payloads.
mod items;
mod json;
pub(crate) mod tools;

use super::Capture;
use drift_core::v1::{
    ContextError, NoContextReason, ReadTabContext, TabRef, mcp_reply::Outcome,
    mcp_request::Operation, read_resource::Query,
};
use serde_json::{Value, json};

const CURRENT: &str = "drift://current";
const JSON: &str = "application/json";

const TABS: &str = TabRef::COLLECTION;
const SETTINGS: &str = "drift://settings";
const APPEARANCE: &str = "drift://settings/appearance";
const INTERACTION: &str = "drift://settings/interaction";
const TAB_SETTINGS: &str = "drift://settings/tabs";
const SHORTCUTS: &str = "drift://settings/shortcuts";
const LOCATIONS: &str = "drift://locations";
const HISTORY: &str = "drift://history";
const ABOUT: &str = "drift://about";
const TAB_TEMPLATE: &str = TabRef::TEMPLATE;

const RESOURCES: &[(&str, &str, &str)] = &[
    (
        CURRENT,
        "Current view",
        "Read first. Follow uri for the active tab's location and selection. When page is present it identifies the settings or about page covering this tab.",
    ),
    (
        TABS,
        "Open tabs",
        "Display order and stable tab URIs in the last active Drift window.",
    ),
    (
        LOCATIONS,
        "Locations",
        "Flat sidebar items in display order, including drives, sync roots, sections, groups, registered folders and the Recycle Bin. Drives include usedBytes, freeBytes and totalBytes when known. A child references its section or group by parentId, even when collapsed. No filesystem enumeration.",
    ),
    (
        HISTORY,
        "History",
        "Recently visited folders in this window's history, most recent first.",
    ),
    (
        SETTINGS,
        "Settings",
        "General settings, interaction, appearance, tab preferences and keyboard shortcuts. Update addresses are omitted.",
    ),
    (
        INTERACTION,
        "Interaction",
        "Back and Forward buttons and file drag area. A null extra width uses the visible columns.",
    ),
    (
        APPEARANCE,
        "Appearance",
        "Theme, scale, backdrop and design settings.",
    ),
    (
        TAB_SETTINGS,
        "Tab preferences",
        "Visibility of tab numbers and close buttons.",
    ),
    (
        SHORTCUTS,
        "Keyboard Shortcuts",
        "Effective command bindings including user overrides.",
    ),
    (
        ABOUT,
        "About Drift",
        "Running Drift and MCP server versions.",
    ),
];

fn query(uri: &str) -> Option<Query> {
    Some(match uri {
        CURRENT => Query::Current(Default::default()),
        TABS => Query::Tabs(Default::default()),
        LOCATIONS => Query::Locations(Default::default()),
        HISTORY => Query::History(Default::default()),
        ABOUT => Query::About(Default::default()),
        SETTINGS | INTERACTION | APPEARANCE | TAB_SETTINGS | SHORTCUTS => {
            Query::Settings(Default::default())
        }
        _ => Query::Tab(ReadTabContext {
            tab: Some(TabRef::from_uri(uri)?),
        }),
    })
}

pub(crate) enum Pending {
    Read {
        uri: String,
        query: Query,
        snapshot: Box<Result<Capture, NoContextReason>>,
        bridge_version: String,
    },
    Items(String, Box<items::Page>),
    Other(Operation),
}

/// Only take a UI snapshot for a recognized resource. Resolve selected rows
/// and serialize all MCP responses back on the worker.
pub(crate) fn prepare(
    operation: Operation,
    bridge_version: String,
    view: Option<&crate::explorer::Explorer>,
) -> Pending {
    if let Operation::ReadResource(uri) = &operation
        && let Some(page) = view.and_then(|v| items::capture(v, uri))
    {
        return Pending::Items(uri.clone(), Box::new(page));
    }
    if let Operation::ReadResource(uri) = &operation
        && let Some(query) = query(uri)
    {
        return Pending::Read {
            uri: uri.clone(),
            snapshot: Box::new(
                view.ok_or(NoContextReason::UnsupportedView)
                    .and_then(|v| v.capture(&v.window_id, Some(query.clone()))),
            ),
            query,
            bridge_version,
        };
    }
    Pending::Other(operation)
}

fn encode(value: Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

fn unknown() -> Outcome {
    Outcome::Error(encode(json!({
        "code": -32002, "message": "Unknown or closed Drift resource"
    })))
}

fn invalid(message: &str) -> Outcome {
    Outcome::Error(encode(json!({"code": -32602, "message": message})))
}

impl Pending {
    pub(crate) fn finish(self) -> Outcome {
        match self {
            Self::Read {
                uri,
                query,
                snapshot,
                bridge_version,
            } => read(&uri, &query, *snapshot, &bridge_version),
            Self::Items(uri, page) => resource(&uri, &page.finish()),
            Self::Other(operation) => dispatch(operation),
        }
    }
}

fn read(
    uri: &str,
    query: &Query,
    snapshot: Result<Capture, NoContextReason>,
    bridge_version: &str,
) -> Outcome {
    let result = super::finish(snapshot)
        .for_query(query)
        .and_then(|result| json::project(uri, result, bridge_version));
    match result {
        Ok(mut value) => {
            let reply = resource(uri, &value);
            // MCP embeds JSON as text, so escaped paths can exceed the pipe
            // limit even when the original ResolvedSelection fits.
            if !drift_ipc::mcp_reply_fits(&reply)
                && let Some(selection) = value.get_mut("selection")
            {
                *selection =
                    json::selection(super::State::Unavailable(super::Reason::TooLarge.into()))
                        .expect("known selection reason");
                return resource(uri, &value);
            }
            reply
        }
        Err(ContextError::WindowNotFound | ContextError::TabNotFound) => unknown(),
        Err(reason) => Outcome::Error(encode(json!({
            "code": -32603, "message": "Unable to read Drift resource",
            "data": {"reason":reason.as_str_name()}
        }))),
    }
}

fn resource(uri: &str, value: &Value) -> Outcome {
    Outcome::Resource(encode(json!({
        "contents": [{"uri":uri, "mimeType":JSON, "text":value.to_string()}]
    })))
}

fn dispatch(operation: Operation) -> Outcome {
    match operation {
        Operation::ReadResource(_) => unknown(),
        Operation::CallTool(_) => invalid("Unknown Drift tool"),
        Operation::ListResources(page)
        | Operation::ListTemplates(page)
        | Operation::ListTools(page)
            if page.cursor.is_some() =>
        {
            invalid("Unknown Drift cursor")
        }
        Operation::ListTools(_) => Outcome::Tools(encode(json!({"tools":tools::definitions()}))),
        Operation::ListResources(_) => {
            let resources = RESOURCES.iter().map(|(uri, name, description)| {
                json!({"uri":uri, "name":name, "description":description, "mimeType":JSON})
            }).collect::<Vec<_>>();
            Outcome::Resources(encode(json!({"resources": resources})))
        }
        Operation::ListTemplates(_) => Outcome::Templates(encode(json!({
            "resourceTemplates":[{
                "uriTemplate":TAB_TEMPLATE, "name":"Tab details", "mimeType":JSON,
                "description":"Use the exact URI from current or tabs. Returns the committed target with available drive space for drive roots. Resolved selections include displayed metadata such as modifiedAtMs and sizeBytes. Check sizePartial and changedSinceMeasurement for folders. No tab activation or new scan."
            },{
                "uriTemplate":"drift://tabs/{id}/items","name":"Tab items","mimeType":JSON,
                "description":"Read folder, search or collection items with available displayed metadata, or usage analysis target summaries. Check sizePartial, sizeObservedAtMs and changedSinceMeasurement for folder sizes. Follow the exact itemsUri and nextUri."
            }]
        }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{Selection, Snapshot};
    use drift_core::v1::{
        ContextItem, FolderContext, ItemKind, ResolvedSelection, context_target::Kind,
        path_value::Representation,
    };

    #[test]
    fn escaped_paths_can_exceed_the_reply_limit_without_losing_tab_details() {
        let tab = TabRef {
            window_id: "0123456789abcdef0123456789abcdef".into(),
            tab_id: 2,
        };
        let uri = tab.uri();
        let query = Query::Tab(ReadTabContext {
            tab: Some(tab.clone()),
        });
        for depth in [310, 324] {
            let parent = format!("C:\\{}", "aa\\".repeat(depth));
            let items = (0..ResolvedSelection::MAX_ITEMS)
                .map(|i| {
                    let name = format!("{i:04}.txt");
                    ContextItem {
                        kind: ItemKind::File.into(),
                        path: Some(Representation::Text(format!("{parent}{name}")).into()),
                        name: Some(name),
                        modified_at_ms: Some(1_700_000_000_000),
                        size_bytes: Some(123),
                        ..Default::default()
                    }
                })
                .collect();
            let selection = ResolvedSelection { items };
            selection.check().unwrap();
            let capture = Capture::Detail(Snapshot {
                tab: tab.clone(),
                target: Kind::Folder(FolderContext {
                    path: Some(Representation::Text(parent.clone()).into()),
                    ..Default::default()
                }),
                selection: Ok(Selection::Items(selection.items)),
                revision: 1,
            });
            let reply = read(&uri, &query, Ok(capture), "test");
            assert!(drift_ipc::mcp_reply_fits(&reply));
            let Outcome::Resource(bytes) = reply else {
                panic!()
            };
            let envelope: Value = serde_json::from_slice(&bytes).unwrap();
            let detail: Value =
                serde_json::from_str(envelope["contents"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(detail["tabId"], tab.key());
            assert_eq!(detail["target"]["path"]["text"], parent);
            assert_eq!(detail["itemsUri"], format!("{uri}/items"));
            if depth == 310 {
                assert_eq!(
                    detail["selection"]["items"].as_array().unwrap().len(),
                    ResolvedSelection::MAX_ITEMS
                );
            } else {
                assert_eq!(
                    detail["selection"],
                    json!({"status":"unavailable","reason":"too_large"})
                );
            }
        }
    }
}
