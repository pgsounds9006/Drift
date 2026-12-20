//! Read-only MCP adapter for the running Drift installation.
mod json;

use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext,
    transport::stdio,
};

const CURRENT: &str = "drift://current";
const JSON: &str = "application/json";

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
        let resource = Resource::new(CURRENT, "Drift current context")
            .with_mime_type(JSON)
            .with_description("Committed location or query and selection in the last active Drift window. Only resolved selections identify items. An empty list means nothing is selected.");
        Ok(ListResourcesResult::with_all_items(vec![resource]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        if request.uri != CURRENT {
            return Err(ErrorData::resource_not_found(
                "Unknown Drift resource",
                None,
            ));
        }
        let value = drift_ipc::read_current()
            .await
            .and_then(json::context)
            .map_err(|reason| {
                ErrorData::internal_error(
                    "Unable to read Drift context",
                    Some(serde_json::json!({ "reason": reason.as_str_name() })),
                )
            })?;
        let item = ResourceContents::text(value.to_string(), CURRENT).with_mime_type(JSON);
        Ok(ReadResourceResult::new(vec![item]).into())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    Drift.serve(stdio()).await?.waiting().await?;
    Ok(())
}

#[tokio::test]
async fn codex_can_probe_tools_before_discovering_current() -> Result<(), Box<dyn std::error::Error>>
{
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
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0]["uri"], CURRENT);
    let other = request(
        &mut client,
        4,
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
