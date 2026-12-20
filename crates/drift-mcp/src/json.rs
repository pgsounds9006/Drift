//! Explicit public projection. Internal revisions and future protobuf fields
//! do not automatically become part of the resource.
use base64::{Engine, engine::general_purpose::STANDARD};
use drift_context::v1::{
    ContextError, ContextResult, ItemKind, ItemTarget, NoContextReason, PathValue,
    SelectionUnavailableReason as Reason, context_result::Outcome, context_selection::State,
    context_target::Kind, path_value::Representation,
};
use prost::Name;
use serde_json::{Value, json};

fn path(path: Option<PathValue>) -> Option<Value> {
    let path = path.filter(PathValue::valid)?;
    Some(match path.representation? {
        Representation::Text(text) => json!({ "text": text }),
        Representation::UnitsLe(bytes) => json!({ "unitsLe": STANDARD.encode(bytes) }),
        Representation::Octets(bytes) => json!({ "octets": STANDARD.encode(bytes) }),
    })
}

fn item(item: ItemTarget) -> Option<Value> {
    let kind = match item.kind() {
        ItemKind::File => "file",
        ItemKind::Folder => "folder",
        ItemKind::Unspecified => return None,
    };
    Some(json!({ "kind": kind, "path": path(item.path)? }))
}

fn target(target: Kind) -> Option<Value> {
    Some(match target {
        Kind::Folder(folder) => json!({
            "kind": "folder", "path": path(folder.path)?, "filter": folder.filter,
        }),
        Kind::Search(search) if !search.provider.is_empty() => json!({
            "kind": "search", "provider": search.provider, "query": search.query,
        }),
        Kind::Search(_) => return None,
        Kind::Recent(recent) => json!({ "kind": "recent", "filter": recent.filter }),
    })
}

fn selection(state: State) -> Option<Value> {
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

pub(super) fn context(result: ContextResult) -> Result<Value, ContextError> {
    let invalid = ContextError::Unavailable;
    let version: u32 = ContextResult::PACKAGE
        .strip_prefix("drift.v")
        .and_then(|v| v.parse().ok())
        .ok_or(invalid)?;
    match result.outcome.ok_or(invalid)? {
        Outcome::Error(reason) => Err(ContextError::try_from(reason).unwrap_or(invalid)),
        Outcome::NoContext(code) => {
            let reason = match NoContextReason::try_from(code).map_err(|_| invalid)? {
                NoContextReason::NoWindow => "no_window",
                NoContextReason::Settings => "settings",
                NoContextReason::UnsupportedView => "unsupported_view",
                NoContextReason::Unspecified => return Err(invalid),
            };
            Ok(json!({ "schemaVersion": version, "status": "no_context", "reason": reason }))
        }
        Outcome::Context(context) => {
            let tab = context
                .tab
                .filter(|t| !t.window_id.is_empty() && t.tab_id != 0)
                .ok_or(invalid)?;
            let kind = context.target.and_then(|t| t.kind).ok_or(invalid)?;
            let state = context.selection.and_then(|s| s.state).ok_or(invalid)?;
            Ok(json!({
                "schemaVersion": version,
                "status": "ok",
                "windowId": tab.window_id,
                "tabId": tab.tab_id.to_string(),
                "target": target(kind).ok_or(invalid)?,
                "selection": selection(state).ok_or(invalid)?,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_context::v1::{
        ContextSelection, ContextTarget, RecentContext, ResolvedSelection, TabRef, WorkContext,
    };

    fn project(state: State) -> Result<Value, ContextError> {
        let work = WorkContext {
            tab: Some(TabRef {
                window_id: "w".into(),
                tab_id: u64::MAX,
            }),
            target: Some(ContextTarget {
                kind: Some(Kind::Recent(RecentContext { filter: None })),
            }),
            selection: Some(ContextSelection { state: Some(state) }),
            revision: Some(987),
        };
        context(ContextResult {
            outcome: Some(Outcome::Context(work)),
        })
    }

    #[test]
    fn public_shape_retains_uint64_and_raw_units_without_exposing_revision() {
        let items = vec![ItemTarget {
            kind: ItemKind::File.into(),
            expected_identity: None,
            path: Some(Representation::UnitsLe(vec![67, 0, 58, 0, 92, 0, 0, 216]).into()),
        }];
        let value = project(State::Resolved(ResolvedSelection { items })).unwrap();
        assert_eq!(
            value,
            json!({
                "schemaVersion": 1,
                "status": "ok",
                "windowId": "w",
                "tabId": "18446744073709551615",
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
        let items = vec![ItemTarget::default()];
        assert_eq!(
            project(State::Resolved(ResolvedSelection { items })),
            Err(ContextError::Unavailable)
        );
        assert_eq!(
            project(State::Unavailable(999)),
            Err(ContextError::Unavailable)
        );
        assert_eq!(
            context(ContextResult::default()),
            Err(ContextError::Unavailable)
        );
    }
}
