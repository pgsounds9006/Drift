//! Read-only MCP adapter for the running Drift installation.
mod json;

use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext,
    transport::stdio,
};

use drift_context::v1::{ContextError, ReadTabContext, TabRef, read_resource::Query};

const CURRENT: &str = "drift://current";
const JSON: &str = "application/json";

const TABS: &str = "drift://tabs";
const SETTINGS: &str = "drift://settings";
const APPEARANCE: &str = "drift://settings/appearance";
const TAB_SETTINGS: &str = "drift://settings/tabs";
const SHORTCUTS: &str = "drift://settings/shortcuts";
const LOCATIONS: &str = "drift://locations";
const HISTORY: &str = "drift://history";
const ABOUT: &str = "drift://about";
const TAB_TEMPLATE: &str = "drift://tabs/{id}";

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
        "Folders saved in the Drift sidebar, in display order.",
    ),
    (
        HISTORY,
        "History",
        "Recently visited folders in this window's history, most recent first.",
    ),
    (
        SETTINGS,
        "Settings",
        "General settings, appearance, tab preferences and keyboard shortcuts. Update addresses are omitted.",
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
        "Keyboard shortcuts",
        "Effective command bindings including user overrides.",
    ),
    (
        ABOUT,
        "About Drift",
        "Running Drift and MCP server versions.",
    ),
];

fn tab_id(window: &str, id: u64) -> String {
    format!("{window}-{id}")
}

fn valid_window(window: &str) -> bool {
    window.len() == 32
        && window
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn query(uri: &str) -> Option<Query> {
    Some(match uri {
        CURRENT => Query::Current(Default::default()),
        TABS => Query::Tabs(Default::default()),
        LOCATIONS => Query::Locations(Default::default()),
        HISTORY => Query::History(Default::default()),
        ABOUT => Query::About(Default::default()),
        SETTINGS | APPEARANCE | TAB_SETTINGS | SHORTCUTS => Query::Settings(Default::default()),
        _ => {
            let (window, digits) = uri.strip_prefix("drift://tabs/")?.split_once('-')?;
            if !valid_window(window)
                || !digits
                    .as_bytes()
                    .first()
                    .is_some_and(|d| matches!(d, b'1'..=b'9'))
                || digits.len() > 20
            {
                return None;
            }
            Query::Tab(ReadTabContext {
                tab: Some(TabRef {
                    window_id: window.to_owned(),
                    tab_id: digits.parse().ok()?,
                }),
            })
        }
    })
}

struct Drift;

impl ServerHandler for Drift {
    fn get_info(&self) -> ServerConfig {
        // Codex probes tools/list at startup. rmcp returns an empty list when
        // tools are enabled but no handlers are registered.
        let capabilities = ServerCapabilities::builder()
            .enable_resources()
            .enable_tools()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("drift-mcp", env!("CARGO_PKG_VERSION")))
    }

    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let list = RESOURCES
            .iter()
            .map(|&(uri, name, description)| {
                Resource::new(uri, name)
                    .with_mime_type(JSON)
                    .with_description(description)
            })
            .collect();
        Ok(ListResourcesResult::with_all_items(list))
    }

    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new(TAB_TEMPLATE, "Tab details")
                .with_mime_type(JSON)
                .with_description("Use the exact URI from current or tabs. Returns the committed target and selection without activating the tab. Only resolved selections identify items."),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri;
        let unknown = || ErrorData::resource_not_found("Unknown or closed Drift resource", None);
        let read = query(&uri).ok_or_else(unknown)?;
        let value = drift_ipc::read_resource(read.clone())
            .await
            .and_then(|result| json::project(&uri, read, result))
            .map_err(|reason| match reason {
                ContextError::WindowNotFound | ContextError::TabNotFound => unknown(),
                _ => ErrorData::internal_error(
                    "Unable to read Drift resource",
                    Some(serde_json::json!({ "reason": reason.as_str_name() })),
                ),
            })?;
        let item = ResourceContents::text(value.to_string(), uri).with_mime_type(JSON);
        Ok(ReadResourceResult::new(vec![item]).into())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    Drift.serve(stdio()).await?.waiting().await?;
    Ok(())
}

#[tokio::test]
async fn codex_can_discover_static_resources_and_the_tab_template()
-> Result<(), Box<dyn std::error::Error>> {
    use serde_json::{Value, json};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio::time::timeout;

    async fn request(
        client: &mut BufReader<DuplexStream>,
        id: u32,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let message = json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params});
        client.write_all(format!("{message}\n").as_bytes()).await?;
        let mut line = String::new();
        timeout(Duration::from_secs(2), client.read_line(&mut line)).await??;
        let response: Value = serde_json::from_str(&line)?;
        assert_eq!(response["id"], id);
        Ok(response)
    }

    let (server, client) = tokio::io::duplex(4096);
    let task = tokio::spawn(async move { Drift.serve(server).await.unwrap().waiting().await });
    let mut client = BufReader::new(client);
    let init = json!({
        "protocolVersion":"2025-11-25",
        "clientInfo":{"name":"test","version":"1"},
        "capabilities":{}
    });
    let info = request(&mut client, 1, "initialize", init).await?;
    assert_eq!(
        info["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    client
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await?;
    let tools = request(&mut client, 2, "tools/list", json!({})).await?;
    assert_eq!(tools["result"]["tools"], json!([]));
    let list = request(&mut client, 3, "resources/list", json!({})).await?;
    let resources = list["result"]["resources"].as_array().unwrap();
    assert_eq!(resources.len(), RESOURCES.len());
    for resource in resources {
        assert!(query(resource["uri"].as_str().unwrap()).is_some());
    }
    let templates = request(&mut client, 4, "resources/templates/list", json!({})).await?;
    assert_eq!(
        templates["result"]["resourceTemplates"][0]["uriTemplate"],
        TAB_TEMPLATE
    );
    let other = request(
        &mut client,
        5,
        "resources/read",
        json!({"uri":"drift://current?tabId=2"}),
    )
    .await?;
    assert_eq!(other["error"]["code"], ErrorCode::RESOURCE_NOT_FOUND.0);
    assert!(other.get("result").is_none());
    drop(client);
    task.await??;
    Ok(())
}
