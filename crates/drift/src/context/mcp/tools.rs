//! Validate tool inputs off-thread. Apply one tab change, then wait for the
//! same result that the explorer accepts. No duplicate query or scan.
use super::{encode, invalid};
use crate::listing::analysis::{Interruption, Observation, Progress};
use crate::{explorer::Explorer, filesystem, listing::SnapshotId, search::SearchStart};
use drift_core::v1::{AnalysisTargets, ItemTarget, ReplaceAnalysis};
use drift_core::v1::{
    Collection, DirectoryEntry, McpCall, McpProgress, ReplaceCollection, SearchError, TabRef,
    event::Action, mcp_reply::Outcome,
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

pub(crate) enum Prepared {
    SetSearch(Option<TabRef>, String),
    Usage(Option<TabRef>, Vec<ItemTarget>),
    Collection(PreparedCollection),
}

pub(crate) struct PreparedCollection {
    target: Option<TabRef>,
    collection: Collection,
    rows: Vec<(PathBuf, Option<i64>, DirectoryEntry)>,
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
    if call.name == SET_SEARCH {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .filter(|q| q.chars().count() <= MAX_QUERY && !q.chars().any(char::is_control))
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(bad)?
            .to_owned();
        return Ok(Prepared::SetSearch(target, query));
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
            rows.push((path, None, record));
        }
    }
    let Some(title) = title else {
        return Ok(Prepared::Usage(target, items));
    };
    Ok(Prepared::Collection(PreparedCollection {
        target,
        collection: Collection { title, items },
        rows,
    }))
}

fn result(value: Value, error: bool) -> Outcome {
    Outcome::Tool(encode(
        json!({"isError":error,"content":[{"type":"text","text":value.to_string()}],"structuredContent":value}),
    ))
}

pub(crate) enum Operation {
    Ready(Outcome),
    Usage {
        tab_id: u64,
        request_id: u64,
        uri: String,
        count: usize,
        observation: Observation,
    },
    Search {
        tab_id: u64,
        query_id: u64,
        uri: String,
        query: String,
        first: async_channel::Receiver<crate::search::FirstPage>,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Search { tab_id: u64, query_id: u64 },
    Usage { tab_id: u64, request_id: u64 },
}

impl Target {
    pub(crate) fn cancel(self, view: &mut Explorer, cx: &mut Context<Explorer>) {
        match self {
            Self::Search { tab_id, query_id } => view.cancel_search(tab_id, query_id, cx),
            Self::Usage { tab_id, request_id } => view.cancel_analysis(tab_id, request_id, cx),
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
        match self {
            Self::Ready(_) => None,
            Self::Search {
                tab_id, query_id, ..
            } => Some(Target::Search {
                tab_id: *tab_id,
                query_id: *query_id,
            }),
            Self::Usage {
                tab_id, request_id, ..
            } => Some(Target::Usage {
                tab_id: *tab_id,
                request_id: *request_id,
            }),
        }
    }

    pub(crate) async fn finish(self) -> Outcome {
        match self {
            Self::Ready(outcome) => outcome,
            Self::Search {
                uri,
                query,
                query_id,
                first,
                ..
            } => {
                let page = first.recv().await.ok();
                let generation = page.as_ref().map_or(query_id, |p| p.query_id);
                let items = super::items::link(&uri, generation, 0);
                let execution = page.map(|page| {
                    page.result.map_err(|e| match e {
                        SearchError::Cancelled => "stopped",
                        _ => e.as_str_name(),
                    })
                });
                completed(json!({"id":uri,"query":query,"itemsUri":items}), execution)
            }
            Self::Usage {
                uri,
                count,
                request_id,
                observation,
                ..
            } => {
                let items = super::items::link(&uri, request_id, 0);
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
        let updates = match &self {
            Self::Ready(_) => {
                let _ = pipe.send_mcp(self.finish().await);
                return None;
            }
            Self::Usage {
                count, observation, ..
            } => Some((*count, observation.progress.clone())),
            Self::Search { .. } => None,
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
    ) -> Operation {
        match self {
            Self::Collection(c) => Operation::Ready(c.apply(view, w, cx)),
            Self::Usage(target, folders) => {
                let count = folders.len();
                let id = if let Some(target) = target {
                    if target.window_id != view.window_id
                        || view
                            .replace_analysis(
                                ReplaceAnalysis {
                                    tab_id: target.tab_id,
                                    folders,
                                },
                                cx,
                            )
                            .is_none()
                    {
                        return Operation::Ready(unavailable());
                    }
                    target.tab_id
                } else {
                    let previous = view.tabs.active_id();
                    view.dispatch(Action::OpenAnalysis(AnalysisTargets { folders }), w, cx);
                    if previous == view.tabs.active_id() {
                        return Operation::Ready(unavailable());
                    }
                    view.tabs.active_id()
                };
                let uri = TabRef {
                    window_id: view.window_id.clone(),
                    tab_id: id,
                }
                .uri();
                let Some(analysis) = view
                    .tabs
                    .listing_mut(id)
                    .and_then(|l| l.analysis_mut())
                    .filter(|a| a.running())
                else {
                    return Operation::Ready(unavailable());
                };
                Operation::Usage {
                    tab_id: id,
                    request_id: analysis.request_id(),
                    uri,
                    count,
                    observation: analysis.observe(),
                }
            }
            Self::SetSearch(target, query) => {
                if view.host.search.is_none() {
                    return Operation::Ready(failed("Search unavailable"));
                }
                let id = if let Some(target) = target {
                    if target.window_id != view.window_id
                        || view
                            .tabs
                            .state()
                            .tab(target.tab_id)
                            .and_then(|t| t.search())
                            .is_none()
                    {
                        return Operation::Ready(unavailable());
                    }
                    target.tab_id
                } else {
                    let previous = view.tabs.active_id();
                    view.dispatch(Action::OpenSearch(Default::default()), w, cx);
                    if previous == view.tabs.active_id() {
                        return Operation::Ready(unavailable());
                    }
                    view.tabs.active_id()
                };
                if let Some(field) = view.tabs.listing(id).and_then(|v| v.field.as_ref()) {
                    field
                        .input
                        .update(cx, |input, cx| input.set_value(query.clone(), w, cx));
                }
                view.start_search_in(id, SearchStart::Input(query.clone()), cx);
                view.remember_tabs(cx);
                let uri = TabRef {
                    window_id: view.window_id.clone(),
                    tab_id: id,
                }
                .uri();
                let (tab, listing) = view.tabs.pair_mut(id).expect("search tab");
                let session = tab.search().expect("search session");
                if session.query != query
                    || !matches!(
                        session.load,
                        Some(drift_core::v1::search_session::Load::Pending(_))
                    )
                {
                    return Operation::Ready(unavailable());
                }
                let first = listing
                    .source
                    .search_mut()
                    .expect("search listing")
                    .first_result(session.query_id);
                Operation::Search {
                    tab_id: id,
                    query_id: session.query_id,
                    uri,
                    query,
                    first,
                }
            }
        }
    }
}

impl PreparedCollection {
    pub(crate) fn apply(
        self,
        view: &mut Explorer,
        w: &mut Window,
        cx: &mut Context<Explorer>,
    ) -> Outcome {
        let id = if let Some(target) = self.target {
            if target.window_id != view.window_id
                || view
                    .tabs
                    .replace_collection(ReplaceCollection {
                        tab_id: target.tab_id,
                        collection: Some(self.collection),
                    })
                    .is_none()
            {
                return unavailable();
            }
            if view.tabs.active_id() == target.tab_id {
                view.retire_listing_inputs();
            }
            target.tab_id
        } else {
            let previous = view.tabs.active_id();
            view.dispatch(Action::OpenCollection(self.collection), w, cx);
            if previous == view.tabs.active_id() {
                return unavailable();
            }
            view.tabs.active_id()
        };
        let (tab, listing) = view.tabs.pair_mut(id).expect("applied collection");
        let session = tab.collection().expect("collection session");
        let collection = session.collection.as_ref().expect("validated collection");
        listing.scroll = Default::default();
        listing.set_details(SnapshotId::Query(session.generation), self.rows.into_iter());
        if listing.filter().is_some() {
            let rows = std::mem::take(&mut listing.rows);
            listing.set_rows(rows, id, cx);
        }
        let uri = TabRef {
            window_id: view.window_id.clone(),
            tab_id: id,
        }
        .uri();
        let value = json!({"id":uri,"status":"ready","itemsUri":super::items::link(&uri,session.generation,0),"title":collection.title,"count":collection.items.len()});
        cx.notify();
        result(value, false)
    }
}
