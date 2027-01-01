//! Validate tool inputs off-thread. Apply one tab change, then wait for the
//! same result that the explorer accepts. No duplicate query or scan.
use super::{encode, invalid};
use crate::listing::analysis::{Interruption, Progress};
use crate::{
    explorer::{Explorer, TabExecution},
    filesystem,
};
use drift_core::v1::{
    AnalysisTargets, Collection, McpCall, McpProgress, SearchError, SetTab, TabRef, TabRun,
    mcp_reply::Outcome,
    set_tab::{Content, Listing},
};
use gpui_kit::{Context, Window};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Component, PathBuf, Prefix},
    time::Duration,
};

const COLLECTION: &str = "set_collection";
const USAGE: &str = "set_usage_analysis";
const SET_SEARCH: &str = "set_search";
const MAX_QUERY: usize = 4096;

pub(super) fn definitions() -> Value {
    let query = json!({"type":"string","minLength":1,"maxLength":MAX_QUERY});
    let id = json!({"type":"string","description":"Exact tab URI returned by this tool in this window. Omit to create."});
    json!([{
        "name":SET_SEARCH, "description":"Open a new Drift search tab or replace an existing search query by id without activating it. Waits for the first page, then returns id, query, status, total and itemsUri. Read itemsUri only for matches. Reuse the returned id for follow-up queries.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["query"],"properties":{"query":query,"id":id}}
    },{
        "name":USAGE,
        "description":"Analyze disk usage of one or more existing folders in a Drift tab. May scan entire subtrees. Omit id to create or pass the exact analysis tab URI to replace its targets in place. Waits for completion and returns id, status, count, total and itemsUri. Read itemsUri for per-folder measurements.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["paths"],"properties":{
            "id":id, "paths":{"type":"array","minItems":1,"maxItems":Collection::MAX_ITEMS,"uniqueItems":true,
            "items":{"type":"string","minLength":1},"description":"Absolute Windows drive paths of folders only."}
        }}
    },{
        "name": COLLECTION,
        "description": "Show existing local files and folders together in Drift for review. Returns id, title, count and itemsUri. Omit id to open a temporary collection. Pass its exact returned tab URI as id to replace the entire title and list without activating it. Does not modify files.",
        "inputSchema": {
            "type":"object", "additionalProperties":false, "required":["title","paths"],
            "properties":{
                "id":id,
                "title":{"type":"string","minLength":1,"maxLength":Collection::MAX_TITLE},
                "paths":{"type":"array","minItems":1,"maxItems":Collection::MAX_ITEMS,"uniqueItems":true,
                    "items":{"type":"string","minLength":1},"description":"Absolute Windows drive paths in display order, without duplicates."}
            }
        }
    }])
}

fn failed(message: &str) -> Outcome {
    Outcome::Tool(encode(
        json!({"isError":true,"content":[{"type":"text","text":message}]}),
    ))
}

pub(crate) fn unavailable() -> Outcome {
    failed(
        "The Drift window or requested tab is unavailable or has the wrong type. Read drift://tabs again.",
    )
}

pub(crate) fn validation_timeout() -> Outcome {
    failed("Drift could not validate the input in time. No tab was changed.")
}

pub(crate) fn busy() -> Outcome {
    failed("Too many Drift tools are running. No tab was changed.")
}

pub(crate) struct Prepared {
    window: Option<String>,
    request: SetTab,
}

pub(crate) fn prepare(call: McpCall) -> Result<Prepared, Outcome> {
    let keys: &[&str] = match call.name.as_str() {
        SET_SEARCH => &["query", "id"],
        USAGE => &["paths", "id"],
        COLLECTION => &["title", "paths", "id"],
        _ => return Err(invalid("Unknown Drift tool")),
    };
    let bad = || invalid("Invalid Drift tool arguments");
    let args: Value = serde_json::from_slice(call.arguments_json.as_deref().ok_or_else(bad)?)
        .map_err(|_| bad())?;
    let args = args.as_object().ok_or_else(bad)?;
    if args.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(bad());
    }
    let target = args
        .get("id")
        .map(|v| v.as_str().and_then(TabRef::from_uri).ok_or_else(bad))
        .transpose()?;
    let prepared = |content| Prepared {
        request: SetTab {
            tab_id: target.as_ref().map(|tab| tab.tab_id),
            content: Some(content),
        },
        window: target.map(|tab| tab.window_id),
    };
    if call.name == SET_SEARCH {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .filter(|q| q.chars().count() <= MAX_QUERY && !q.chars().any(char::is_control))
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(bad)?
            .to_owned();
        return Ok(prepared(Content::Query(query)));
    }
    let title = if call.name == COLLECTION {
        let title = args.get("title").and_then(Value::as_str).ok_or_else(bad)?;
        if title.trim().is_empty()
            || title.chars().count() > Collection::MAX_TITLE
            || title.chars().any(char::is_control)
        {
            return Err(bad());
        }
        Some(title.trim().to_owned())
    } else {
        None
    };
    let paths = args
        .get("paths")
        .and_then(Value::as_array)
        .filter(|p| (1..=Collection::MAX_ITEMS).contains(&p.len()))
        .ok_or_else(bad)?;
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut items = Vec::with_capacity(paths.len());
    for (i, value) in paths.iter().enumerate() {
        let raw = value.as_str().ok_or_else(bad)?;
        let path = PathBuf::from(raw);
        if !path.is_absolute()
            || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || path.components().any(|c| matches!(c, Component::ParentDir))
            || raw[2..].contains([':', '\0'])
            || !seen.insert(path.clone())
        {
            return Err(invalid(
                "Use unique absolute drive paths without parent traversal or alternate streams",
            ));
        }
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| {
            failed(&format!(
                "Cannot read metadata for paths[{i}]. No tab was changed."
            ))
        })?;
        let directory = crate::platform::entry_metadata(&metadata).directory;
        if call.name == USAGE && !directory {
            return Err(invalid("Usage analysis accepts folders only"));
        }
        items.push(filesystem::item_target(&path, directory));
        if title.is_some() {
            let record = filesystem::record_name(
                path.file_name().unwrap_or(path.as_os_str()),
                Some(metadata),
            );
            rows.push(record);
        }
    }
    let Some(title) = title else {
        return Ok(prepared(Content::Analysis(AnalysisTargets {
            folders: items,
        })));
    };
    Ok(prepared(Content::Listing(Listing {
        collection: Some(Collection { title, items }),
        entries: rows,
    })))
}

fn result(value: Value, error: bool) -> Outcome {
    Outcome::Tool(encode(
        json!({"isError":error,"content":[{"type":"text","text":value.to_string()}],"structuredContent":value}),
    ))
}

pub(crate) struct Operation {
    pub uri: String,
    pub execution: TabExecution,
}

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Search(TabRun),
    Analysis(TabRun),
}

impl Target {
    pub(crate) fn cancel(self, view: &mut Explorer, cx: &mut Context<Explorer>) {
        match self {
            Self::Search(run) => view.cancel_search(run.tab_id, run.generation, cx),
            Self::Analysis(run) => view.cancel_analysis(run.tab_id, run.generation, cx),
        }
    }
}

fn completed(mut response: Value, execution: Option<Result<usize, &'static str>>) -> Outcome {
    let status = match execution {
        Some(Ok(total)) => {
            response["total"] = json!(total);
            "ready"
        }
        Some(Err(reason)) => {
            response["error"] = json!(reason);
            if reason == "stopped" {
                "stopped"
            } else {
                "failed"
            }
        }
        None => "superseded",
    };
    response["status"] = json!(status);
    result(response, status != "ready")
}

impl Operation {
    pub(crate) fn target(&self) -> Option<Target> {
        match &self.execution {
            TabExecution::Search { run, .. } => Some(Target::Search(*run)),
            TabExecution::Analysis { run, .. } => Some(Target::Analysis(*run)),
            TabExecution::Collection { .. } => None,
        }
    }

    pub(crate) async fn finish(self) -> Outcome {
        let Self { uri, execution } = self;
        match execution {
            TabExecution::Collection { run, title, count } => result(
                json!({
                    "id":uri, "status":"ready", "itemsUri":super::items::link(&uri, run.generation, 0),
                    "title":title, "count":count
                }),
                false,
            ),
            TabExecution::Search { run, query, first } => {
                let page = first.recv().await.ok();
                // An index refresh can advance the accepted page's generation.
                // Cancellation still belongs to the original run.
                let generation = page.as_ref().map_or(run.generation, |p| p.query_id);
                let items = super::items::link(&uri, generation, 0);
                let execution = page.map(|page| {
                    page.result.map_err(|e| match e {
                        SearchError::Cancelled => "stopped",
                        _ => e.as_str_name(),
                    })
                });
                completed(json!({"id":uri,"query":query,"itemsUri":items}), execution)
            }
            TabExecution::Analysis {
                run,
                count,
                observation,
            } => {
                let items = super::items::link(&uri, run.generation, 0);
                let execution = observation.completion.recv().await.ok().map(|result| {
                    result.map_err(|e| match e {
                        Interruption::Failed => "analysis_failed",
                        Interruption::Stopped => "stopped",
                    })
                });
                completed(json!({"id":uri,"count":count,"itemsUri":items}), execution)
            }
        }
    }

    /// Run on the worker. Completion wakes immediately, independent of the
    /// rate limit on progress messages and disconnect checks.
    pub(crate) async fn respond(self, mut pipe: drift_ipc::Reply) -> Option<Target> {
        let updates = match &self.execution {
            TabExecution::Collection { .. } => {
                let _ = pipe.send_mcp(self.finish().await);
                return None;
            }
            TabExecution::Analysis {
                count, observation, ..
            } => Some((*count, observation.progress.clone())),
            TabExecution::Search { .. } => None,
        };
        let target = self.target();
        let reply = smol::future::or(async { Some(self.finish().await) }, async {
            watch(&mut pipe, updates).await;
            None
        })
        .await;
        if let Some(reply) = reply {
            let _ = pipe.send_mcp(reply);
            None
        } else {
            target
        }
    }
}

// Only the local pipe is checked while idle. Never re-read the tab or repeat
// its query to manufacture progress. Unknown work totals stay unknown.
async fn watch(
    pipe: &mut drift_ipc::Reply,
    updates: Option<(usize, async_channel::Receiver<Progress>)>,
) {
    let message = if updates.is_some() {
        "Analyzing folders"
    } else {
        "Searching"
    };
    if pipe
        .progress(McpProgress {
            progress: 0,
            message: message.into(),
        })
        .is_err()
    {
        return;
    }
    let mut reported = 0;
    loop {
        smol::Timer::after(Duration::from_millis(250)).await;
        if !pipe.connected() {
            return;
        }
        let Some((count, updates)) = &updates else {
            continue;
        };
        let Ok(current) = updates.try_recv() else {
            continue;
        };
        if current.work <= reported || current.work >= 1 << 53 {
            continue;
        }
        reported = current.work;
        let message = if current.completed == *count {
            format!("All {count} folders measured, preparing results")
        } else {
            format!(
                "{} of {count} folders complete, {} entries visited in this folder",
                current.completed, current.visited
            )
        };
        if pipe
            .progress(McpProgress {
                progress: reported,
                message,
            })
            .is_err()
        {
            return;
        }
    }
}

impl Prepared {
    pub(crate) fn apply(
        self,
        view: &mut Explorer,
        w: &mut Window,
        cx: &mut Context<Explorer>,
    ) -> Result<Operation, Outcome> {
        if self.window.is_some_and(|window| window != view.window_id) {
            return Err(unavailable());
        }
        let execution = view
            .set_tab(self.request, w, cx)
            .map_err(|reason| match reason {
                drift_core::v1::Outcome::SearchUnavailable => failed("Search unavailable"),
                _ => unavailable(),
            })?;
        let uri = TabRef {
            window_id: view.window_id.clone(),
            tab_id: execution.run().tab_id,
        }
        .uri();
        Ok(Operation { uri, execution })
    }
}
