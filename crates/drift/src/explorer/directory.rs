use super::*;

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
        let view = self.listings.get_mut(&id).unwrap();
        let tab = self.session.tabs.iter().find(|tab| tab.id == id).unwrap();
        view.start_request(request_id, tab, cx);
        if tab.is_trash() {
            return self.load_trash(id, request_id, cx);
        }
        view.waiting_for_folder = false;
        view.folder_key = key;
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
                            if let Some(view) = this.listings.get_mut(&id)
                                && view.scan_id == Some(request_id)
                            {
                                view.waiting_for_folder = true;
                                if this.session.active_tab_id == id {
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
                        this.listings
                            .get(&id)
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
                            .listings
                            .get(&id)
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

    pub(super) fn snapshot(&mut self, count: usize) -> SnapshotRef {
        self.next_snapshot += 1;
        SnapshotRef {
            id: self.next_snapshot,
            entry_count: count as u64,
        }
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
                let snapshot = self.snapshot(rows.len());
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
        let accepted = self.reduce(Action::Directory(reply)).is_some();
        if accepted
            && payload.is_ok()
            && let Some(started) = self
                .listings
                .get_mut(&id)
                .and_then(|view| view.visit_started.take())
        {
            self.record_visit(id, started, cx);
        }
        if accepted && let Some(view) = self.listings.get_mut(&id) {
            view.sorting = None;
            view.waiting_for_folder = false;
            if view.displayed != SnapshotId::Scan(request_id) || payload.is_err() {
                view.begin_snapshot(SnapshotId::Scan(request_id));
                if self.session.active_tab_id == id {
                    self.area = None;
                    if self
                        .rename
                        .as_ref()
                        .is_some_and(|edit| edit.tree_item.is_none())
                    {
                        self.rename = None;
                    }
                }
                if self.session.active_tab_id == id
                    && self
                        .menu_session
                        .as_ref()
                        .is_some_and(|menu| menu.row_targets.is_some())
                {
                    self.menu_session = None;
                }
            }
            let complete = matches!(payload, Ok((_, true)));
            let finished = complete || payload.is_err();
            if payload.is_err() {
                view.cancel_restore();
            }
            view.set_rows(payload.map(|(rows, _)| rows).unwrap_or_default(), id, cx);
            if complete && view.reveal.is_none() {
                view.finish_request(id, cx);
            }
            if complete && !view.filtering() && view.reveal.is_some() && !view.reveal_if_present() {
                view.reveal = None;
                if self.session.active_tab_id == id && view.filter().is_none() {
                    self.notify(Notice::Error(text::SEARCH_HIT_MISSING), cx);
                }
            }
            if complete && id == self.session.active_tab_id {
                self.flush_directory(cx);
            }
            if finished {
                self.plan_checks(cx);
            }
            cx.notify();
        }
    }

    pub fn sort(&mut self, column: Column, cx: &mut Context<Self>) {
        let id = self.session.active_tab_id;
        let view = self.listings.get_mut(&id).unwrap();
        view.sort.toggle(column);
        self.settings.folders.set_sort(&view.folder_key, view.sort);
        self.resort(id, cx);
    }

    pub(crate) fn resort(&mut self, id: u64, cx: &mut Context<Self>) {
        let view = self.listings.get_mut(&id).unwrap();
        view.capture_sizes(&self.folder_sizes);
        let order = view.directory_order();
        let sort = order.sort;
        let rows = view.unfiltered_rows().clone();
        let source = self
            .session
            .tabs
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .snapshot();
        view.sorting = Some(cx.spawn(async move |this, cx| {
            let sorted = cx
                .background_executor()
                .spawn(async move { listing::sorted(rows, order) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let current = this.session.tabs.iter().find(|tab| tab.id == id);
                if current.is_some_and(|tab| tab.snapshot() == source)
                    && let Some(view) = this.listings.get_mut(&id)
                    && view.sort == sort
                {
                    view.sorting = None;
                    view.set_rows(sorted, id, cx);
                    cx.notify();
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
            self.session.active_tab_id,
            ScanId(request),
            1,
            Ok((rows, true)),
            cx,
        );
    }
}
