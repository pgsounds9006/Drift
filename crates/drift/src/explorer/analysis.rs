//! Session-bound requests. The tab owns cancellation and the listing owns
//! interaction state. Only a complete set of roots can publish a result.
use super::*;
use crate::{
    listing::analysis::{Analysis, Breakdown, reports},
    platform,
};
use drift_core::v1::{
    AnalysisResult, AnalysisTargets, AnalyzeFolders, DirectoryError, EndAnalysis, ItemKind,
    ItemTarget, folder_analysis_event::Update,
};
fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Explorer {
    pub(super) fn restore_folder_sizes(&self, cx: &mut Context<Self>) {
        let Some(cache) = &self.host.size_cache else {
            return;
        };
        let loading = cx.background_executor().spawn(cache.load());
        cx.spawn(async move |view, cx| {
            let sizes = loading.await;
            let _ = view.update(cx, |this, cx| {
                let mut sorted = Vec::new();
                for (&id, list) in &this.listings {
                    if list.is_directory() && !sizes.for_parent(&list.folder_key).is_empty() {
                        list.column_metrics.set(None);
                        if list.sort.column == Column::Size {
                            sorted.push(id);
                        }
                    }
                }
                this.folder_sizes.merge(sizes);
                for id in sorted {
                    this.resort(id, cx);
                }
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
        self.listings
            .get_mut(&self.session.active_tab_id)?
            .analysis_mut()
    }

    fn request_view(&mut self, tab: u64, request: u64) -> Option<&mut Analysis> {
        if self.session.tab(tab)?.analysis()?.request_id != request {
            return None;
        }
        self.listings.get_mut(&tab)?.analysis_mut()
    }

    pub(crate) fn stop_analysis(&mut self, cx: &mut Context<Self>) {
        let tab = self.session.active_tab_id;
        let Some(a) = self.analysis_mut().filter(|a| a.running()) else {
            return;
        };
        a.stopped = true;
        let request = a.request_id;
        self.end_analysis(tab, request, cx);
    }

    fn end_analysis(&mut self, tab_id: u64, request_id: u64, cx: &mut Context<Self>) {
        if self
            .reduce(Action::EndAnalysis(EndAnalysis { tab_id, request_id }))
            .is_none()
        {
            return;
        }
        self.listings
            .get_mut(&tab_id)
            .unwrap()
            .analysis_mut()
            .unwrap()
            .finish();
        cx.notify();
    }

    // A resumed analysis has targets but no live request, result or permission
    // to start traversing the source on activation.
    pub(super) fn activate_analysis(&mut self, opened: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.active_tab().and_then(|t| t.analysis()) else {
            return;
        };
        if opened {
            self.scan_analysis(false, cx);
        } else if self
            .active()
            .analysis()
            .is_some_and(|a| a.reports.is_empty())
        {
            let items = reports(&session.folders);
            self.analysis_mut().unwrap().reports = items;
        }
    }

    fn begin_analysis(&mut self) -> Option<(u64, u64)> {
        let id = self.session.active_tab_id;
        self.reduce(Action::StartAnalysis(id))?;
        let request = self.session.tab(id)?.analysis()?.request_id;
        let a = self.analysis_mut()?;
        a.request_id = request;
        a.stopped = false;
        a.error = None;
        Some((id, request))
    }

    pub(crate) fn rescan(&mut self, cx: &mut Context<Self>) {
        self.scan_analysis(true, cx);
    }

    fn scan_analysis(&mut self, force_rescan: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.active_tab().and_then(|t| t.analysis()) else {
            return;
        };
        if session.request_id != 0 {
            return;
        }
        let folders = session.folders.clone();
        let items = reports(&folders);
        if items.is_empty() || items.len() != folders.len() {
            return self.notify(Notice::Error(text::FOLDER_READ_ERROR), cx);
        }
        let Some((tab, id)) = self.begin_analysis() else {
            return;
        };
        let a = self.analysis_mut().unwrap();
        a.reports = items;
        a.visited = 0;
        a.completed = 0;
        let started_unix_ms = now_ms();
        let rx = match (self.host.analyze)(AnalyzeFolders {
            request_id: id,
            folders: folders.clone(),
            force_rescan,
        }) {
            Ok(rx) => rx,
            Err(_) => return self.end_analysis(tab, id, cx),
        };
        let task = cx.spawn(async move |view, cx| {
            let mut roots = Vec::new();
            let mut index = 0;
            while let Ok(event) = rx.recv().await {
                if event.request_id != id || event.target_index as usize != index {
                    continue;
                }
                let result = match event.update {
                    Some(Update::Progress(batch)) => {
                        let sizes = if batch.measurements.is_empty() {
                            None
                        } else {
                            Some(
                                cx.background_executor()
                                    .spawn(async move {
                                        listing::FolderSizes::from_measurements(batch.measurements)
                                    })
                                    .await,
                            )
                        };
                        let accepted = view.update(cx, |this, cx| {
                            let a = this.request_view(tab, id)?;
                            a.visited = a.visited.max(batch.visited);
                            if let Some(sizes) = sizes {
                                this.apply_measurements(sizes);
                            }
                            cx.notify();
                            Some(())
                        });
                        if !matches!(accepted, Ok(Some(()))) {
                            return;
                        }
                        continue;
                    }
                    Some(Update::Cancelled(_)) => {
                        let _ = view.update(cx, |this, cx| {
                            if let Some(a) = this.request_view(tab, id) {
                                a.stopped = true;
                                this.end_analysis(tab, id, cx);
                            }
                        });
                        return;
                    }
                    Some(Update::Tree(root)) if root.target.as_ref() == Some(&folders[index]) => {
                        // Check every node once, off the UI thread, before exposing even the root.
                        cx.background_executor()
                            .spawn(async move {
                                root.valid_tree().then_some(root).ok_or(DirectoryError::Io)
                            })
                            .await
                    }
                    Some(Update::Failed(reason)) => {
                        Err(DirectoryError::known(reason).unwrap_or(DirectoryError::Io))
                    }
                    _ => Err(DirectoryError::Io),
                };
                let summary = result.map(|root| {
                    let size = root.nodes[0].size.clone().unwrap();
                    roots.push(root);
                    size
                });
                let accepted = view.update(cx, |this, cx| {
                    let a = this.request_view(tab, id)?;
                    a.reports[index].result = Some(summary);
                    a.visited = 0;
                    a.completed += 1;
                    cx.notify();
                    Some(())
                });
                if !matches!(accepted, Ok(Some(()))) {
                    return;
                }
                index += 1;
                if index == folders.len() {
                    break;
                }
            }
            // A partial scan may update the size cache but cannot replace a
            // previously completed tree in this tab.
            let finished = if roots.len() == folders.len() {
                cx.background_executor()
                    .spawn(async move {
                        let result = AnalysisResult {
                            request_id: id,
                            started_unix_ms,
                            finished_unix_ms: now_ms().max(started_unix_ms),
                            roots,
                        };
                        Some(Breakdown::new(result))
                    })
                    .await
            } else {
                None
            };
            let _ = view.update(cx, |this, cx| {
                let Some(a) = this.request_view(tab, id) else {
                    return;
                };
                if let Some(tree) = finished {
                    a.tree = Some(tree);
                } else if a.tree.is_some() {
                    a.error = Some(text::FOLDER_READ_ERROR);
                }
                this.end_analysis(tab, id, cx);
            });
        });
        self.analysis_mut().unwrap().task = Some(task);
    }

    fn apply_measurements(&mut self, sizes: listing::FolderSizes) {
        for list in self.listings.values() {
            if !sizes.for_parent(&list.folder_key).is_empty() {
                list.column_metrics.set(None);
            }
        }
        if let Some(cache) = &mut self.host.size_cache {
            cache.save(&sizes);
        }
        self.folder_sizes.merge(sizes);
    }
}
