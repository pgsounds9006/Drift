//! Window routing only. Tabs apply the core transition and reconcile listings
//! before the window moves focus, reveals a tab or starts a host request.
use super::{
    Explorer,
    tabs::{ActiveChange, TabChange},
};
use crate::{
    feedback::Notice,
    filesystem,
    listing::{ListingSource, ScanId, details::CollectionRows},
    localization::text,
};
use drift_core::v1::{
    Empty, Outcome, ReplaceCollection, SetTab, TabRun, effect::Command, event::Action, set_tab,
};
use gpui_kit::{Context, ScrollStrategy, Window};

// Receivers belong to the live request. The IDs in TabRun are the only
// authority to observe or cancel a particular invocation.
pub(crate) enum TabExecution {
    Search {
        run: TabRun,
        query: String,
        first: async_channel::Receiver<crate::search::FirstPage>,
    },
    Analysis {
        run: TabRun,
        count: usize,
        observation: crate::listing::analysis::Observation,
    },
    Collection {
        run: TabRun,
        title: String,
        count: usize,
    },
}

impl TabExecution {
    pub(crate) fn run(&self) -> TabRun {
        match self {
            Self::Search { run, .. }
            | Self::Analysis { run, .. }
            | Self::Collection { run, .. } => *run,
        }
    }
}

impl Explorer {
    pub fn dispatch(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::OpenSearch(_) => {
                if self.open_search(window, cx) == Err(Outcome::SearchUnavailable) {
                    self.notify(Notice::Error(text::INDEX_ERROR), cx);
                }
            }
            Action::OpenAnalysis(targets) => {
                if self.set_analysis(None, targets, window, cx).is_err() {
                    self.notify(Notice::Error(text::FOLDER_READ_ERROR), cx);
                }
            }
            Action::OpenTab(ref target) | Action::Navigate(ref target)
                if !target.is_trash() && filesystem::path(target).is_none() =>
            {
                self.notify(Notice::Error(text::FOLDER_UNSUPPORTED), cx);
            }
            Action::RefreshTab(id) => self.reload_tab(id, cx),
            Action::Refresh(_) => self.refresh_active(window, cx),
            Action::CopyPath(_) => self.apply_command(action, cx),
            Action::MoveTab(_) => {
                // Moving a tab preserves the address draft, focus and outstanding work.
                if self.tabs.apply(action).is_ok() {
                    self.remember_tabs(cx);
                    cx.notify();
                }
            }
            _ => {
                let _ = self.change_session(action, window, cx);
            }
        }
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<u64, Outcome> {
        if self.host.search.is_none() {
            return Err(Outcome::SearchUnavailable);
        }
        self.change_session(Action::OpenSearch(Empty {}), window, cx)
    }

    pub(crate) fn set_tab(
        &mut self,
        request: SetTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<TabExecution, Outcome> {
        let target = request.tab_id;
        match request.content.ok_or(Outcome::InvalidEvent)? {
            set_tab::Content::Query(query) => {
                if query.trim().is_empty() {
                    return Err(Outcome::InvalidEvent);
                }
                let tab = match target {
                    Some(tab) => tab,
                    None => {
                        // Opening and starting the query both allocate an ID.
                        self.tabs.check_id_capacity(2)?;
                        self.open_search(window, cx)?
                    }
                };
                let (run, first) = self.set_search_query(tab, &query, window, cx)?;
                Ok(TabExecution::Search { run, query, first })
            }
            set_tab::Content::Analysis(targets) => {
                let count = targets.folders.len();
                let run = self.set_analysis(target, targets, window, cx)?;
                let observation = self
                    .tabs
                    .pending_analysis(run.tab_id, run.generation)
                    .ok_or(Outcome::InvalidState)?
                    .observe();
                Ok(TabExecution::Analysis {
                    run,
                    count,
                    observation,
                })
            }
            set_tab::Content::Listing(listing) => self.set_collection(target, listing, window, cx),
        }
    }

    fn set_collection(
        &mut self,
        target: Option<u64>,
        input: set_tab::Listing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<TabExecution, Outcome> {
        let (collection, rows) = CollectionRows::prepare(input).ok_or(Outcome::InvalidEvent)?;
        let count = collection.items.len();
        let title = collection.title.clone();
        let run = if let Some(tab_id) = target {
            let generation = self.tabs.replace_collection(ReplaceCollection {
                tab_id,
                collection: Some(collection),
            })?;
            if self.tabs.active_id() == tab_id {
                self.retire_listing_inputs();
            }
            TabRun { tab_id, generation }
        } else {
            let tab_id = self.change_session(Action::OpenCollection(collection), window, cx)?;
            TabRun {
                tab_id,
                generation: tab_id,
            }
        };
        let listing = self
            .tabs
            .listing_mut(run.tab_id)
            .ok_or(Outcome::InvalidState)?;
        rows.apply(listing, run, cx);
        cx.notify();
        Ok(TabExecution::Collection { run, title, count })
    }

    pub(crate) fn reload_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        self.apply_command(Action::RefreshTab(id), cx);
    }

    // Commands that do not change the active session or its input focus.
    fn apply_command(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Ok(change) = self.tabs.apply(action) {
            self.run_effects(change, cx);
            cx.notify();
        }
    }

    fn refresh_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.active().source {
            ListingSource::Analysis(_) => self.rescan(cx),
            ListingSource::History => self.sync_recents(cx),
            ListingSource::Collection { .. } => {}
            ListingSource::Search(_) => {
                self.refresh_places(cx);
                self.menu.retire();
                self.refresh_search(self.tabs.origin(), cx);
            }
            ListingSource::Directory { .. } | ListingSource::Trash(_) => {
                self.refresh_places(cx);
                let Ok(change) = self.tabs.apply(Action::Refresh(Empty {})) else {
                    return;
                };
                self.tree.forget_empty_branches(cx);
                self.focus_listing(change.effects.is_empty(), window, cx);
                self.run_effects(change, cx);
                self.sync_directory(cx);
                cx.notify();
            }
        }
    }

    fn refresh_places(&mut self, cx: &mut Context<Self>) {
        self.host.places.refresh();
        self.tree.retry_failed_checks(cx);
        self.tree.refresh_hints();
    }

    pub(super) fn change_session(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<u64, Outcome> {
        let change = self.tabs.apply(action)?;
        let target = change.target;
        let active = change.active;
        let visit = change.visit;
        if let ActiveChange::Reveal { index, .. } = active {
            self.recent.leave();
            self.tab_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
            self.tabs.active_mut().sort.folders_first = self.settings.values.folders_first;
        }
        if !matches!(active, ActiveChange::Unchanged) {
            self.column_drag = None;
            self.focus_listing(change.effects.is_empty(), window, cx);
        }
        self.run_effects(change, cx);
        if let ActiveChange::Reveal { opening, .. } = active {
            self.activate_content(opening, cx);
        }
        if visit {
            let view = self.tabs.active_mut();
            if view.is_directory() && view.scan.is_some() {
                view.visit_started = Some(self.recent.timestamp());
            }
        }
        self.sync_directory(cx);
        // The new tab can paint before the deferred window observer runs.
        if !matches!(active, ActiveChange::Unchanged) {
            self.feedback.update(self.pending(), window, cx);
        }
        self.remember_tabs(cx);
        cx.notify();
        Ok(target)
    }

    fn activate_content(&mut self, opening: bool, cx: &mut Context<Self>) {
        match &self.active().source {
            ListingSource::Analysis(_) if !opening => self.restore_analysis(cx),
            ListingSource::Analysis(_) => {}
            ListingSource::History => {
                self.recent.tick(cx);
                self.sync_recents(cx);
            }
            ListingSource::Directory { .. } => self.sync_usage(self.tabs.active_id(), cx),
            ListingSource::Search(_) => self.request_selected_page(cx),
            ListingSource::Trash(_) | ListingSource::Collection { .. } => {}
        }
    }

    fn sync_directory(&mut self, cx: &mut Context<Self>) {
        self.prune_watches(cx);
        self.flush_directory(cx);
        self.plan_checks(cx);
    }

    fn run_effects(&mut self, change: TabChange, cx: &mut Context<Self>) {
        let id = change.target;
        for effect in change.effects {
            match effect.command.unwrap() {
                Command::ListDirectory(request) => self.load(id, request, cx),
                Command::CancelDirectory(cancelled) => self.tabs.cancel_scan(id, ScanId(cancelled)),
                Command::CopyPath(path) => self.copy_text(
                    filesystem::ClipboardText::Paths(&drift_core::v1::CopyPaths {
                        paths: vec![path],
                    }),
                    cx,
                ),
            }
        }
    }
}
