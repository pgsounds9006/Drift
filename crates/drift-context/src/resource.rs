//! Bind the decoded reply to the read before a caller can project it.
use crate::v1::{
    ContextError, ContextResult, ItemKind, NoContextReason, OpenTabsContext, PathValue,
    ResolvedSelection, SelectionUnavailableReason, TabRef, WorkContext, context_result::Outcome,
    context_selection::State, context_target::Kind, read_resource::Query,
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
                (Query::Locations(_), Outcome::Locations(locations)) => locations.valid(),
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

impl crate::v1::LocationsContext {
    fn valid(&self) -> bool {
        use crate::v1::sidebar_location::Kind;
        let mut ids = HashSet::with_capacity(self.items.len());
        let mut ancestors = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            if item.name.is_empty() || item.id.is_empty() || !ids.insert(item.id.as_str()) {
                return false;
            }
            // Only a still-open branch can be the parent in preorder. A
            // collapsed branch is still open here until its subtree ends.
            while ancestors.last().copied() != item.parent_id.as_deref() {
                if ancestors.pop().is_none() {
                    return false;
                }
            }
            let root = ancestors.is_empty();
            match item.kind.as_ref() {
                Some(Kind::Drive(d)) if root && d.path.as_ref().is_some_and(PathValue::valid) => {}
                Some(Kind::SyncRoot(p)) if root && p.valid() => {}
                Some(Kind::Folder(p)) if p.valid() => {}
                Some(Kind::Section(_)) if !root => return false,
                Some(Kind::Section(_) | Kind::Group(_)) => {
                    if ancestors.len() >= crate::v1::MAX_LOCATION_GROUP_DEPTH {
                        return false;
                    }
                    ancestors.push(item.id.as_str());
                }
                Some(Kind::Trash(_)) => return root && index + 1 == self.items.len(),
                _ => return false,
            }
        }
        false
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
            Some(Kind::UsageAnalysis(a)) => a.count > 0,
            Some(Kind::Collection(c)) => !c.title.is_empty() && c.count > 0,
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
