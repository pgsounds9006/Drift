//! A page is bound to a tab and its committed listing generation. Cached
//! results are read in place. Missing search pages never move the viewport.
use super::json::{SCHEMA, item};
use crate::{
    context::{Columns, detail_item},
    explorer::Explorer,
    filesystem,
    search::{Job, PAGE, Provider},
};
use drift_core::v1::{ContextItem, SearchRequest, TabRef, navigation_session::Load};
use serde_json::{Value, json};
use std::time::Duration;

pub(super) fn link(uri: &str, generation: u64, offset: usize) -> String {
    format!("{uri}/items?generation={generation}&offset={offset}")
}

pub(crate) struct Page {
    data: Value,
    items: Vec<ContextItem>,
    fetch: Option<(async_channel::Sender<Job>, SearchRequest)>,
}

pub(super) fn capture(view: &Explorer, uri: &str) -> Option<Page> {
    let (base, params) = uri.split_once("/items")?;
    let reference = TabRef::from_uri(base)?;
    if reference.window_id != view.window_id {
        return None;
    }
    let tab = view.tabs.state().tab(reference.tab_id)?;
    let list = view.tabs.listing(reference.tab_id)?;
    let generation = if let Some(analysis) = list.analysis() {
        analysis.request_id()
    } else {
        tab.search()
            .map_or(list.displayed.sequence(), |s| s.query_id)
    };
    let mut page = Page {
        data: json!({"schemaVersion":SCHEMA,"id":base,"status":"pending"}),
        items: Vec::new(),
        fetch: None,
    };
    let offset = if params.is_empty() {
        0
    } else {
        let (g, n) = params
            .strip_prefix("?generation=")?
            .split_once("&offset=")?;
        let offset = n.parse::<u32>().ok()? as usize;
        let expected = g.parse::<u64>().ok()?;
        if link(base, expected, offset) != uri || !offset.is_multiple_of(PAGE) {
            return None;
        }
        if expected != generation {
            page.data["status"] = json!("stale");
            return Some(page);
        }
        offset
    };
    if let Some(analysis) = list.analysis() {
        return usage_page(page, base, offset, tab.analysis()?, analysis);
    }
    let total = if let Some(s) = tab.search() {
        page.data["query"] = json!(s.query);
        if let Some(error) = s.error() {
            page.data["status"] = json!("failed");
            page.data["error"] = json!(error.as_str_name());
            return Some(page);
        }
        if s.query.is_empty() {
            0
        } else {
            let Some(total) = list
                .search()?
                .total()
                .filter(|_| list.displayed.sequence() == generation)
            else {
                return Some(page);
            };
            total
        }
    } else if list.is_collection() {
        list.rows.len()
    } else if list.is_directory() {
        match tab.directory_load()? {
            Load::Ready(_) if !list.filtering() => list.rows.len(),
            Load::Pending(_) | Load::Ready(_) => return Some(page),
            Load::Dormant(_) => {
                page.data["status"] = json!("dormant");
                return Some(page);
            }
            _ => {
                page.data["status"] = json!("failed");
                return Some(page);
            }
        }
    } else {
        return None;
    };
    if offset > total {
        return None;
    }
    let end = (offset + PAGE).min(total);
    page.data["total"] = json!(total);
    page.data["offset"] = json!(offset);
    if end < total {
        page.data["nextUri"] = json!(link(base, generation, end));
    }
    let columns = Columns::capture(view, list);
    if let Some(search) = list.search() {
        for i in offset..end {
            if let Some(hit) = search.hit(i) {
                page.items.push(columns.item(&hit.item.path, &hit.file));
            } else {
                let s = tab.search()?;
                let Ok(queue) = view.host.search.as_ref()?.queue() else {
                    page.data["status"] = json!("failed");
                    return Some(page);
                };
                page.fetch = Some((
                    queue,
                    SearchRequest {
                        query_id: generation,
                        query: s.query.clone(),
                        order: s.order,
                        descending: s.descending,
                        offset: offset as u32,
                        limit: PAGE as u32,
                    },
                ));
                break;
            }
        }
    } else {
        let folder = tab.location().and_then(filesystem::path);
        for row in &list.rows[offset..end] {
            let item = if let Some(parent) = &folder {
                columns.item(&row.native_path(parent), row)
            } else {
                detail_item(list, row)?
            };
            page.items.push(item);
        }
    }
    page.data["status"] = json!("ready");
    Some(page)
}

impl Page {
    pub(super) fn finish(mut self) -> Value {
        if let Some((queue, request)) = self.fetch {
            let received = smol::block_on(smol::future::or(
                async { Provider::request_on(queue, request.clone()).await.ok() },
                async {
                    smol::Timer::after(Duration::from_millis(1200)).await;
                    None
                },
            ));
            let Some(page) = received.as_ref().and_then(|r| request.check_page(r).ok()) else {
                self.data["status"] = json!("failed");
                return self.data;
            };
            if self.data["total"] != page.total {
                self.data["status"] = json!("stale");
                return self.data;
            }
            self.items.clear();
            for hit in &page.hits {
                let Some(path) = hit
                    .path
                    .as_ref()
                    .and_then(crate::platform::decode)
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_absolute())
                else {
                    self.data["status"] = json!("failed");
                    return self.data;
                };
                let mut item: ContextItem = filesystem::item_target(&path, hit.directory).into();
                item.name = Some(
                    crate::platform::folder_name(&path)
                        .to_string_lossy()
                        .into_owned(),
                );
                item.size_bytes = hit.size_bytes;
                item.modified_at_ms = hit.modified_unix_ms;
                self.items.push(item);
            }
        }
        if self.data["status"] == "ready" && self.data.get("items").is_none() {
            self.data["items"] = Value::Array(
                self.items
                    .into_iter()
                    .map(|it| item(it).expect("validated item"))
                    .collect(),
            );
        }
        self.data
    }
}

// Analysis targets have independent coverage. Never sum overlapping roots or
// infer an empty folder from a missing or incomplete measurement.
fn usage_page(
    mut page: Page,
    base: &str,
    offset: usize,
    session: &drift_core::v1::AnalysisSession,
    analysis: &crate::listing::analysis::Analysis,
) -> Option<Page> {
    let generation = analysis.request_id();
    let total = session.folders.len();
    if offset > total {
        return None;
    }
    let status = if analysis.waiting() {
        "dormant"
    } else if analysis.running() {
        "pending"
    } else if analysis.failed() {
        "failed"
    } else if analysis.stopped() {
        "stopped"
    } else {
        "ready"
    };
    let end = (offset + PAGE).min(total);
    page.data["status"] = json!(status);
    page.data["total"] = json!(total);
    page.data["offset"] = json!(offset);
    if end < total {
        page.data["nextUri"] = json!(link(base, generation, end));
    }
    if let Some(progress) = analysis.progress() {
        page.data["completed"] = json!(progress.completed);
        page.data["visited"] = json!(progress.visited);
    }
    let mut entries = Vec::new();
    for (index, folder) in session.folders.iter().enumerate().take(end).skip(offset) {
        let report = analysis.reports().get(index);
        let target = report
            .map(|r| filesystem::item_target(&r.path, true))
            .unwrap_or_else(|| folder.clone());
        let mut entry = item(target.into())?;
        match report.and_then(|r| r.result.as_ref()) {
            Some(Ok(size)) => {
                let totals = size.subtree?;
                let coverage = size.coverage.as_ref().map(crate::listing::SizeStatus::from);
                let confirmed = coverage.is_some_and(|c| c.confirmed());
                entry["status"] = json!(if confirmed { "ready" } else { "partial" });
                entry["logicalBytes"] =
                    json!(coverage.and_then(|c| c.amount(totals.logical_bytes)));
                entry["files"] = json!(totals.files);
                entry["folders"] = json!(totals.folders);
            }
            Some(Err(error)) => {
                entry["status"] = json!("failed");
                entry["error"] = json!(error.as_str_name());
            }
            None => entry["status"] = json!(status),
        }
        entries.push(entry);
    }
    page.data["items"] = Value::Array(entries);
    Some(page)
}
