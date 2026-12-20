use std::collections::{HashMap, HashSet};

use super::{Explorer, Listing, Rows};
use drift_core::v1::{
    EntrySelection, RestoreSelection, SelectionBookmark, SelectionKeys,
    selection_restore_result::Outcome,
};
use gpui_kit::{Context, ScrollStrategy, Task};

#[derive(Default)]
pub(crate) struct History {
    cursor: u32,
    visits: HashMap<u32, Task<Visit>>,
    pending: Option<Task<Visit>>,
    restoring: Option<Task<()>>,
    retired: HashSet<u64>,
}

struct Visit {
    visible: SelectionBookmark,
    original: Option<SelectionBookmark>,
    top: usize,
}

fn capture(rows: &Rows, selection: EntrySelection) -> SelectionBookmark {
    if selection.ordinals.is_empty() && selection.anchor.is_none() && selection.cursor.is_none() {
        return SelectionBookmark::default();
    }
    let mut source = SelectionKeys {
        request_id: selection.request_id,
        ..Default::default()
    };
    for row in rows.iter() {
        if !selection.contains(row.ordinal)
            && selection.anchor != Some(row.ordinal)
            && selection.cursor != Some(row.ordinal)
        {
            continue;
        }
        if let Some(identity) = &row.identity {
            if source.folder_key.is_empty() {
                source.folder_key.clone_from(&identity.folder_key);
            }
            if source.folder_key == identity.folder_key && !identity.entry_key.is_empty() {
                source
                    .by_ordinal
                    .insert(row.ordinal, identity.entry_key.clone());
            }
        }
    }
    SelectionBookmark {
        selection: Some(selection),
        source: Some(source),
    }
}

fn restore(bookmark: SelectionBookmark, rows: &Rows, request_id: u64) -> Option<EntrySelection> {
    let source = bookmark.source.as_ref()?;
    if source.folder_key.is_empty() || source.by_ordinal.is_empty() {
        return None;
    }
    let wanted: HashSet<_> = source.by_ordinal.values().collect();
    let mut target = SelectionKeys {
        request_id,
        ..Default::default()
    };
    for row in rows.iter() {
        let Some(identity) = &row.identity else {
            continue;
        };
        if !wanted.contains(&identity.entry_key) {
            continue;
        }
        if target.folder_key.is_empty() {
            target.folder_key.clone_from(&identity.folder_key);
        }
        if target.folder_key != identity.folder_key {
            return None;
        }
        target
            .by_ordinal
            .insert(row.ordinal, identity.entry_key.clone());
    }
    let result = RestoreSelection {
        bookmark: Some(bookmark),
        target: Some(target),
    }
    .resolve();
    match result.outcome? {
        Outcome::Restored(selection) => Some(selection),
        Outcome::Failed(_) => None,
    }
}

impl Listing {
    // Moving to a fresh location discards forward history. Repeated visits to
    // the same path are separate slots, just like the core's navigation history.
    pub(crate) fn discard_forward(&mut self) {
        self.history
            .visits
            .retain(|&slot, _| slot <= self.history.cursor);
    }

    pub(crate) fn start_request(
        &mut self,
        request_id: u64,
        cursor: u32,
        reset: bool,
        cx: &Context<Explorer>,
    ) {
        self.cancel_restore();
        let mut history = std::mem::take(&mut self.history);
        if self.displayed_request != 0 && self.displayed_request == self.request_id {
            let rows = self.source().clone();
            let mut visible = self.selection.clone();
            let mut original = self.filter.as_ref().map(|f| f.original_selection.clone());
            let mut scroll = &self.scroll;
            if reset && let Some(filter) = &self.filter {
                visible = filter.original_selection.clone();
                original = None;
                scroll = &filter.original_scroll;
            }
            let top = scroll.0.borrow().base_handle.top_item();
            history.visits.insert(
                history.cursor,
                cx.background_executor().spawn(async move {
                    Visit {
                        visible: capture(&rows, visible),
                        original: original.map(|selection| capture(&rows, selection)),
                        top,
                    }
                }),
            );
        }
        // A new location changes the target. A reload suspends the selection
        // until its identities have been checked against the new listing.
        if history.cursor != cursor || self.displayed_request != 0 {
            self.revision += 1;
        }
        history.cursor = cursor;
        history.pending = history.visits.remove(&cursor);
        if reset {
            *self = Self {
                revision: self.revision,
                sort: self.sort,
                ..Default::default()
            };
        }
        self.history = history;
        self.request_id = request_id;
        self.pending = Default::default();
        self.reveal = None;
        self.reset_selection();
    }

    pub(crate) fn cancel_restore(&mut self) {
        if self.restoring_selection() {
            self.revision += 1;
        }
        self.history.pending = None;
        self.history.restoring = None;
        self.history.retired = HashSet::new();
    }

    pub(super) fn restoring_selection(&self) -> bool {
        self.history.pending.is_some() || self.history.restoring.is_some()
    }

    // Directory patches can retire some ordinals while the worker is matching.
    // Other members of the restored selection remain valid in this request.
    pub(super) fn retire(&mut self, removed: &HashSet<u64>) {
        if self.history.restoring.is_some() {
            self.history.retired.extend(removed);
        }
    }

    pub(crate) fn finish_request(&mut self, id: u64, cx: &mut Context<Explorer>) {
        let Some(pending) = self.history.pending.take() else {
            return;
        };
        let request = self.displayed_request;
        let cursor = self.history.cursor;
        let rows = self.source().clone();
        self.history.restoring = Some(cx.spawn(async move |this, cx| {
            let (visible, original, top) = cx
                .background_executor()
                .spawn(async move {
                    let visit = pending.await;
                    (
                        restore(visit.visible, &rows, request),
                        visit
                            .original
                            .and_then(|selection| restore(selection, &rows, request)),
                        visit.top,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.listings.get_mut(&id) else {
                    return;
                };
                if view.request_id != request
                    || view.displayed_request != request
                    || view.history.cursor != cursor
                    || view.history.restoring.is_none()
                {
                    return;
                }
                view.history.restoring = None;
                view.revision += 1;
                let retired = std::mem::take(&mut view.history.retired);
                if let Some(mut selection) = visible {
                    selection.forget(&retired);
                    view.commit_selection(selection);
                }
                if let Some(filter) = &mut view.filter
                    && let Some(mut original) = original
                {
                    original.forget(&retired);
                    filter.original_selection = original;
                }
                if top > 0 {
                    view.scroll.scroll_to_item_strict(
                        top.min(view.source().len().saturating_sub(1)),
                        ScrollStrategy::Top,
                    );
                }
                cx.notify();
            });
        }));
    }
}
