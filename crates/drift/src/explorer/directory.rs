use super::Explorer;
use crate::{
    feedback::Notice,
    filesystem,
    listing::{self, Column, Listing, Rows, ScanId, SnapshotId},
    localization::text,
};
use drift_core::v1::{DirectoryError, DirectoryEvent, ListDirectory, directory_event::Update};
use futures_util::future::{Either, select};
use gpui_kit::Context;
use std::time::Duration;

impl Explorer {
    pub(super) fn load(&mut self, id: u64, request: ListDirectory, cx: &mut Context<Self>) {
        let request_id = ScanId(request.request_id);
        let key = request
            .location
            .as_ref()
            .and_then(filesystem::path)
            .map(|path| {
                self.tree.opening(&path);
                crate::platform::path_key(&path)
            })
            .unwrap_or_default();
        let (tab, view) = self.tabs.pair_mut(id).unwrap();
        view.start_request(request_id, tab, cx);
        if tab.is_trash() {
            return self.load_trash(id, request_id, cx);
        }
        view.waiting_for_folder = false;
        view.folder_key = key;
        // start_request resets the listing on navigation. On a reload keep
        // the identity-keyed sizes for the old rows and all incoming batches.
        view.usage_read = None;
        view.sort = self.settings.sort_for(&view.folder_key);
        view.capture_sizes(&self.folder_sizes);
        view.visit_started = None;
        let rx = match self.host.list_items(request) {
            Ok(rx) => rx,
            Err(error) => return self.receive(id, request_id, 1, Err(error), cx),
        };

        view.scan = Some(cx.spawn(async move |this, cx| {
            let mut rows = Rows::default();
            let mut sequence = 0;
            loop {
                sequence += 1;
                // A slow read is still valid. Only a user retry replaces it.
                let read = std::pin::pin!(rx.recv());
                let delay = cx.background_executor().timer(Duration::from_secs(3));
                let batch = match select(read, std::pin::pin!(delay)).await {
                    Either::Left((batch, _)) => batch,
                    Either::Right((_, pending)) => {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(view) = this.tabs.listing_mut(id)
                                && view.scan_id == Some(request_id)
                            {
                                view.waiting_for_folder = true;
                                if this.tabs.active_id() == id {
                                    cx.notify();
                                }
                            }
                        });
                        pending.await
                    }
                }
                .unwrap_or(Err(DirectoryError::Io));
                let batch = match batch {
                    Ok(batch) if batch.request_id == request_id.0 => batch,
                    Ok(_) => continue,
                    Err(error) => {
                        let _ = this.update(cx, |this, cx| {
                            this.receive(id, request_id, sequence, Err(error), cx)
                        });
                        break;
                    }
                };
                let mut entries = batch.entries;
                loop {
                    let Ok(Some(order)) = this.read_with(cx, |this, _| {
                        this.tabs
                            .listing(id)
                            .filter(|v| v.scan_id == Some(request_id))
                            .map(Listing::directory_order)
                    }) else {
                        return;
                    };
                    let snapshot = order.clone();
                    let next = cx
                        .background_executor()
                        .spawn(async move { listing::append_sorted(rows, entries, order) })
                        .await;
                    rows = match next {
                        Ok(rows) => rows,
                        Err(error) => {
                            let _ = this.update(cx, |this, cx| {
                                this.receive(id, request_id, sequence, Err(error), cx)
                            });
                            return;
                        }
                    };
                    let published = this.update(cx, |this, cx| {
                        if this
                            .tabs
                            .listing(id)
                            .is_some_and(|v| !snapshot.matches(&v.directory_order()))
                        {
                            return false;
                        }
                        this.receive(
                            id,
                            request_id,
                            sequence,
                            Ok((rows.clone(), batch.complete)),
                            cx,
                        );
                        true
                    });
                    if !matches!(published, Ok(false)) {
                        break;
                    }
                    entries = Vec::new();
                }
                if batch.complete {
                    break;
                }
            }
        }));
    }

    fn receive(
        &mut self,
        id: u64,
        request_id: ScanId,
        sequence: u64,
        payload: Result<(Rows, bool), DirectoryError>,
        cx: &mut Context<Self>,
    ) {
        let update = match &payload {
            Ok((rows, complete)) => {
                let snapshot = self.tabs.snapshot(rows.len());
                if *complete {
                    Update::Completed(snapshot)
                } else {
                    Update::Progress(snapshot)
                }
            }
            Err(error) => Update::Failed((*error).into()),
        };
        let reply = DirectoryEvent {
            request_id: request_id.0,
            sequence,
            update: Some(update),
        };
        let accepted = self.tabs.accept_directory(reply);
        if accepted
            && payload.is_ok()
            && let Some(started) = self
                .tabs
                .listing_mut(id)
                .and_then(|view| view.visit_started.take())
        {
            self.record_visit(id, started, cx);
        }
        let active = self.tabs.active_id() == id;
        if accepted && let Some(view) = self.tabs.listing_mut(id) {
            view.sorting = None;
            view.waiting_for_folder = false;
            let replaced = view.displayed != SnapshotId::Scan(request_id) || payload.is_err();
            if replaced {
                view.begin_snapshot(SnapshotId::Scan(request_id));
            }
            let complete = matches!(payload, Ok((_, true)));
            let finished = complete || payload.is_err();
            if payload.is_err() {
                view.cancel_restore();
                view.usage_read = None;
                view.usage_source = None;
                view.indexed_sizes = Default::default();
                view.size_order = Default::default();
            }
            view.set_rows(payload.map(|(rows, _)| rows).unwrap_or_default(), id, cx);
            if complete && view.reveal.is_none() {
                view.finish_request(id, cx);
            }
            if complete && !view.filtering() && view.reveal.is_some() && !view.reveal_if_present() {
                view.reveal = None;
                if active && view.filter().is_none() {
                    self.notify(Notice::Error(text::SEARCH_HIT_MISSING), cx);
                }
            }
            if replaced && active {
                self.retire_listing_inputs();
            }
            if complete && active {
                self.flush_directory(cx);
            }
            if complete {
                self.sync_usage(id, cx);
            }
            if finished {
                self.plan_checks(cx);
                cx.emit(super::ListingEvent::DirectoryPublished(id));
            }
            cx.notify();
        }
    }

    pub fn sort(&mut self, column: Column, cx: &mut Context<Self>) {
        let id = self.tabs.active_id();
        let view = self.tabs.listing_mut(id).unwrap();
        view.sort.toggle(column);
        self.settings.folders.set_sort(&view.folder_key, view.sort);
        self.resort(id, cx);
    }

    pub(crate) fn resort(&mut self, id: u64, cx: &mut Context<Self>) {
        let (tab, view) = self.tabs.pair_mut(id).unwrap();
        view.capture_sizes(&self.folder_sizes);
        let order = view.directory_order();
        let snapshot = order.clone();
        let rows = view.unfiltered_rows().clone();
        let source = tab.snapshot();
        view.sorting = Some(cx.spawn(async move |this, cx| {
            let sorted = cx
                .background_executor()
                .spawn(async move { listing::sorted(rows, order) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let current = this.tabs.state().tab(id);
                if current.is_some_and(|tab| tab.snapshot() == source)
                    && let Some(view) = this.tabs.listing_mut(id)
                    && view.sort == snapshot.sort
                {
                    view.sorting = None;
                    if snapshot.matches(&view.directory_order()) {
                        view.set_rows(sorted, id, cx);
                        cx.notify();
                    } else {
                        // A newer size snapshot already superseded this order.
                        this.resort(id, cx);
                    }
                }
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
impl Explorer {
    // Deliver one final snapshot before the test executor runs the filter.
    pub(crate) fn receive_test_snapshot(
        &mut self,
        request: u64,
        rows: Rows,
        cx: &mut Context<Self>,
    ) {
        self.receive(
            self.tabs.active_id(),
            ScanId(request),
            1,
            Ok((rows, true)),
            cx,
        );
    }
}
