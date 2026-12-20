//! Take an immutable cut of the visible tab on the UI thread. Resolve folder
//! ordinals against those exact rows off-thread, even if the tab has since moved.
use crate::{
    explorer::Explorer,
    filesystem,
    listing::{Listing, Rows},
    platform,
};
use drift_core::v1::{
    ContextResult, ContextSelection, ContextTarget, EntrySelection, FolderContext, ItemTarget,
    NoContextReason, ReadCurrentContext, RecentContext, ResolvedSelection, SearchContext,
    SelectionUnavailableReason as Reason, TabRef, WorkContext, context_result::Outcome,
    context_selection::State, context_target::Kind, tab::Load,
};
use gpui_kit::{App, Entity, Window};
use prost::Message;
use std::path::PathBuf;

const MAX_ITEMS: usize = 1024;
const MAX_SELECTION_BYTES: usize = 1024 * 1024;

enum Selection {
    Items(Vec<ItemTarget>),
    Folder(PathBuf, Rows, EntrySelection),
}

impl Selection {
    fn capture(listing: &Listing, target: &Kind) -> Result<Self, Reason> {
        if let Some(search) = &listing.search {
            search.selection_status()?;
            if search.selected.len() > MAX_ITEMS {
                return Err(Reason::TooLarge);
            }
            if search.selected.is_empty() {
                return Ok(Self::Items(Vec::new()));
            }
            return search
                .selected_targets()
                .map(Self::Items)
                .ok_or(Reason::Unresolved);
        }

        if listing.selection_pending() {
            return Err(Reason::Pending);
        }
        let selection = &listing.selection;
        if listing.request_id != listing.displayed_request
            || selection.request_id != listing.displayed_request
        {
            return Err(Reason::Stale);
        }
        if selection.ordinals.len() > MAX_ITEMS {
            return Err(Reason::TooLarge);
        }
        if selection.ordinals.is_empty() {
            return Ok(Self::Items(Vec::new()));
        }
        let Kind::Folder(folder) = target else {
            return Err(Reason::Unresolved);
        };
        let path = folder
            .path
            .as_ref()
            .and_then(platform::decode)
            .ok_or(Reason::Unresolved)?;
        Ok(Self::Folder(
            path.into(),
            listing.rows.clone(),
            selection.clone(),
        ))
    }

    fn resolve(self) -> Result<ResolvedSelection, Reason> {
        let items = match self {
            Self::Items(items) => items,
            Self::Folder(path, rows, selection) => {
                Listing::map_rows(&rows, &selection, path, |path, row| {
                    filesystem::item_target(&path, row.directory)
                })
                .ok_or(Reason::Unresolved)?
            }
        };
        let resolved = ResolvedSelection { items };
        if resolved.encoded_len() > MAX_SELECTION_BYTES {
            return Err(Reason::TooLarge);
        }
        Ok(resolved)
    }
}

pub(crate) struct Snapshot {
    tab: TabRef,
    target: Kind,
    selection: Result<Selection, Reason>,
    revision: u64,
}

impl Explorer {
    pub(crate) fn current_context(
        &self,
        window_id: &str,
        _: ReadCurrentContext,
    ) -> Result<Snapshot, NoContextReason> {
        if let Some(page) = self.page {
            return Err(if matches!(page, drift_core::InternalUri::About) {
                NoContextReason::UnsupportedView
            } else {
                NoContextReason::Settings
            });
        }
        let unsupported = NoContextReason::UnsupportedView;
        let tab = self.session.active_tab().ok_or(unsupported)?;
        let listing = self.listings.get(&tab.id).ok_or(unsupported)?;
        let target = match (&tab.load, &listing.search) {
            (Some(Load::Recent(_)), Some(search)) if search.recent.is_some() => {
                let query = search.context_query();
                Kind::Recent(RecentContext {
                    filter: (!query.is_empty()).then_some(query),
                })
            }
            (Some(Load::Search(_)), Some(search)) if search.recent.is_none() => {
                Kind::Search(SearchContext {
                    provider: self.host.search.as_ref().ok_or(unsupported)?.id.into(),
                    query: search.context_query(),
                })
            }
            (_, None) if !tab.is_virtual() => {
                let path = tab
                    .location()
                    .and_then(|l| l.path_value())
                    .ok_or(unsupported)?;
                Kind::Folder(FolderContext {
                    path: Some(path.into_owned()),
                    filter: listing.filter_query().filter(|s| !s.is_empty()),
                })
            }
            _ => return Err(unsupported),
        };
        Ok(Snapshot {
            tab: TabRef {
                window_id: window_id.to_owned(),
                tab_id: tab.id,
            },
            selection: Selection::capture(listing, &target),
            target,
            revision: listing.context_revision(),
        })
    }
}

pub(crate) fn resolve(snapshot: Result<Snapshot, NoContextReason>) -> ContextResult {
    let outcome = match snapshot {
        Err(reason) => Outcome::NoContext(reason.into()),
        Ok(snapshot) => {
            let state = match snapshot.selection.and_then(Selection::resolve) {
                Ok(items) => State::Resolved(items),
                Err(reason) => State::Unavailable(reason.into()),
            };
            Outcome::Context(WorkContext {
                tab: Some(snapshot.tab),
                target: Some(ContextTarget {
                    kind: Some(snapshot.target),
                }),
                selection: Some(ContextSelection { state: Some(state) }),
                revision: Some(snapshot.revision),
            })
        }
    };
    ContextResult {
        outcome: Some(outcome),
    }
}

#[cfg(feature = "onboarding")]
type Root = crate::onboarding::Workspace;
#[cfg(not(feature = "onboarding"))]
type Root = Explorer;

pub(crate) fn listen(root: &Entity<Root>, window: &Window, cx: &mut App) {
    let Some((window_id, requests)) = platform::context_requests(window) else {
        return;
    };
    let root = root.downgrade();
    cx.spawn(async move |cx| {
        while let Ok(request) = requests.recv().await {
            let Ok(pipe) = cx
                .background_executor()
                .spawn(async move { request.connect() })
                .await
            else {
                continue;
            };
            let Ok(snapshot) = root.read_with(cx, |root, _cx| {
                #[cfg(feature = "onboarding")]
                let root = root
                    .context_source(_cx)
                    .ok_or(NoContextReason::UnsupportedView)?;
                root.current_context(&window_id, ReadCurrentContext {})
            }) else {
                break;
            };
            cx.background_executor()
                .spawn(async move {
                    let _ = pipe.send(resolve(snapshot));
                })
                .await;
        }
    })
    .detach();
}
