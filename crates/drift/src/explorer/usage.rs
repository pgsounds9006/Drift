//! Passive usage belongs to one listing and one published index generation.
//! A new location, a manual scan or a retired source drops the pending read.
use super::Explorer;
use crate::{
    filesystem,
    index::manager::Service,
    listing::{Column, Sizes, analysis::Analysis},
};
use gpui_kit::Context;

async fn receive<T>(reply: async_channel::Receiver<T>) -> Option<T> {
    // GPUI's deterministic test scheduler only accepts wakes on the test
    // thread. Join the native read there before scheduling UI work.
    #[cfg(test)]
    return reply.recv_blocking().ok();
    #[cfg(not(test))]
    reply.recv().await.ok()
}

impl Explorer {
    pub(super) fn sync_usage_sources(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .tabs
            .entries()
            .filter(|(id, list)| *id == self.tabs.active_id() || list.usage_source.is_some())
            .map(|(id, _)| id)
            .collect();
        for id in ids {
            self.sync_usage(id, cx);
        }
    }

    pub(super) fn sync_usage(&mut self, id: u64, cx: &mut Context<Self>) {
        let active = self.tabs.active_id() == id;
        let Some((tab, list)) = self.tabs.pair_mut(id) else {
            return;
        };
        let path = if let Some(analysis) = list.analysis() {
            if !analysis.waiting() {
                return;
            }
            analysis.reports().first().map(|report| report.path.clone())
        } else if list.is_directory() && list.showing_current_scan() && tab.snapshot().is_some() {
            tab.location().and_then(filesystem::path)
        } else {
            None
        };
        let Some(path) = path else { return };
        let source = cx
            .try_global::<Service>()
            .and_then(|service| service.state().usage_source(&path));
        if list.usage_source == source {
            return;
        }
        // Withdraw stale values everywhere, but don't wake background
        // locations for each new generation. Activation will read them.
        let source = source.filter(|_| active);
        list.usage_source = source.clone();
        list.usage_read = None;
        if let Some(session) = tab.analysis() {
            if let Some(source) = source
                && let Some(reply) = source.clone().restore(id, session.folders.clone())
            {
                list.usage_read = Some(cx.spawn(async move |view, cx| {
                    let Some(restored) = receive(reply).await else {
                        return;
                    };
                    let tree = cx
                        .background_executor()
                        .spawn(async move { Analysis::restored_tree(restored) })
                        .await;
                    let Some(tree) = tree else { return };
                    let _ = view.update(cx, |this, cx| {
                        if let Some(list) = this.tabs.listing_mut(id)
                            && list.usage_source.as_ref() == Some(&source)
                            && list.usage_read.is_some()
                            && let Some(analysis) = list.analysis_mut()
                            && analysis.accept_restored(tree)
                        {
                            Self::order_analysis(id, analysis, cx);
                            list.usage_source = None;
                            cx.notify();
                        }
                    });
                }));
            }
            return;
        }

        let scan = list.scan_id;
        if let Some(source) = source {
            let reply = source.clone().totals(path);
            list.usage_read = Some(cx.spawn(async move |view, cx| {
                let Some(totals) = receive(reply).await else {
                    return;
                };
                let sizes = cx
                    .background_executor()
                    .spawn(async move { Sizes::indexed(totals) })
                    .await;
                let _ = view.update(cx, |this, cx| {
                    if this.tabs.listing(id).is_some_and(|list| {
                        list.scan_id == scan && list.usage_source.as_ref() == Some(&source)
                    }) {
                        this.replace_indexed_sizes(id, sizes, cx);
                    }
                });
            }));
        }
        self.replace_indexed_sizes(id, Sizes::default(), cx);
    }

    fn replace_indexed_sizes(&mut self, id: u64, sizes: Sizes, cx: &mut Context<Self>) {
        let list = self.tabs.listing_mut(id).unwrap();
        if sizes.is_empty() && list.indexed_sizes.is_empty() {
            return;
        }
        list.indexed_sizes = sizes;
        list.column_metrics.set(None);
        if list.sort.column == Column::Size {
            self.refresh_size_order(id, cx);
        }
        cx.notify();
    }
}
