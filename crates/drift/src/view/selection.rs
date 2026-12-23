use super::*;
use crate::listing::Listing;
use drift_core::v1::{
    EntryPress, EntrySelection, SelectionInput, entry_drag::Intent, selection_input::Mode,
};

pub(crate) struct SelectionArea {
    origin: crate::listing::ListingOrigin,
    // The anchor belongs to the list. The pointer stays in the window when
    // the wheel scrolls the list underneath it.
    start: Point<Pixels>,
    pointer: Point<Pixels>,
    offset: Point<Pixels>,
    bounds: Bounds<Pixels>,
    base: EntrySelection,
    preview: EntrySelection,
    mode: Mode,
}

impl SelectionArea {
    pub(crate) fn forget(&mut self, removed: &std::collections::HashSet<u64>) {
        self.base.forget(removed);
        self.preview.forget(removed);
    }

    fn update(&mut self, at: Point<Pixels>, listing: &Listing, pending_click: bool) -> bool {
        let scroll = &listing.scroll.0.borrow().base_handle;
        let viewport = scroll.bounds();
        self.pointer = at;
        self.offset = scroll.offset();
        let end =
            at.clamp(&viewport.origin, &viewport.bottom_right()) - viewport.origin - self.offset;
        let area = Bounds::from_corners(self.start.min(&end), self.start.max(&end));
        let dragging = area.size.height >= px(3.) || area.size.width >= px(3.);
        // A press in a column outside the pickup area can still be a normal
        // row click. Keep the existing selection until it becomes a drag.
        if pending_click && !dragging {
            return false;
        }
        let visible = Bounds::new(-self.offset, viewport.size);
        self.bounds = area.intersect(&visible);
        self.bounds.origin += self.offset;

        // The uniform list virtualizes offscreen rows. Clip only the drawing,
        // and visit exactly the intersected slice in the current display order.
        let hits: Vec<_> = if dragging && let Some(row) = scroll.bounds_for_item(0) {
            let height = row.size.height;
            let first = (area.top() / height).floor() as usize;
            let after = (area.bottom() / height).ceil() as usize;
            let order = listing.row_order();
            let len = order.len();
            order.ordinals(first.min(len)..after.min(len))
        } else {
            Vec::new()
        };
        let (anchor, cursor) = match (hits.first(), hits.last()) {
            (Some(&top), Some(&bottom)) if end.y < self.start.y => (Some(bottom), Some(top)),
            (Some(&top), Some(&bottom)) => (Some(top), Some(bottom)),
            _ if self.mode == Mode::Replace => (None, None),
            _ => (self.base.anchor, self.base.cursor),
        };
        if let Some(next) = self.base.preview(SelectionInput {
            request_id: listing.displayed.sequence(),
            hits,
            anchor,
            cursor,
            mode: self.mode.into(),
        }) {
            self.preview = next;
        }
        true
    }

    pub(super) fn draw(&self, accent: Hsla) -> impl IntoElement {
        div()
            .id("selection-area")
            .absolute()
            .left(self.bounds.origin.x)
            .top(self.bounds.origin.y)
            .w(self.bounds.size.width)
            .h(self.bounds.size.height)
            .when(
                self.bounds.size.width > px(0.) || self.bounds.size.height > px(0.),
                |area| {
                    area.min_w(px(1.))
                        .min_h(px(1.))
                        .bg(accent.opacity(0.13))
                        .border_1()
                        .border_color(accent)
                },
            )
            .test_support()
    }
}

impl Explorer {
    // GPUI publishes the clamped scroll offset before render. A wheel event
    // need not produce any pointer movement before the next frame.
    pub(super) fn sync_area_scroll(&mut self) {
        let Some(area) = &mut self.area else { return };
        let listing = &self.listings[&self.session.active_tab_id];
        if area.origin.tab() != self.session.active_tab_id
            || area.origin.snapshot() != listing.displayed
        {
            self.area = None;
            self.pressed = None;
            return;
        }
        if area.offset != listing.scroll.0.borrow().base_handle.offset()
            && area.update(area.pointer, listing, self.pressed.is_some())
        {
            self.pressed = None;
        }
    }

    pub(super) fn indicated_selection(&self) -> &EntrySelection {
        self.area
            .as_ref()
            .map_or(&self.active().selection, |area| &area.preview)
    }

    pub(super) fn press_background(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pressed.is_some() {
            return;
        }
        self.listings
            .get_mut(&self.session.active_tab_id)
            .unwrap()
            .reveal = None;
        let listing = self.active();
        let press = EntryPress {
            request_id: listing.displayed.sequence(),
            ordinal: None,
        };
        let Some(Intent::Area(base)) = listing.selection.begin_drag(press).and_then(|d| d.intent)
        else {
            return;
        };
        let scroll = listing.scroll.0.borrow().base_handle.clone();
        let origin = event.position - scroll.bounds().origin;
        let offset = scroll.offset();
        self.area = Some(SelectionArea {
            origin: self.listing_origin(),
            start: origin - offset,
            pointer: event.position,
            offset,
            bounds: Bounds::new(origin, Size::default()),
            preview: base.clone(),
            base,
            mode: if event.modifiers.control {
                Mode::Toggle
            } else if event.modifiers.shift {
                Mode::Add
            } else {
                Mode::Replace
            },
        });
        self.focus.focus(window, cx);
        cx.notify();
    }

    // Div listeners only see events over their hitbox. Listen on the window
    // so native pointer capture also covers coordinates outside the client.
    pub(super) fn area_input(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let release = cx.listener(|this, event: &MouseUpEvent, _, cx| {
            this.track_area(event.position, true, cx);
        });
        let motion = self.area.as_ref().map(|_| {
            cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.track_area(event.position, false, cx);
                } else if let Some(area) = this.area.take() {
                    // Capture was lost. The re-entry point isn't the release point.
                    this.pressed = None;
                    if this.listing_origin() == area.origin {
                        let listing = this.listings.get_mut(&area.origin.tab()).unwrap();
                        listing.commit_selection(area.preview);
                    }
                    cx.notify();
                }
            })
        });
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        release(event, window, cx);
                    }
                });
                if let Some(motion) = motion {
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            motion(event, window, cx);
                        }
                    });
                }
            },
        )
        .absolute()
    }

    fn track_area(&mut self, at: Point<Pixels>, commit: bool, cx: &mut Context<Self>) {
        let Some(mut area) = self.area.take() else {
            return;
        };
        if self.listing_origin() == area.origin {
            let listing = self.listings.get_mut(&area.origin.tab()).unwrap();
            let selecting = area.update(at, listing, self.pressed.is_some());
            if selecting {
                self.pressed = None;
            }
            if !commit {
                self.area = Some(area);
            } else if selecting {
                listing.commit_selection(area.preview);
            }
        }
        cx.notify();
    }

    pub(super) fn entry_source(
        &self,
        element: Stateful<Div>,
        path: &Path,
        press: EntryPress,
        directory: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let origin = self.listing_origin();
        Self::file_source(
            element,
            cx,
            directory && self.tree.can_pin(path),
            move |view| {
                if view.listing_origin() != origin {
                    return None;
                }
                let items = view.pick_entries(press)?;
                view.active().map_selection(
                    &items,
                    || view.current_path(),
                    |path, row| row.target(&path),
                )
            },
        )
    }

    pub(super) fn pick_entries(&mut self, press: EntryPress) -> Option<EntrySelection> {
        if self.pressed.take() != Some(press) {
            return None;
        }
        match self.active().selection.begin_drag(press)?.intent? {
            Intent::Items(items) => Some(items),
            _ => None,
        }
    }
}
