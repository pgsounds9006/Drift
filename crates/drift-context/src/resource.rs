//! Bind the decoded reply to the read before a caller can project it.
use crate::v1::{
    ContextError, ContextResult, CurrentContextReply, ItemKind, NoContextReason, OpenTabsContext,
    PathValue, ResolvedSelection, SelectionUnavailableReason, TabRef, WorkContext,
    context_result::Outcome, context_selection::State, context_target::Kind, read_resource::Query,
};
use prost::Message;
use std::collections::HashSet;

impl NoContextReason {
    // The sole resource response that must be available with no app at all.
    // A missing window cannot establish that a requested URI exists.
    pub const NO_WINDOW_JSON: &'static str =
        r#"{"schemaVersion":2,"status":"no_context","reason":"no_window"}"#;
}

impl Query {
    pub fn valid(&self) -> bool {
        match self {
            Self::Tab(read) => read.tab.as_ref().is_some_and(TabRef::valid),
            _ => true,
        }
    }
}

impl CurrentContextReply {
    pub fn for_request(self, id: u64, query: &Query) -> Result<Outcome, ContextError> {
        let invalid = ContextError::Unavailable;
        if id == 0 || self.request_id != id {
            return Err(invalid);
        }
        self.result.ok_or(invalid)?.for_query(query)
    }
}

impl ContextResult {
    pub fn for_query(self, query: &Query) -> Result<Outcome, ContextError> {
        let invalid = ContextError::Unavailable;
        if !query.valid() {
            return Err(invalid);
        }
        let outcome = self.outcome.ok_or(invalid)?;
        let matches =
            match (query, &outcome) {
                (_, Outcome::Error(code)) => {
                    ContextError::try_from(*code).is_ok_and(|e| e != ContextError::Unspecified)
                }
                (_, Outcome::NoContext(code)) => NoContextReason::try_from(*code)
                    .is_ok_and(|r| r != NoContextReason::Unspecified),
                (Query::Current(_), Outcome::Current(view)) => {
                    view.tab.as_ref().is_some_and(TabRef::valid)
                }
                (Query::Tabs(_), Outcome::Tabs(list)) => list.valid(),
                (Query::Tab(read), Outcome::Context(context)) => {
                    read.tab == context.tab && context.valid()
                }
                (Query::Locations(_), Outcome::Locations(locations)) => {
                    locations.folders.iter().all(PathValue::valid)
                }
                (Query::History(_), Outcome::History(history)) => history
                    .visits
                    .iter()
                    .all(|v| v.path.as_ref().is_some_and(PathValue::valid)),
                (Query::Settings(_), Outcome::Settings(_))
                | (Query::About(_), Outcome::About(_)) => true,
                _ => false,
            };
        matches.then_some(outcome).ok_or(invalid)
    }
}

impl OpenTabsContext {
    fn valid(&self) -> bool {
        let mut ids = HashSet::with_capacity(self.tabs.len());
        TabRef::valid_window(&self.window_id)
            && self
                .tabs
                .iter()
                .all(|tab| tab.tab_id != 0 && ids.insert(tab.tab_id))
            && ids.contains(&self.active_tab_id)
    }
}

impl WorkContext {
    fn valid(&self) -> bool {
        let target = match self.target.as_ref().and_then(|t| t.kind.as_ref()) {
            Some(Kind::Folder(folder)) => folder.path.as_ref().is_some_and(PathValue::valid),
            Some(Kind::Search(search)) => !search.provider.is_empty(),
            Some(Kind::Recent(_)) => true,
            None => false,
        };
        target
            && match self.selection.as_ref().and_then(|s| s.state.as_ref()) {
                Some(State::Resolved(items)) => items.check().is_ok(),
                Some(State::Unavailable(code)) => SelectionUnavailableReason::try_from(*code)
                    .is_ok_and(|r| r != SelectionUnavailableReason::Unspecified),
                None => false,
            }
    }
}

impl ResolvedSelection {
    pub const MAX_ITEMS: usize = 1024;
    pub const MAX_BYTES: usize = 1024 * 1024;

    pub fn check(&self) -> Result<(), SelectionUnavailableReason> {
        if self.items.len() > Self::MAX_ITEMS || self.encoded_len() > Self::MAX_BYTES {
            return Err(SelectionUnavailableReason::TooLarge);
        }
        if !self.items.iter().all(|item| {
            item.kind() != ItemKind::Unspecified && item.path.as_ref().is_some_and(PathValue::valid)
        }) {
            return Err(SelectionUnavailableReason::Unresolved);
        }
        Ok(())
    }
}
