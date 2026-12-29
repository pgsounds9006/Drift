//! stdio bridge. A fresh authenticated exchange selects the window for each
//! operation. The bridge never caches a definition or replays a failed call.
use drift_context::v1::{
    ContextError, McpCall, McpPage, McpProgress, NoContextReason, mcp_reply::Outcome,
    mcp_request::Operation,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::*,
    service::{NotificationContext, RequestContext, SubscriptionContext},
    transport::stdio,
};
use serde::de::DeserializeOwned;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

const VERSION: &str = env!("CARGO_PKG_VERSION");

type Reply<C> = Result<Option<(C, Outcome)>, ContextError>;

#[derive(Clone)]
struct Progress {
    peer: rmcp::service::Peer<RoleServer>,
    token: ProgressToken,
}

impl Progress {
    async fn report(&self, update: McpProgress) {
        let params = ProgressNotificationParam::new(self.token.clone(), update.progress as f64)
            .with_message(update.message);
        let _ = self.peer.notify_progress(params).await;
    }
}

trait Application: Clone + Send + Sync + 'static {
    type Catalog: Eq + Copy + Send + Sync;
    fn catalog(&self) -> Option<Self::Catalog>;
    fn exchange(
        &self,
        op: Operation,
        progress: Option<Progress>,
    ) -> impl Future<Output = Reply<Self::Catalog>> + Send;
}

#[derive(Clone)]
struct Windows;

impl Application for Windows {
    type Catalog = drift_ipc::Catalog;

    fn catalog(&self) -> Option<Self::Catalog> {
        drift_ipc::catalog()
    }

    async fn exchange(&self, op: Operation, progress: Option<Progress>) -> Reply<Self::Catalog> {
        drift_ipc::exchange(op, VERSION, |update| {
            let progress = progress.clone();
            async move {
                if let Some(progress) = progress {
                    progress.report(update).await;
                }
            }
        })
        .await
    }
}

struct Bridge<A: Application> {
    app: A,
    changes: Arc<watch::Sender<Option<A::Catalog>>>,
    initialized: AtomicBool,
}

fn observe<C: Eq>(changes: &watch::Sender<Option<C>>, catalog: Option<C>) {
    changes.send_if_modified(|previous| {
        if *previous == catalog {
            return false;
        }
        *previous = catalog;
        true
    });
}

impl<A: Application> Bridge<A> {
    fn new(app: A) -> Self {
        let (changes, _) = watch::channel(app.catalog());
        let changes = Arc::new(changes);
        let weak = Arc::downgrade(&changes);
        let source = app.clone();
        // Only compare public window markers. Idle monitoring neither hashes
        // executables nor opens a pipe nor reads user data.
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(sender) = weak.upgrade() else { break };
                if sender.receiver_count() == 0 {
                    continue;
                }
                observe(&sender, source.catalog());
            }
        });
        Self {
            app,
            changes,
            initialized: AtomicBool::new(false),
        }
    }

    async fn request(&self, op: Operation) -> Result<Option<Outcome>, ErrorData> {
        self.request_with_progress(op, None).await
    }

    async fn request_with_progress(
        &self,
        op: Operation,
        progress: Option<Progress>,
    ) -> Result<Option<Outcome>, ErrorData> {
        let listing = matches!(
            op,
            Operation::ListTools(_) | Operation::ListResources(_) | Operation::ListTemplates(_)
        );
        let reply = match self.app.exchange(op, progress).await {
            Ok(reply) => reply,
            // An old installation cannot provide a catalog. Keep clients that
            // probe tools/list at startup connected through a staged upgrade.
            Err(ContextError::UpgradeRequired | ContextError::WindowNotFound) if listing => None,
            Err(ContextError::RequestTooLarge) => {
                return Err(ErrorData::invalid_params(
                    "The request exceeds the Drift IPC size limit",
                    None,
                ));
            }
            Err(reason) => {
                let message = match reason {
                    ContextError::UpgradeRequired => "Update Drift to use this bridge",
                    ContextError::WindowNotFound => "The active Drift window changed",
                    ContextError::AccessDenied => "Drift verification failed",
                    ContextError::TimedOut => "Drift did not respond in time",
                    _ => "Drift is unavailable",
                };
                return Err(ErrorData::internal_error(
                    message,
                    Some(serde_json::json!({"reason":reason.as_str_name()})),
                ));
            }
        };
        if listing {
            // A list obtained from B between two observations of A must
            // still be invalidated, even if A → B → A took under a second.
            observe(&self.changes, reply.as_ref().map(|(catalog, _)| *catalog));
        }
        match reply {
            Some((_, Outcome::Error(bytes))) => Err(decode(&bytes)?),
            Some((_, outcome)) => Ok(Some(outcome)),
            None => Ok(None),
        }
    }
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ErrorData> {
    serde_json::from_slice(bytes).map_err(|_| invalid_reply())
}

fn invalid_reply() -> ErrorData {
    ErrorData::internal_error("Invalid Drift reply", None)
}

fn page(params: Option<PaginatedRequestParams>) -> McpPage {
    McpPage {
        cursor: params.and_then(|p| p.cursor),
    }
}

impl<A: Application> ServerHandler for Bridge<A> {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_resources()
            .enable_resources_list_changed()
            .enable_tools()
            .enable_tool_list_changed()
            .build();
        ServerConfig::new(capabilities).with_server_info(Implementation::new("drift-mcp", VERSION))
    }

    async fn list_tools(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        match self.request(Operation::ListTools(page(params))).await? {
            Some(Outcome::Tools(bytes)) => decode(&bytes),
            None => Ok(ListToolsResult::default()),
            _ => Err(invalid_reply()),
        }
    }

    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if params.input_responses.is_some() || params.request_state.is_some() {
            return Err(ErrorData::invalid_params(
                "Unexpected tool continuation",
                None,
            ));
        }
        let arguments_json = params
            .arguments
            .map(|a| serde_json::to_vec(&a))
            .transpose()
            .map_err(|_| ErrorData::invalid_params("Invalid tool arguments", None))?;
        let call = McpCall {
            name: params.name.into_owned(),
            arguments_json,
        };
        let progress = context.meta.get_progress_token().map(|token| Progress {
            peer: context.peer,
            token,
        });
        // rmcp suppresses replies for cancelled request IDs. Stop the exchange
        // too, so the app can release exactly this call's work.
        let reply = tokio::select! {
            biased;
            _ = context.ct.cancelled() => return Err(ErrorData::internal_error("Request cancelled", None)),
            result = self.request_with_progress(Operation::CallTool(call), progress) => result?,
        };
        match reply {
            Some(Outcome::Tool(bytes)) => Ok(decode::<CallToolResult>(&bytes)?.into()),
            None => Err(ErrorData::invalid_params("No Drift window is open", None)),
            _ => Err(invalid_reply()),
        }
    }

    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        match self.request(Operation::ListResources(page(params))).await? {
            Some(Outcome::Resources(bytes)) => decode(&bytes),
            None => Ok(ListResourcesResult::default()),
            _ => Err(invalid_reply()),
        }
    }

    async fn list_resource_templates(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        match self.request(Operation::ListTemplates(page(params))).await? {
            Some(Outcome::Templates(bytes)) => decode(&bytes),
            None => Ok(ListResourceTemplatesResult::default()),
            _ => Err(invalid_reply()),
        }
    }

    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        if params.input_responses.is_some() || params.request_state.is_some() {
            return Err(ErrorData::invalid_params(
                "Unexpected resource continuation",
                None,
            ));
        }
        let uri = params.uri;
        match self.request(Operation::ReadResource(uri.clone())).await? {
            Some(Outcome::Resource(bytes)) => {
                let result: ReadResourceResult = decode(&bytes)?;
                match result.contents.as_slice() {
                    [
                        ResourceContents::TextResourceContents { uri: actual, .. }
                        | ResourceContents::BlobResourceContents { uri: actual, .. },
                    ] if actual == &uri => Ok(result.into()),
                    _ => Err(invalid_reply()),
                }
            }
            None => {
                let missing = ResourceContents::text(NoContextReason::NO_WINDOW_JSON, uri)
                    .with_mime_type("application/json");
                Ok(ReadResourceResult::new(vec![missing]).into())
            }
            _ => Err(invalid_reply()),
        }
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        let peer = context.peer;
        if !peer
            .peer_info()
            .is_some_and(|p| p.protocol_version.has_initialize())
            || self.initialized.swap(true, Ordering::Relaxed)
        {
            return;
        }
        let mut changes = self.changes.subscribe();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                if peer.notify_tool_list_changed().await.is_err()
                    || peer.notify_resource_list_changed().await.is_err()
                {
                    break;
                }
            }
        });
    }

    // Newer peers opt in per category. rmcp scopes each notification to
    // the accepted subscription, including its request ID.
    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(requested.supported_by(&self.get_info().capabilities))
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let mut changes = self.changes.subscribe();
        loop {
            tokio::select! {
                _ = context.cancelled() => break,
                update = changes.changed() => if update.is_err() { break; }
            }
            if context.accepted().tools_list_changed == Some(true)
                && context.sink().notify_tool_list_changed().await.is_err()
            {
                break;
            }
            if context.accepted().resources_list_changed == Some(true)
                && context.sink().notify_resource_list_changed().await.is_err()
            {
                break;
            }
        }
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    Bridge::new(Windows).serve(stdio()).await?.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
