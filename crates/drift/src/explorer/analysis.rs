//! Route scan updates to the originating tab and share accepted measurements
//! with directory listings and the disk cache.
use super::Explorer;
use crate::{
    feedback::Notice,
    listing::{
        self, Column,
        analysis::{Analysis, Breakdown, Entry, Interruption, Metric, Node},
    },
    localization::text,
    platform,
};
use drift_core::v1::{
    AnalysisTargets, AnalyzeFolders, DirectoryError, ItemKind, ItemTarget, event::Action,
};
use gpui_kit::{Context, Window};

impl Explorer {
    pub(super) fn restore_folder_sizes(&self, cx: &mut Context<Self>) {
        let Some(cache) = &self.host.size_cache else {
            return;
        };
        let loading = cx.background_executor().spawn(cache.load());
        cx.spawn(async move |view, cx| {
            let sizes = loading.await;
            let _ = view.update(cx, |this, cx| {
                this.apply_measurements(sizes, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn analyze_folders(
        &mut self,
        targets: &[ItemTarget],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folders: Vec<_> = targets
            .iter()
            .filter(|t| {
                t.kind() == ItemKind::Folder && t.path.as_ref().and_then(platform::decode).is_some()
            })
            .cloned()
            .collect();
        if !folders.is_empty() {
            self.dispatch(
                Action::OpenAnalysis(AnalysisTargets { folders }),
                window,
                cx,
            );
        }
    }

    pub(crate) fn analysis_mut(&mut self) -> Option<&mut Analysis> {
        self.tabs.listing_mut(self.tabs.active_id())?.analysis_mut()
    }

    pub(crate) fn stop_analysis(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.tabs.active_tab().and_then(|t| t.analysis()) else {
            return;
        };
        self.cancel_analysis(self.tabs.active_id(), session.request_id, cx);
    }

    pub(crate) fn cancel_analysis(&mut self, tab_id: u64, request_id: u64, cx: &mut Context<Self>) {
        self.end_analysis(tab_id, request_id, Err(Interruption::Stopped), cx);
    }

    fn end_analysis(
        &mut self,
        tab_id: u64,
        request_id: u64,
        result: Result<Breakdown, Interruption>,
        cx: &mut Context<Self>,
    ) {
        let Some(listing) = self.tabs.end_analysis(tab_id, request_id) else {
            return;
        };
        let replaced = result.is_ok();
        let analysis = listing.analysis_mut().unwrap();
        analysis.finish(result);
        if replaced {
            Self::order_analysis(tab_id, analysis, cx);
            self.read_analysis_files(tab_id, cx);
        }
        cx.notify();
    }

    pub(super) fn order_analysis(tab: u64, analysis: &mut Analysis, cx: &mut Context<Self>) {
        analysis.reorder(|order| {
            cx.spawn(async move |view, cx| {
                let rows = cx
                    .background_executor()
                    .spawn(async move { order.sorted() })
                    .await;
                let _ = view.update(cx, |this, cx| {
                    if let Some(analysis) = this
                        .tabs
                        .listing_mut(tab)
                        .and_then(listing::Listing::analysis_mut)
                    {
                        analysis.accept_order(rows);
                        cx.notify();
                    }
                });
            })
        });
    }

    pub(crate) fn sort_analysis(&mut self, metric: Metric, cx: &mut Context<Self>) {
        let tab = self.tabs.active_id();
        if let Some(a) = self.analysis_mut()
            && let Some(tree) = a.tree_mut()
        {
            tree.toggle_sort(metric);
            a.tree_focus = false;
            Self::order_analysis(tab, a, cx);
            cx.notify();
        }
    }

    fn read_analysis_files(&mut self, tab: u64, cx: &mut Context<Self>) {
        let Some(analysis) = self
            .tabs
            .listing_mut(tab)
            .and_then(listing::Listing::analysis_mut)
        else {
            return;
        };
        let Some((request, scope, detail)) = analysis.file_request() else {
            return;
        };
        let reply = (self.host.analysis_files)(detail);
        analysis.read_files(cx.spawn(async move |view, cx| {
            let files =
                reply
                    .recv()
                    .await
                    .unwrap_or(Err(crate::index::analysis::files::Failure::Read(
                        DirectoryError::Io,
                    )));
            let _ = view.update(cx, |this, cx| {
                if let Some(analysis) = this
                    .tabs
                    .listing_mut(tab)
                    .and_then(listing::Listing::analysis_mut)
                    && analysis.accept_files(request, scope, files)
                {
                    Self::order_analysis(tab, analysis, cx);
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn analysis_scope(
        &mut self,
        scope: Option<Node>,
        from_tree: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(analysis) = self.analysis_mut() else {
            return;
        };
        analysis.tree_focus = from_tree && !analysis.compact_tree;
        analysis.compact_tree = false;
        self.navigate_analysis(scope, !from_tree, cx);
    }

    fn navigate_analysis(&mut self, scope: Option<Node>, expand: bool, cx: &mut Context<Self>) {
        let tab = self.tabs.active_id();
        if let Some(analysis) = self.analysis_mut()
            && analysis.navigate(scope, expand)
        {
            Self::order_analysis(tab, analysis, cx);
            self.read_analysis_files(tab, cx);
        }
        cx.notify();
    }

    pub(crate) fn analysis_up(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = self.active().analysis().and_then(Analysis::tree)
            && tree.can_go_up()
        {
            self.analysis_scope(tree.scope.and_then(|id| tree.parent(id)), false, cx);
        }
    }

    pub(super) fn analysis_cursor(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(analysis) = self.analysis_mut() else {
            return false;
        };
        if matches!(key, "up" | "down" | "home" | "end" | "pageup" | "pagedown")
            || (analysis.tree_focus && matches!(key, "left" | "right"))
        {
            if let Some(folder) = analysis.move_cursor(key) {
                self.navigate_analysis(Some(folder), false, cx);
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn analysis_open(
        &mut self,
        entry: Entry,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = self.active().analysis().and_then(Analysis::tree) else {
            return;
        };
        let path = match entry {
            Entry::Folder(id) if !reveal => {
                self.analysis_scope(Some(id), false, cx);
                return;
            }
            Entry::Folder(id) => tree.path(id),
            Entry::File(index) => {
                let (Some(scope), Some(file)) = (tree.scope, tree.files.get(index)) else {
                    return;
                };
                tree.path(scope).join(&file.name)
            }
            Entry::Direct => {
                let Some(scope) = tree.scope else {
                    return;
                };
                self.dispatch(
                    Action::OpenTab(crate::filesystem::location(&tree.path(scope))),
                    window,
                    cx,
                );
                return;
            }
        };
        if platform::parent(&path).is_none() {
            self.dispatch(
                Action::OpenTab(crate::filesystem::location(&path)),
                window,
                cx,
            );
        } else {
            self.reveal_hit(
                crate::search::Hit {
                    path,
                    directory: matches!(entry, Entry::Folder(_)),
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn analysis_enter(
        &mut self,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.analysis_mut().and_then(|a| a.activate(reveal)) {
            self.analysis_open(entry, reveal, window, cx);
        }
        cx.notify();
    }

    pub(super) fn activate_analysis(&mut self, opened: bool, cx: &mut Context<Self>) {
        if opened {
            self.scan_analysis(self.tabs.active_id(), false, cx);
        } else if let Some((tab, listing)) = self.tabs.pair_mut(self.tabs.active_id())
            && let (Some(session), Some(analysis)) = (tab.analysis(), listing.analysis_mut())
        {
            analysis.restore(&session.folders);
            self.sync_usage(self.tabs.active_id(), cx);
        }
    }

    pub(crate) fn rescan(&mut self, cx: &mut Context<Self>) {
        self.scan_analysis(self.tabs.active_id(), true, cx);
    }

    pub(crate) fn replace_analysis(
        &mut self,
        change: drift_core::v1::ReplaceAnalysis,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let id = change.tab_id;
        self.tabs.replace_analysis(change)?;
        if self.tabs.active_id() == id {
            self.retire_listing_inputs();
        }
        self.scan_analysis(id, false, cx);
        self.remember_tabs(cx);
        cx.notify();
        Some(())
    }

    fn scan_analysis(&mut self, tab: u64, force_rescan: bool, cx: &mut Context<Self>) {
        let Some(session) = self.tabs.state().tab(tab).and_then(|t| t.analysis()) else {
            return;
        };
        if session.request_id != 0 {
            return;
        }
        let Some(reports) = Analysis::prepare(&session.folders) else {
            return self.notify(Notice::Error(text::FOLDER_READ_ERROR), cx);
        };
        let folders = session.folders.clone();
        let Some(request_id) = self.tabs.start_analysis(tab) else {
            return;
        };
        let list = self.tabs.listing_mut(tab).unwrap();
        list.usage_read = None;
        list.usage_source = None;
        let request = AnalyzeFolders {
            request_id,
            folders,
            force_rescan,
        };
        let events = (self.host.analyze)(request.clone());
        let scan = request.clone();
        let task = cx.spawn(async move |view, cx| {
            let result =
                Analysis::collect(scan, events, cx.background_executor().clone(), |update| {
                    view.update(cx, |this, cx| {
                        let analysis = this.tabs.pending_analysis(tab, request_id)?;
                        let (sizes, changed) = analysis.accept(update);
                        if changed {
                            Self::order_analysis(tab, analysis, cx);
                        }
                        if let Some(sizes) = sizes {
                            if let Some(cache) = &mut this.host.size_cache {
                                cache.save(&sizes);
                            }
                            this.apply_measurements(sizes, cx);
                        }
                        cx.notify();
                        Some(())
                    })
                    .is_ok_and(|accepted| accepted.is_some())
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.end_analysis(tab, request_id, result, cx)
            });
        });
        self.tabs
            .pending_analysis(tab, request_id)
            .expect("started analysis")
            .begin(&request, reports, task);
    }

    fn apply_measurements(&mut self, sizes: listing::FolderSizes, cx: &mut Context<Self>) {
        let mut sorted = Vec::new();
        for (id, list) in self.tabs.entries() {
            if list.is_directory() && !sizes.for_parent(&list.folder_key).is_empty() {
                list.column_metrics.set(None);
                if list.sort.column == Column::Size {
                    sorted.push(id);
                }
            }
        }
        self.folder_sizes.merge(sizes);
        for id in sorted {
            self.refresh_size_order(id, cx);
        }
    }

    pub(super) fn refresh_size_order(&mut self, id: u64, cx: &mut Context<Self>) {
        // While a sort is running, only replace its input snapshot. On
        // completion the latest snapshot gets one follow-up sort.
        let list = self.tabs.listing_mut(id).unwrap();
        if list.sorting.is_some() {
            list.capture_sizes(&self.folder_sizes);
        } else {
            self.resort(id, cx);
        }
    }
}
