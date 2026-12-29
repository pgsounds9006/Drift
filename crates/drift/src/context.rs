//! Capture the requested view on the UI thread. Resolve folder
//! ordinals against those exact rows off-thread, even if the tab has since moved.
pub(crate) mod mcp;

use crate::{
    explorer::Explorer,
    filesystem,
    listing::{Listing, Rows},
    platform, settings,
};
use drift_core::v1::{
    AboutContext, ContextBinding, ContextError, ContextResult, ContextSelection, ContextTarget,
    ContextVisit, EntrySelection, FolderContext, HistoryContext, ItemTarget, LocationsContext,
    NoContextReason, OpenTab, OpenTabsContext, ReadCurrentContext, RecentContext,
    ResolvedSelection, SearchContext, SelectionUnavailableReason as Reason, SettingsContext, Tab,
    TabRef, WorkContext, context_result::Outcome, context_selection::State, context_target::Kind,
    navigation_session::Load, read_resource::Query, tab::Content,
};
use gpui_kit::{App, Entity, Window};
use std::path::PathBuf;

enum Selection {
    Items(Vec<ItemTarget>),
    Folder(PathBuf, Rows, EntrySelection),
}

impl Selection {
    fn capture(listing: &Listing, target: &Kind, tab: &Tab) -> Result<Self, Reason> {
        if listing.is_history() {
            if listing.selection.ordinals.len() > ResolvedSelection::MAX_ITEMS {
                return Err(Reason::TooLarge);
            }
            if listing.selection.ordinals.is_empty() {
                return Ok(Self::Items(Vec::new()));
            }
            return listing
                .selected_targets(|| None, false)
                .map(Self::Items)
                .ok_or(Reason::Unresolved);
        }
        if let Some(search) = listing.search() {
            let session = tab.search().ok_or(Reason::Unresolved)?;
            if session.error().is_some() {
                return Err(Reason::Unresolved);
            }
            if search.total.is_none() && !session.query.is_empty() {
                return Err(Reason::Pending);
            }
            search.selection_status()?;
            if search.selected.len() > ResolvedSelection::MAX_ITEMS {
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
        if !listing.showing_current_scan() || selection.request_id != listing.displayed.sequence() {
            return Err(Reason::Stale);
        }
        if selection.ordinals.len() > ResolvedSelection::MAX_ITEMS {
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
            Self::Items(items) => items.into_iter().map(Into::into).collect(),
            Self::Folder(path, rows, selection) => {
                Listing::map_rows(&rows, &selection, path, |path, row| {
                    filesystem::item_target(&path, row.directory).into()
                })
                .ok_or(Reason::Unresolved)?
            }
        };
        let resolved = ResolvedSelection { items };
        resolved.check()?;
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
        self.tab_context(window_id, self.current_tab()?)
    }

    fn current_tab(&self) -> Result<&Tab, NoContextReason> {
        if let Some(page) = self.page {
            return Err(if matches!(page, drift_core::InternalPage::About) {
                NoContextReason::UnsupportedView
            } else {
                NoContextReason::Settings
            });
        }
        self.tabs
            .active_tab()
            .ok_or(NoContextReason::UnsupportedView)
    }

    fn tab_context(&self, window_id: &str, tab: &Tab) -> Result<Snapshot, NoContextReason> {
        let unsupported = NoContextReason::UnsupportedView;
        let listing = self.tabs.listing(tab.id).ok_or(unsupported)?;
        use crate::listing::ListingSource;
        let target = match &listing.source {
            ListingSource::History => {
                let query = &tab.recent().ok_or(unsupported)?.filter;
                Kind::Recent(RecentContext {
                    filter: (!query.is_empty()).then(|| query.clone()),
                })
            }
            ListingSource::Search(_) => Kind::Search(SearchContext {
                provider: self.host.search.as_ref().ok_or(unsupported)?.id.into(),
                query: tab.search().ok_or(unsupported)?.query.clone(),
            }),
            ListingSource::Directory { .. } => {
                let path = tab
                    .location()
                    .and_then(|l| l.path_value())
                    .ok_or(unsupported)?;
                Kind::Folder(FolderContext {
                    path: Some(path.into_owned()),
                    filter: listing.filter_query().filter(|s| !s.is_empty()),
                })
            }
            ListingSource::Trash(_) | ListingSource::Analysis(_) => return Err(unsupported),
        };
        Ok(Snapshot {
            tab: TabRef {
                window_id: window_id.to_owned(),
                tab_id: tab.id,
            },
            selection: Selection::capture(listing, &target, tab),
            target,
            revision: listing.context_revision(),
        })
    }
}

pub(crate) enum Capture {
    Detail(Snapshot),
    Ready(Outcome),
}

pub(crate) fn finish(capture: Result<Capture, NoContextReason>) -> ContextResult {
    match capture {
        Ok(Capture::Ready(outcome)) => ContextResult {
            outcome: Some(outcome),
        },
        Ok(Capture::Detail(snapshot)) => resolve(Ok(snapshot)),
        Err(reason) => resolve(Err(reason)),
    }
}

impl Explorer {
    pub(crate) fn capture(
        &self,
        window_id: &str,
        query: Option<Query>,
    ) -> Result<Capture, NoContextReason> {
        let outcome = match query {
            // 0.3 always requested the full active tab.
            None => {
                return self
                    .current_context(window_id, ReadCurrentContext {})
                    .map(Capture::Detail);
            }
            Some(Query::Current(_)) => Outcome::Current(drift_core::v1::CurrentView {
                tab: Some(TabRef {
                    window_id: window_id.into(),
                    tab_id: self
                        .tabs
                        .active_tab()
                        .ok_or(NoContextReason::UnsupportedView)?
                        .id,
                }),
                page: self.page.map(|p| p.as_str().to_owned()),
            }),
            Some(Query::Tabs(_)) => Outcome::Tabs(OpenTabsContext {
                window_id: window_id.into(),
                active_tab_id: self.tabs.active_id(),
                tabs: self
                    .tabs
                    .ordered()
                    .iter()
                    .map(|tab| OpenTab {
                        tab_id: tab.id,
                        title: self.context_title(tab),
                        dormant: matches!(tab.directory_load(), Some(Load::Dormant(_))),
                    })
                    .collect(),
            }),
            Some(Query::Tab(request)) => {
                let Some(id) = request.tab.filter(|id| id.window_id == window_id) else {
                    return Ok(Capture::Ready(Outcome::Error(
                        ContextError::WindowNotFound.into(),
                    )));
                };
                let Some(tab) = self.tabs.state().tab(id.tab_id) else {
                    return Ok(Capture::Ready(Outcome::Error(
                        ContextError::TabNotFound.into(),
                    )));
                };
                return self.tab_context(window_id, tab).map(Capture::Detail);
            }
            Some(Query::Locations(_)) => Outcome::Locations(LocationsContext {
                folders: self
                    .tree
                    .shortcut_state()
                    .visible()
                    .filter_map(|s| s.folder.clone())
                    .collect(),
            }),
            Some(Query::History(_)) => match self.recent.visits() {
                None => Outcome::Error(ContextError::Unavailable.into()),
                Some(visits) => Outcome::History(HistoryContext {
                    visits: visits
                        .iter()
                        .map(|v| ContextVisit {
                            path: v.path.clone(),
                            visited_at_ms: v.started_at / 1_000_000,
                        })
                        .collect(),
                }),
            },
            Some(Query::Settings(_)) => Outcome::Settings(self.context_settings()),
            Some(Query::About(_)) => Outcome::About(AboutContext {
                version: env!("CARGO_PKG_VERSION").into(),
            }),
        };
        Ok(Capture::Ready(outcome))
    }

    pub(crate) fn context_title(&self, tab: &Tab) -> String {
        use crate::localization::text;
        match &tab.content {
            _ if tab.is_trash() => self.locale.text(text::TRASH_TITLE).to_owned(),
            Some(Content::Recent(_)) => self.locale.text(text::SETTINGS_HISTORY).to_owned(),
            Some(Content::Analysis(a)) => self.analysis_title(a),
            Some(Content::Search(search)) if !search.query.is_empty() => search.query.clone(),
            Some(Content::Search(_)) => self.locale.text(text::SEARCH_GLOBAL).into(),
            _ => tab
                .location()
                .and_then(filesystem::path)
                .map(|p| platform::folder_name(&p).to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    fn context_settings(&self) -> SettingsContext {
        let prefs = &self.settings.values;
        let name = |s: &str, prefix: &str| s.trim_start_matches(prefix).to_ascii_lowercase();
        let columns = prefs.file_columns.unwrap_or_default();
        let design = prefs.design.unwrap_or_default();
        SettingsContext {
            language: self.locale.tag().into(),
            follows_system_language: prefs.ui_language.is_empty(),
            folders_first: prefs.folders_first,
            show_tree_paths: !prefs.hide_tree_paths,
            pin_in_system_favorites: prefs.pin_in_system_favorites,
            update_source_configured: prefs.update_source.is_some(),
            quick_launch: name(
                self.settings.quick.state().as_str_name(),
                "REGISTRATION_STATE_",
            ),
            launch_shortcut: name(
                self.settings.launch.state().as_str_name(),
                "REGISTRATION_STATE_",
            ),
            color_mode: name(prefs.color_mode().as_str_name(), "COLOR_MODE_"),
            ui_scale: prefs.ui_scale.unwrap_or(100),
            accent_color: prefs.accent_color,
            tab_backdrop: name(prefs.tab_backdrop().as_str_name(), "TAB_BACKDROP_"),
            acrylic_strength: prefs.acrylic_strength.unwrap_or(settings::DEFAULT_STRENGTH),
            always_show_tab_numbers: prefs.always_show_tab_numbers,
            always_show_close_buttons: prefs.always_show_close_buttons,
            show_modified: !columns.hide_modified,
            show_size: !columns.hide_size,
            show_navigation_buttons: Some(prefs.show_navigation_buttons),
            drag_extra_width: prefs.drag_extra_width,
            design: settings::design::options()
                .map(|s| (s.key.to_owned(), s.value(&design)))
                .collect(),
            bindings: settings::keyboard::Slot::groups(&self.settings.keyboard.map)
                .into_iter()
                .flat_map(|(slot, chords)| {
                    chords.into_iter().map(move |chord| ContextBinding {
                        command: slot.name(),
                        chord,
                    })
                })
                .collect(),
        }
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
    enum Pending {
        Legacy(Result<Capture, NoContextReason>),
        Mcp(mcp::Pending),
    }
    let Some(requests) = platform::context_requests(window) else {
        return;
    };
    let root = root.downgrade();
    cx.spawn(async move |cx| {
        while let Ok(request) = requests.recv().await {
            let Ok((incoming, pipe)) = cx
                .background_executor()
                .spawn(async move { request.connect() })
                .await
            else {
                continue;
            };
            let Ok(pending) = root.read_with(cx, |root, _cx| {
                let capture = |query| {
                    #[cfg(feature = "onboarding")]
                    let root = root
                        .context_source(_cx)
                        .ok_or(NoContextReason::UnsupportedView)?;
                    root.capture(&root.window_id, query)
                };
                match incoming {
                    drift_ipc::Incoming::Context(query) => Pending::Legacy(capture(query)),
                    drift_ipc::Incoming::Mcp {
                        operation,
                        bridge_version,
                    } => Pending::Mcp(mcp::prepare(operation, bridge_version, |q| {
                        capture(Some(q))
                    })),
                }
            }) else {
                break;
            };
            cx.background_executor()
                .spawn(async move {
                    let _ = match pending {
                        Pending::Legacy(snapshot) => pipe.send(finish(snapshot)),
                        Pending::Mcp(request) => pipe.send_mcp(request.finish()),
                    };
                })
                .await;
        }
    })
    .detach();
}
