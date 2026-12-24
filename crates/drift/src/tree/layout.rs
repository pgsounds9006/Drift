//! One vertical coordinate system for the virtual tree, including rows that
//! aren't rendered. Only structural changes and display scaling rebuild it.
use std::{ops::Range, rc::Rc};

use gpui_kit::{Bounds, Pixels, Size, Window, base::VirtualListScrollHandle, point, px, size};

pub struct TreeLayout {
    pub scroll: VirtualListScrollHandle,
    pub sizes: Rc<Vec<Size<Pixels>>>,
    pub root_rows: Vec<usize>,
    edges: Vec<Pixels>,
    scale: f32,
}

impl TreeLayout {
    pub(super) fn new() -> Self {
        Self {
            scroll: VirtualListScrollHandle::new(),
            sizes: Rc::default(),
            root_rows: Vec::new(),
            edges: Vec::new(),
            scale: 0.,
        }
    }

    pub(super) fn replace(&mut self, sizes: Vec<Size<Pixels>>, root_rows: Vec<usize>) {
        self.sizes = Rc::new(sizes);
        self.root_rows = root_rows;
        self.edges.clear();
    }

    // GPUI's virtual list snaps each item before accumulating offsets.
    // Snapping the sum instead drifts on fractional display scales.
    pub fn measure(&mut self, window: &Window) {
        if self.scale == window.scale_factor() && !self.edges.is_empty() {
            return;
        }
        self.scale = window.scale_factor();
        self.edges.clear();
        let mut y = px(0.);
        self.edges.push(y);
        for item in self.sizes.iter() {
            y += window.pixel_snap(item.height);
            self.edges.push(y);
        }
    }

    pub fn bounds_for_item(&self, index: usize) -> Option<Bounds<Pixels>> {
        let viewport = self.scroll.bounds();
        let y = *self.edges.get(index)?;
        Some(Bounds::new(
            point(viewport.left(), viewport.top() + y),
            size(viewport.size.width, *self.edges.get(index + 1)? - y),
        ))
    }

    pub fn visible_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        let mut bounds = self.bounds_for_item(index)?;
        bounds.origin += self.scroll.offset();
        Some(bounds)
    }

    // The virtual list renders extra rows above and below the viewport.
    // Only rows with actual screen space outrank offscreen probes.
    pub(super) fn visible_range(&self, branches: &[Range<usize>]) -> Range<usize> {
        let top = -self.scroll.offset().y;
        let bottom = top + self.scroll.bounds().size.height;
        let top = self
            .sticky_rows(branches)
            .into_iter()
            .fold(top, |y, i| y + self.height(i));
        let start = self.edges.partition_point(|y| *y <= top).saturating_sub(1);
        let end = self
            .edges
            .partition_point(|y| *y < bottom)
            .min(self.sizes.len());
        start..end
    }

    pub fn height(&self, index: usize) -> Pixels {
        self.edges[index + 1] - self.edges[index]
    }

    pub(super) fn row_at(&self, y: Pixels) -> Option<usize> {
        (!self.edges.is_empty()).then(|| {
            self.edges
                .partition_point(|edge| *edge <= y)
                .saturating_sub(1)
        })
    }

    pub(crate) fn edge(&self, row: usize) -> Option<Pixels> {
        self.edges.get(row).copied()
    }

    pub fn sticky_rows(&self, branches: &[Range<usize>]) -> Vec<usize> {
        let mut pinned = Vec::new();
        if self.edges.is_empty() {
            return pinned;
        }
        let offset = -self.scroll.offset().y;
        let limit = self.scroll.bounds().size.height * 0.5;
        let mut used = px(0.);
        for branch in branches {
            let height = self.height(branch.start);
            if height > limit {
                continue;
            }
            // Reserve space for the nearest ancestors, without evicting
            // the current ones until the next branch actually sticks.
            let mut before = used;
            let mut skip = 0;
            while before + height > limit && skip < pinned.len() {
                before -= self.height(pinned[skip]);
                skip += 1;
            }
            let edge = offset + before;
            if self.edges[branch.start] >= edge {
                break;
            }
            if self.edges[branch.end] > edge + height {
                pinned.drain(..skip);
                pinned.push(branch.start);
                used = before + height;
            }
        }
        pinned
    }

    // Keyboard selection and folding a pinned row leave room for the same
    // stack of parents. The list clamps the final offset after a collapse.
    pub fn reveal(&self, index: usize, branches: &[Range<usize>], align_top: bool) {
        let Some(&bottom) = self.edges.get(index + 1) else {
            return;
        };
        let height = self.scroll.bounds().size.height;
        let mut reserved = px(0.);
        for branch in branches.iter().rev() {
            if branch.start < index && index < branch.end {
                let next = reserved + self.height(branch.start);
                if next > height * 0.5 {
                    break;
                }
                reserved = next;
            }
        }
        // Work directly in content coordinates. Adding a large delta to
        // the old offset can put a flush header just above the sticky edge.
        let offset = self.scroll.offset();
        let top = reserved - self.edges[index];
        let y = if align_top || offset.y < top {
            top
        } else if bottom + offset.y > height {
            height - bottom
        } else {
            return;
        };
        self.scroll.set_offset(point(offset.x, y));
    }
}
