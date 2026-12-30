//! Window routing only. Tabs apply the core transition and reconcile listings
//! before the window moves focus, reveals a tab or starts a host request.
use super::{
    Explorer,
    tabs::{ActiveChange, TabChange},
};
use crate::{
    feedback::Notice,
    filesystem,
    listing::{ListingSource, ScanId},
    localization::text,
};
use drift_core::v1::{Empty, effect::Command, event::Action};
use gpui_kit::{Context, ScrollStrategy, Window};

impl Explorer {
    pub fn dispatch(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match &action {
            Action::OpenSearch(_) if self.host.search.is_none() => {
                self.notify(Notice::Error(text::INDEX_ERROR), cx);
            }
            Action::OpenTab(target) | Action::Navigate(target)
                if !target.is_trash() && filesystem::path(target).is_none() =>
            {
                self.notify(Notice::Error(text::FOLDER_UNSUPPORTED), cx);
            }
            Action::RefreshTab(id) => self.reload_tab(*id, cx),
            Action::Refresh(_) => self.refresh_active(window, cx),
            Action::CopyPath(_) => self.apply_command(action, cx),
            Action::MoveTab(_) => {
                // Moving a tab preserves the address draft, focus and outstanding work.
                if self.tabs.apply(action).is_some() {
                    self.remember_tabs(cx);
                    cx.notify();
                }
            }
            _ => self.change_session(action, window, cx),
        }
    }

    pub(crate) fn reload_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        self.apply_command(Action::RefreshTab(id), cx);
    }

    // Commands that do not change the active session or its input focus.
    fn apply_command(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Some(change) = self.tabs.apply(action) {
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
                self.menu_session = None;
                self.refresh_search(self.tabs.origin(), cx);
            }
            ListingSource::Directory { .. } | ListingSource::Trash(_) => {
                self.refresh_places(cx);
                let Some(change) = self.tabs.apply(Action::Refresh(Empty {})) else {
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

    fn change_session(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.tabs.apply(action) else {
            return;
        };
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
        self.remember_tabs(cx);
        cx.notify();
    }

    fn activate_content(&mut self, opening: bool, cx: &mut Context<Self>) {
        match &self.active().source {
            ListingSource::Analysis(_) => self.activate_analysis(opening, cx),
            ListingSource::History => {
                self.recent.tick(cx);
                self.sync_recents(cx);
            }
            ListingSource::Directory { .. } => self.sync_usage(self.tabs.active_id(), cx),
            ListingSource::Trash(_)
            | ListingSource::Collection { .. }
            | ListingSource::Search(_) => {}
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
