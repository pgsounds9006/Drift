use super::*;
use crate::listing::{Listing, ListingOrigin};
use drift_core::v1::{
    EntryPress, EntrySelection, SelectionInput, entry_drag::Intent, selection_input::Mode,
};

pub(super) struct SelectionArea {
    origin: ListingOrigin,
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
    fn forget(&mut self, removed: &std::collections::HashSet<u64>) {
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

    pub(super) fn draw(&self, p: Palette) -> impl IntoElement {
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
                        .bg(p.accent.opacity(0.13))
                        .border_1()
                        .border_color(p.accent)
                },
            )
            .test_support()
    }
}

// A click and a pickup can refer to different entries. Keep both identities
// until the gesture resolves, even when the visible order changes.
struct PickupPress {
    origin: ListingOrigin,
    ordinal: u64,
    background: bool,
    hit: Option<crate::search::HitIdentity>,
}

#[derive(Default)]
pub(crate) struct RowGesture {
    pressed: Option<EntryPress>,
    pickup: Option<PickupPress>,
    area: Option<SelectionArea>,
}

enum AreaEvent {
    Move(Point<Pixels>),
    Release(Point<Pixels>),
    CaptureLost,
}

impl RowGesture {
    pub(crate) fn cancel(&mut self) {
        self.area = None;
        self.cancel_press();
    }

    pub(crate) fn cancel_press(&mut self) {
        self.pressed = None;
        self.pickup = None;
    }

    pub(crate) fn forget(&mut self, removed: &std::collections::HashSet<u64>) {
        if let Some(area) = &mut self.area {
            area.forget(removed);
        }
        if self
            .pressed
            .and_then(|p| p.ordinal)
            .is_some_and(|n| removed.contains(&n))
        {
            self.pressed = None;
        }
        if self
            .pickup
            .as_ref()
            .is_some_and(|p| removed.contains(&p.ordinal))
        {
            self.pickup = None;
        }
    }

    pub(crate) fn selecting(&self) -> bool {
        self.area.is_some()
    }

    pub(super) fn pressed(&self) -> bool {
        self.pressed.is_some() || self.pickup.is_some()
    }

    pub(super) fn clicked_row(&self) -> Option<u64> {
        self.pressed.and_then(|press| press.ordinal)
    }

    pub(super) fn press(&mut self, key: EntryPress) {
        self.pressed = Some(key);
    }

    pub(super) fn claim(&mut self, key: EntryPress) -> bool {
        self.pressed.take() == Some(key)
    }

    pub(super) fn area(&self) -> Option<&SelectionArea> {
        self.area.as_ref()
    }

    fn begin_area(
        &mut self,
        origin: ListingOrigin,
        listing: &mut Listing,
        event: &MouseDownEvent,
    ) -> bool {
        listing.reveal = None;
        let press = EntryPress {
            request_id: listing.displayed.sequence(),
            ordinal: None,
        };
        let Some(Intent::Area(base)) = listing.selection.begin_drag(press).and_then(|d| d.intent)
        else {
            return false;
        };
        let scroll = listing.scroll.0.borrow().base_handle.clone();
        let position = event.position - scroll.bounds().origin;
        let offset = scroll.offset();
        self.area = Some(SelectionArea {
            origin,
            start: position - offset,
            pointer: event.position,
            offset,
            bounds: Bounds::new(position, Size::default()),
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
        true
    }

    // A wheel event can change the viewport without moving the pointer.
    fn scrolled(&mut self, origin: ListingOrigin, listing: &Listing) {
        let Some(area) = &mut self.area else { return };
        if area.origin != origin {
            return self.cancel();
        }
        if area.offset != listing.scroll.0.borrow().base_handle.offset()
            && area.update(area.pointer, listing, self.pressed.is_some())
        {
            self.cancel_press();
        }
    }

    fn handle(&mut self, origin: ListingOrigin, listing: &mut Listing, event: AreaEvent) {
        let Some(area) = &mut self.area else { return };
        if origin != area.origin {
            return self.cancel();
        }
        let selecting = match event {
            AreaEvent::Move(at) | AreaEvent::Release(at) => {
                area.update(at, listing, self.pressed.is_some())
            }
            // The re-entry point isn't the release point. Keep the last preview.
            AreaEvent::CaptureLost => true,
        };
        if selecting {
            self.cancel_press();
        }
        if !matches!(event, AreaEvent::Move(_))
            && let Some(area) = self.area.take()
            && selecting
        {
            listing.commit_selection(area.preview);
        }
    }
}

impl Explorer {
    pub(super) fn indicated_selection(&self) -> &EntrySelection {
        self.gesture
            .area()
            .map_or(&self.active().selection, |area| &area.preview)
    }

    pub(super) fn press_area(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.tabs.origin();
        let listing = self.tabs.listing_mut(origin.tab()).unwrap();
        if self.gesture.begin_area(origin, listing, event) {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    // Div listeners only see events over their hitbox. Listen on the window
    // so native pointer capture also covers coordinates outside the client.
    pub(super) fn area_input(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let release = cx.listener(|this, event: &MouseUpEvent, _, cx| {
            if let Some(pickup) = this.gesture.pickup.take()
                && pickup.origin == this.tabs.origin()
                && pickup.background
                && !event.modifiers.control
                && !event.modifiers.shift
            {
                // A click in the strip below the last row is still background.
                this.tabs.active_mut().clear_selection();
                cx.notify();
            }
            this.track_area(AreaEvent::Release(event.position), cx);
        });
        let motion = self.gesture.selecting().then(|| {
            cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.track_area(AreaEvent::Move(event.position), cx);
                } else {
                    this.track_area(AreaEvent::CaptureLost, cx);
                }
            })
        });
        // Bubble after the list consumes the wheel, with the new offset
        // and the same pointer, before the next selection is presented.
        let scrolled = self.gesture.selecting().then(|| {
            cx.listener(|view, _: &gpui_kit::ScrollEvent, _, cx| {
                if view.gesture.selecting() {
                    view.gesture
                        .scrolled(view.tabs.origin(), view.tabs.active());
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
                if let Some(scrolled) = scrolled {
                    window.on_mouse_event(
                        move |event: &gpui_kit::ScrollEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble {
                                scrolled(event, window, cx);
                            }
                        },
                    );
                }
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

    fn track_area(&mut self, event: AreaEvent, cx: &mut Context<Self>) {
        if self.gesture.selecting() {
            let origin = self.tabs.origin();
            let listing = self.tabs.listing_mut(origin.tab()).unwrap();
            self.gesture.handle(origin, listing, event);
            if !self.gesture.selecting() {
                self.request_selected_page(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn arm_pickup(&mut self, ordinal: u64) {
        let hit = match self.active().search() {
            Some(search) => {
                let Some(row) = search.hit(ordinal as usize) else {
                    return;
                };
                Some(row.identity())
            }
            None => None,
        };
        self.gesture.pickup = Some(PickupPress {
            origin: self.tabs.origin(),
            ordinal,
            hit,
            background: self.gesture.pressed.is_none(),
        });
    }

    pub(super) fn take_pickup(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Vec<drift_core::v1::ItemTarget>> {
        let pickup = self.gesture.pickup.take()?;
        if pickup.origin != self.tabs.origin() {
            return None;
        }
        let list = self.active();
        let press = EntryPress {
            request_id: list.displayed.sequence(),
            ordinal: Some(pickup.ordinal),
        };
        let Intent::Items(selection) = list.selection.begin_drag(press)?.intent? else {
            return None;
        };
        // Resolve the complete drag selection before publishing it. A stale
        // search page or a vanished file must not alter the previous selection.
        let targets = if let Some(hit) = pickup.hit {
            list.search()?
                .drag_items(pickup.ordinal as usize, &hit, &selection)?
        } else {
            list.map_selection(
                &selection,
                || self.current_path(),
                |path, row| row.target(&path),
            )?
        };
        if targets.len() != selection.ordinals.len() {
            return None;
        }
        if list.selection != selection {
            let listing = self.tabs.active_mut();
            listing.cancel_restore();
            listing.reveal = None;
            listing.commit_selection(selection);
            cx.notify();
        }
        Some(targets)
    }
}
