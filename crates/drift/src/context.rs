//! Capture the requested view on the UI thread. Resolve folder
//! ordinals against those exact rows off-thread, even if the tab has since moved.
pub(crate) mod mcp;

use crate::{
    explorer::Explorer,
    filesystem,
    listing::{Listing, Row, Rows, Sizes},
    localization::text,
    platform, settings,
};
use drift_core::v1::{
    AboutContext, ContextBinding, ContextDriveSpace, ContextError, ContextItem, ContextResult,
    ContextSelection, ContextTarget, ContextVisit, EntrySelection, FolderContext, HistoryContext,
    LocationsContext, NoContextReason, OpenTab, OpenTabsContext, ReadCurrentContext, RecentContext,
    ResolvedSelection, SearchContext, SelectionUnavailableReason as Reason, SettingsContext,
    SidebarLocation, Tab, TabRef, WorkContext, context_result::Outcome, context_selection::State,
    context_target::Kind, navigation_session::Load, read_resource::Query, sidebar_location,
    tab::Content,
};
use gpui_kit::{App, Entity, Window};
use std::path::{Path, PathBuf};

// Keep row values and the size map from the same view. Resolving a captured
// selection must not see a later sort, cache refresh or column preference.
#[derive(Default)]
struct Columns {
    hide_modified: bool,
    hide_size: bool,
    sizes: Sizes,
}

impl Columns {
    fn capture(view: &Explorer, listing: &Listing) -> Self {
        if !listing.is_directory() {
            return Self::default();
        }
        let prefs = view.settings.columns_for(&listing.folder_key);
        Self {
            hide_modified: prefs.hide_modified,
            hide_size: prefs.hide_size,
            sizes: if prefs.hide_size {
                Sizes::default()
            } else {
                listing.sizes(&view.folder_sizes)
            },
        }
    }

    fn item(&self, path: &Path, row: &Row) -> ContextItem {
        let mut item: ContextItem = filesystem::item_target(path, row.directory).into();
        item.name = Some(row.label.to_string());
        if !self.hide_modified {
            item.modified_at_ms = row.modified;
        }
        if !self.hide_size {
            item.size_bytes = row.size;
            if let Some(size) = self.sizes.get(row) {
                item.size_bytes = size.amount();
                item.measurement = Some(drift_core::v1::context_item::FolderObservation {
                    observed_at_ms: size.observed_ms,
                    partial: !size.status.confirmed(),
                    changed_since_measurement: row.modified_since(size.observed_ms),
                });
            }
        }
        item
    }
}

fn detail_item(list: &Listing, row: &Row) -> Option<ContextItem> {
    let detail = list.details.entries.get(row.ordinal as usize)?;
    let mut item = Columns::default().item(&detail.path, row);
    if list.is_history() {
        item.visited_at_ms = detail.time.map(|ns| ns / 1_000_000);
    }
    Some(item)
}

enum Selection {
    Items(Vec<ContextItem>),
    Folder(PathBuf, Rows, EntrySelection, Columns),
}

impl Selection {
    fn capture(
        view: &Explorer,
        listing: &Listing,
        target: &Kind,
        tab: &Tab,
    ) -> Result<Self, Reason> {
        if listing.analysis().is_some() {
            // Analysis rows include synthetic totals. They are not file selections.
            return Err(Reason::Unresolved);
        }
        if listing.is_history() || listing.is_collection() {
            if listing.selection.ordinals.len() > ResolvedSelection::MAX_ITEMS {
                return Err(Reason::TooLarge);
            }
            if listing.selection.ordinals.is_empty() {
                return Ok(Self::Items(Vec::new()));
            }
            let items = listing
                .rows
                .iter()
                .filter(|row| listing.selection.contains(row.ordinal))
                .map(|row| detail_item(listing, row))
                .collect::<Option<Vec<_>>>()
                .ok_or(Reason::Unresolved)?;
            return (items.len() == listing.selection.ordinals.len())
                .then_some(Self::Items(items))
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
            let items = search
                .selected
                .iter()
                .map(|(&index, selected)| {
                    // A selected path can outlive its cached page. Never issue a
                    // search or borrow metadata from a replacement at that offset.
                    if let Some(row) = search
                        .hit(index)
                        .filter(|row| row.matches_selection(selected))
                    {
                        Columns::default().item(&row.item.path, &row.file)
                    } else {
                        filesystem::item_target(&selected.item.path, selected.item.directory).into()
                    }
                })
                .collect();
            return Ok(Self::Items(items));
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
            Columns::capture(view, listing),
        ))
    }

    fn resolve(self) -> Result<ResolvedSelection, Reason> {
        let items = match self {
            Self::Items(items) => items,
            Self::Folder(path, rows, selection, columns) => {
                Listing::map_rows(&rows, &selection, path, |path, row| {
                    columns.item(&path, row)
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
    fn context_space(&self, path: &Path) -> Option<ContextDriveSpace> {
        let space = self
            .host
            .places
            .drive(platform::drive_letter(path)?)?
            .space?;
        Some(ContextDriveSpace {
            used_bytes: space.used,
            total_bytes: space.total,
        })
    }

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
            ListingSource::Collection { .. } => {
                let collection = tab
                    .collection()
                    .and_then(|s| s.collection.as_ref())
                    .ok_or(unsupported)?;
                Kind::Collection(drift_core::v1::CollectionContext {
                    title: collection.title.clone(),
                    count: collection.items.len() as u32,
                    filter: listing.filter_query().filter(|s| !s.is_empty()),
                })
            }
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
                    space: platform::decode(&path).and_then(|p| self.context_space(Path::new(&p))),
                    path: Some(path.into_owned()),
                    filter: listing.filter_query().filter(|s| !s.is_empty()),
                })
            }
            ListingSource::Analysis(_) => {
                Kind::UsageAnalysis(drift_core::v1::UsageAnalysisContext {
                    count: tab.analysis().ok_or(unsupported)?.folders.len() as u32,
                })
            }
            ListingSource::Trash(_) => return Err(unsupported),
        };
        Ok(Snapshot {
            tab: TabRef {
                window_id: window_id.to_owned(),
                tab_id: tab.id,
            },
            selection: Selection::capture(self, listing, &target, tab),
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
    fn locations_context(&self) -> LocationsContext {
        use sidebar_location::{Branch, Drive, Kind, Trash};
        let places = &self.host.places;
        let roots = self.tree.fixed_roots();
        let registrations = self.tree.shortcut_state();
        let mut items = Vec::with_capacity(roots.len() + registrations.entries.len() + 1);
        // Fixed roots use the tree's live row IDs, separate from registration IDs.
        for (root, (path, provider)) in roots.iter().zip(places.iter()) {
            let value = platform::encode(path.as_os_str());
            let (name, kind) = if provider.is_some() {
                (root.label.to_string(), Kind::SyncRoot(value))
            } else {
                let label = platform::drive_letter(path)
                    .map(|letter| places.drive_label(letter, self.locale))
                    .unwrap_or_default()
                    .to_owned();
                (
                    crate::tree::drive_name(&root.label).to_owned(),
                    Kind::Drive(Drive {
                        path: Some(value),
                        label,
                    }),
                )
            };
            items.push(SidebarLocation {
                id: format!("root:{}", root.id),
                space: self.context_space(path),
                parent_id: None,
                name,
                kind: Some(kind),
            });
        }
        // A rendered section may lack a heading. The registration stream keeps
        // its ID and all descendants, including those hidden by a collapsed group.
        for entry in registrations.visible() {
            let (name, kind, space) = if let Some(group) = &entry.group {
                let branch = Branch {
                    collapsed: group.collapsed,
                };
                let kind = if group.section {
                    Kind::Section(branch)
                } else {
                    Kind::Group(branch)
                };
                (group.name.clone(), kind, None)
            } else {
                let Some(folder) = &entry.folder else {
                    continue;
                };
                let Some(path) = platform::decode(folder) else {
                    continue;
                };
                let path = std::path::Path::new(&path);
                let name = platform::folder_name(path).to_string_lossy();
                let name = if platform::drive_letter(path).is_some() {
                    crate::tree::drive_name(&name).to_owned()
                } else {
                    name.into_owned()
                };
                (name, Kind::Folder(folder.clone()), self.context_space(path))
            };
            items.push(SidebarLocation {
                id: entry.id.to_string(),
                space,
                parent_id: (entry.parent != 0).then(|| entry.parent.to_string()),
                name,
                kind: Some(kind),
            });
        }
        items.push(SidebarLocation {
            id: crate::tree::TRASH.into(),
            space: None,
            parent_id: None,
            name: self.locale.text(text::TRASH_TITLE).to_owned(),
            kind: Some(Kind::Trash(Trash {})),
        });
        LocationsContext { items }
    }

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
            Some(Query::Locations(_)) => Outcome::Locations(self.locations_context()),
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
            Some(Content::Collection(s)) => s
                .collection
                .as_ref()
                .expect("validated collection")
                .title
                .clone(),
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
    use drift_core::v1::{McpCall, mcp_request::Operation};
    use futures_util::StreamExt;
    use mcp::tools;

    let Some(requests) = platform::context_requests(window) else {
        return;
    };
    let (calls, queue) = async_channel::bounded::<(McpCall, drift_ipc::Reply)>(8);
    let source = root.downgrade();
    cx.spawn(async move |cx| {
        let executor = cx.background_executor().clone();
        // Authenticate on workers. Keep reads independent of path validation,
        // in-flight scans and slow readers at the other end of the pipe.
        requests
            .map(|request| executor.spawn(async move { request.connect() }))
            .buffered(4)
            .for_each_concurrent(8, |connection| {
                let Ok((incoming, pipe)) = connection else {
                    return gpui_kit::Task::ready(());
                };
                if let Operation::CallTool(call) = incoming.operation {
                    return match calls.try_send((call, pipe)) {
                        Ok(()) => gpui_kit::Task::ready(()),
                        Err(error) => executor.spawn(async move {
                            let (_, pipe) = error.into_inner();
                            let _ = pipe.send_mcp(tools::busy());
                        }),
                    };
                }
                let pending = source.read_with(cx, |root, _cx| {
                    #[cfg(feature = "onboarding")]
                    let view = root.context_source(_cx);
                    #[cfg(not(feature = "onboarding"))]
                    let view = Some(root);
                    mcp::prepare(incoming.operation, incoming.bridge_version, view)
                });
                executor.spawn(async move {
                    if let Ok(request) = pending {
                        let _ = pipe.send_mcp(request.finish());
                    }
                })
            })
            .await;
    })
    .detach();

    let window = window.window_handle();
    let root = root.downgrade();
    cx.spawn(async move |cx| {
        let executor = cx.background_executor().clone();
        // Validate concurrently, commit tab changes in arrival order and
        // release the UI before waiting for each independent execution.
        let prepared = queue
            .map(|(call, pipe)| {
                let task = executor.spawn(async move { tools::prepare(call) });
                async move {
                    let result = smol::future::or(task, async {
                        smol::Timer::after(std::time::Duration::from_secs(10)).await;
                        Err(tools::validation_timeout())
                    })
                    .await;
                    (result, pipe)
                }
            })
            .buffered(4);
        let mut prepared = std::pin::pin!(prepared);
        let slots = std::sync::Arc::new(smol::lock::Semaphore::new(8));
        while let Some((request, pipe)) = prepared.next().await {
            if !pipe.connected() {
                continue;
            }
            let request = request.and_then(|request| {
                let slot = slots.try_acquire_arc().ok_or_else(tools::busy)?;
                window
                    .update(cx, |_, w, cx| {
                        #[cfg(feature = "onboarding")]
                        let view = root
                            .upgrade()
                            .and_then(|root| root.read(cx).context_entity(cx));
                        #[cfg(not(feature = "onboarding"))]
                        let view = root.upgrade();
                        view.map(|view| {
                            let operation = view.update(cx, |view, cx| request.apply(view, w, cx));
                            (view.downgrade(), operation, slot)
                        })
                    })
                    .ok()
                    .flatten()
                    .ok_or_else(tools::unavailable)
            });
            match request {
                Ok((view, operation, slot)) => {
                    let result = executor.spawn(async move {
                        let _slot = slot;
                        operation.respond(pipe).await
                    });
                    cx.spawn(async move |cx| {
                        if let Some(target) = result.await {
                            let _ = view.update(cx, |view, cx| target.cancel(view, cx));
                        }
                    })
                    .detach();
                }
                Err(error) => executor
                    .spawn(async move {
                        let _ = pipe.send_mcp(error);
                    })
                    .detach(),
            }
        }
    })
    .detach();
}
