//! Resolve an item's current bounds, including virtualized and scrolled rows.
use std::path::{Path, PathBuf};

use drift_core::v1::{Shortcut, navigation_session::Load};
use gpui_kit::{App, Bounds, Pixels, Point, ScrollStrategy, UniformListScrollHandle, point, px};

use crate::{explorer::Explorer, platform};

pub(super) type Position = Point<Pixels>;

pub(super) fn path(target: &Shortcut) -> Option<PathBuf> {
    target
        .folder
        .as_ref()
        .and_then(platform::decode)
        .map(PathBuf::from)
}

fn row(handle: &UniformListScrollHandle, ix: usize, reveal: bool) -> Option<Bounds<Pixels>> {
    let scroll = handle.0.borrow().base_handle.clone();
    let viewport = scroll.bounds();
    let Some(mut bounds) = scroll.bounds_for_item(ix) else {
        if reveal {
            handle.scroll_to_item_strict(ix, ScrollStrategy::Center);
        }
        return None;
    };
    bounds.origin += scroll.offset();
    if bounds.top() < viewport.top() - px(0.5) || bounds.bottom() > viewport.bottom() + px(0.5) {
        if reveal {
            // A cached list may defer scroll_to_item past the pickup. Move
            // the measured viewport now, then resolve the row on the next frame.
            let old = scroll.offset();
            let y = (old.y + viewport.center().y - bounds.center().y)
                .clamp(-scroll.max_offset().y, px(0.));
            scroll.set_offset(point(old.x, y));
        }
        return None;
    }
    Some(bounds)
}

pub(super) fn tab(view: &Explorer, id: u64) -> Option<Position> {
    let index = view.tabs.ordered().iter().position(|tab| tab.id == id)?;
    Some(row(&view.tab_scroll, index, true)?.center())
}

// Check the exact parent before matching a row by name.
pub(super) fn folder(view: &Explorer, path: &Path, reveal: bool) -> Option<Position> {
    let parent = platform::parent(path)?;
    if platform::path_key(&parent) != platform::path_key(&view.current_path()?) {
        return None;
    }
    let name = platform::folder_name(path);
    let list = view.active();
    let index = list
        .rows
        .iter()
        .position(|r| r.directory && r.name.eq_ignore_ascii_case(name))?;
    let Some(bounds) = row(&list.scroll, index, false) else {
        if reveal {
            // Cover most of the distance in a few frames, then remeasure.
            // No scan through intermediate rows or wheel events is needed.
            let scroll = list.scroll.0.borrow().base_handle.clone();
            if let Some(rect) = scroll.bounds_for_item(index) {
                let old = scroll.offset();
                let target = (scroll.bounds().center().y - rect.center().y)
                    .clamp(-scroll.max_offset().y, px(0.));
                let distance = target - old.y;
                let y = if distance.abs() < px(18.) {
                    target
                } else {
                    old.y + distance * 0.65
                };
                scroll.set_offset(point(old.x, y));
            } else {
                list.scroll
                    .scroll_to_item_strict(index, ScrollStrategy::Center);
            }
        }
        return None;
    };
    Some(point(
        bounds.left() + px(18.).min(bounds.size.width * 0.5),
        bounds.center().y,
    ))
}

pub(super) fn loading(view: &Explorer) -> bool {
    view.tabs
        .active_tab()
        .is_some_and(|t| matches!(t.directory_load(), Some(Load::Pending(_))))
}

pub(super) fn shortcut(view: &Explorer, target: &Shortcut, cx: &App) -> Option<Position> {
    let state = view.tree.state.read(cx);
    for &index in &view.tree.layout.root_rows {
        let entry = state.entry(index)?;
        if view
            .tree
            .paths
            .get(&entry.item().id)
            .is_some_and(|p| platform::path_key(p) == target.key)
        {
            let layout = &view.tree.layout;
            let bounds = layout.visible_bounds(index)?;
            let viewport = layout.scroll.bounds();
            if bounds.top() < viewport.top() - px(0.5)
                || bounds.bottom() > viewport.bottom() + px(0.5)
            {
                layout.scroll.scroll_to_item(index, ScrollStrategy::Center);
                return None;
            }
            return Some(bounds.center());
        }
    }
    None
}

pub(super) struct Lane {
    pub first: Position,
    pub before_last: Position,
    pub end: Position,
    pub rows: usize,
    pub bounds: Bounds<Pixels>,
    offset: Pixels,
}

// Keep the start of each sweep stable while revealing more slots below it.
// Only the first drop introduces the entire tree, including fixed locations.
pub(super) fn lane(view: &Explorer, gap: usize, first_drop: bool, offset: Pixels) -> Option<Lane> {
    let layout = &view.tree.layout;
    let bounds = layout.scroll.bounds();
    if bounds.size.height < px(8.) {
        return None;
    }
    // An open section occupies one slot even when it spans several roots.
    let slot = |index| {
        // Stay outside a section that begins at this boundary.
        let (row, inset) = match view.tree.shortcut_state().children(0).nth(index) {
            Some(item) => (
                view.tree.shortcut_row(item.id)?,
                if item.group.is_some() { px(1.) } else { px(6.) },
            ),
            None if index == view.tree.shortcut_count() => (view.tree.trash_row(), px(6.)),
            None => return None,
        };
        Some((row, layout.edge(row)? + offset + inset))
    };
    let (rows, edge) = slot(gap)?;
    let x = bounds.center().x;
    let start = if first_drop {
        px(6.)
    } else {
        slot(0)?.1.max(px(1.))
    };
    let first = point(x, bounds.top() + start);
    let before_last = if let Some(previous) = gap.checked_sub(1) {
        point(x, bounds.top() + slot(previous)?.1)
    } else {
        first
    };
    let end = point(x, bounds.top() + edge);
    Some(Lane {
        first,
        before_last,
        end,
        rows,
        bounds,
        offset,
    })
}

impl Lane {
    pub fn reveal(&self, view: &Explorer, at: Position) -> Position {
        let scroll = &view.tree.layout.scroll;
        let edge = self.bounds.bottom() - px(4.);
        let offset = (self.offset
            + (edge - at.y).min(px(0.))
            + (self.bounds.top() + px(4.) - at.y).max(px(0.)))
        .clamp(-scroll.max_offset().y, px(0.));
        if scroll.offset().y != offset {
            scroll.set_offset(point(scroll.offset().x, offset));
        }
        point(at.x, (at.y + offset - self.offset).min(edge))
    }
}
