//! Project registered occurrences onto the folder tree. A section can own
//! several top-level rows, while an expanded folder still occupies one slot.
use super::*;
use gpui_kit::{Size, Subscription, Window, component::input::InputState};

pub(crate) struct GroupEdit {
    pub id: u64,
    pub input: Entity<InputState>,
    pub _events: Subscription,
    pub _blur: Subscription,
}

#[derive(Default)]
pub(super) struct Locations {
    // TreeItem IDs also cover ordinary subdirectories. Only registered rows
    // have a persistent occurrence ID.
    ids: HashMap<SharedString, u64>,
    // A system root can temporarily display one registration. Keep the
    // remaining occurrences alive without exposing them as additional rows.
    promoted: HashMap<SharedString, u64>,
    pub(super) covered: Vec<TreeItem>,
    rows: Vec<LocationRow>,
    sections: Vec<SectionSpan>,
    pub(super) collapsed: Vec<usize>,
    marked: HashSet<u64>,
    anchor: Option<u64>,
    reveal: Option<u64>,
}

struct LocationRow {
    id: u64,
    rows: Range<usize>,
    depth: usize,
    section: Option<u64>,
}

pub(crate) struct SectionSpan {
    pub id: u64,
    pub rows: Range<usize>,
}

impl FolderTree {
    pub(crate) fn shortcut_id(&self, item: &SharedString) -> Option<u64> {
        self.locations.ids.get(item).copied()
    }

    pub(super) fn branch_id(&self, item: &SharedString) -> Option<u64> {
        self.shortcut_id(item)
            .or_else(|| self.locations.promoted.get(item).copied())
    }

    fn registered_row(&self, id: u64) -> Option<usize> {
        self.locations
            .rows
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.rows.start)
    }

    pub(crate) fn shortcut_row(&self, id: u64) -> Option<usize> {
        self.registered_row(id).or_else(|| {
            self.sections()
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.rows.start)
        })
    }

    pub(crate) fn sections(&self) -> &[SectionSpan] {
        &self.locations.sections
    }

    pub(crate) fn select_shortcut(&self, id: Option<u64>, cx: &mut Context<Explorer>) {
        // An expanded section has no heading. Its first folder is a scroll
        // anchor, never a selection or a target for file commands.
        let selected = id.and_then(|id| self.registered_row(id));
        self.state
            .update(cx, |state, cx| state.set_selected_index(selected, cx));
    }

    pub(crate) fn reveal_shortcut(&mut self, id: u64, cx: &mut Context<Explorer>) {
        self.select_shortcut(Some(id), cx);
        self.locations.reveal = Some(if self.number_parent == id {
            self.numbered_locations().next().map_or(id, |item| item.id)
        } else {
            id
        });
        cx.notify();
    }

    pub(crate) fn measure(&mut self, window: &Window) {
        self.layout.measure(window);
        // Opening a group invalidates all row offsets. Re-resolve the
        // occurrence after measurement, reserving space for sticky ancestors.
        if let Some(id) = self.locations.reveal.take()
            && let Some(row) = self.shortcut_row(id)
        {
            self.layout.reveal(row, &self.expanded, false);
        }
    }

    pub(crate) fn marked(&self, id: u64) -> bool {
        self.locations.marked.contains(&id)
    }

    pub(crate) fn has_marks(&self) -> bool {
        !self.locations.marked.is_empty()
    }

    pub(crate) fn clear_marks(&mut self) -> bool {
        let any = !self.locations.marked.is_empty();
        self.locations.marked.clear();
        self.locations.anchor = None;
        any
    }

    pub(crate) fn mark(&mut self, id: u64, control: bool, shift: bool) {
        let Some(item) = self.shortcuts.entry(id) else {
            return;
        };
        let parent = item.parent;
        let anchor = self
            .locations
            .anchor
            .and_then(|i| self.shortcuts.entry(i))
            .filter(|s| s.parent == parent)
            .map(|s| s.id);
        let marks = &mut self.locations.marked;
        if anchor.is_none() || !control {
            marks.clear();
        } else if marks.is_empty() {
            // An ordinary click was selected by the tree. Bring that row
            // into the explicit set before toggling the next occurrence.
            marks.extend(anchor);
        }
        if shift {
            let mut between = false;
            for sibling in self.shortcuts.children(parent) {
                if sibling.group.as_ref().is_some_and(|g| g.section) {
                    continue;
                }
                let edge = sibling.id == id || Some(sibling.id) == anchor;
                if edge || between {
                    marks.insert(sibling.id);
                }
                if edge {
                    if between || anchor.is_none() || anchor == Some(id) {
                        break;
                    }
                    between = true;
                }
            }
        } else if control && !marks.insert(id) {
            marks.remove(&id);
        }
        if control && marks.is_empty() {
            self.locations.anchor = None;
        } else if !shift || anchor.is_none() {
            self.locations.anchor = Some(id);
        }
    }

    pub(crate) fn members_for(&self, id: u64) -> Vec<u64> {
        if !self.marked(id) {
            return vec![id];
        }
        self.shortcuts
            .visible()
            .filter(|s| self.marked(s.id))
            .map(|s| s.id)
            .collect()
    }

    pub(super) fn show_roots(
        &mut self,
        places: &Places,
        state: ShortcutState,
        cx: &mut Context<Explorer>,
    ) {
        // Pool actual folder branches, including those under collapsed groups.
        // Only a transition to/from a system root can match by path.
        let mut fixed = HashMap::new();
        let mut previous = HashMap::new();
        let selected = self.state.read(cx).selected_index().and_then(|index| {
            self.locations
                .rows
                .iter()
                .rev()
                .find(|row| row.rows.contains(&index))
                .map(|row| row.id)
        });
        let mut stack = std::mem::take(&mut self.roots);
        stack.append(&mut self.locations.covered);
        while let Some(mut item) = stack.pop() {
            if let Some(path) = self.paths.get(&item.id) {
                if let Some(id) = self.branch_id(&item.id) {
                    previous.insert(id, item);
                } else {
                    fixed.insert(platform::path_key(path), item);
                }
            } else {
                stack.append(&mut item.children);
            }
        }
        self.locations.ids.clear();
        let promoted = std::mem::take(&mut self.locations.promoted);
        for ((path, name), key) in places.iter().zip(&state.fixed_keys) {
            // Drives may already be present on startup; sync providers can
            // also arrive after several copies have started loading. Keep one
            // owner stable across updates and retain each other copy by ID.
            let matches = state.entries.iter().filter(|s| s.key == *key);
            let owner = matches.clone().min_by_key(|s| {
                let item = previous.get(&s.id);
                (
                    !item.is_some_and(|item| promoted.contains_key(&item.id)),
                    selected != Some(s.id),
                    !item.is_some_and(TreeItem::is_expanded),
                )
            });
            let old = owner
                .and_then(|s| previous.remove(&s.id))
                .or_else(|| fixed.remove(key));
            let item = self.folder(path.to_owned(), name, old);
            if let Some(owner) = owner {
                self.locations.promoted.insert(item.id.clone(), owner.id);
                for entry in matches.filter(|s| s.id != owner.id) {
                    let Some(path) = entry.folder.as_ref().and_then(platform::decode) else {
                        continue;
                    };
                    let other = self.folder(path.into(), None, previous.remove(&entry.id));
                    self.locations.ids.insert(other.id.clone(), entry.id);
                    self.locations.covered.push(other);
                }
            }
            self.roots.push(item);
        }
        let start = self.roots.len();
        let items = self.location_items(
            0,
            &mut state.visible().peekable(),
            &mut previous,
            &mut fixed,
        );
        self.roots.extend(items);
        self.shortcut_roots = start..self.roots.len();
        self.roots
            .push(TreeItem::new(TRASH, text::TRASH_TITLE.id()));
        self.hints.dirty = true;
        self.discard(previous.into_values().chain(fixed.into_values()).collect());
        self.shortcuts = state;
        self.publish(cx);
    }

    // The validated preorder stream lets each level consume just its own
    // children. An open section contributes the children in place of its row.
    fn location_items<'a>(
        &mut self,
        parent: u64,
        entries: &mut std::iter::Peekable<impl Iterator<Item = &'a Shortcut>>,
        previous: &mut HashMap<u64, TreeItem>,
        fixed: &mut HashMap<Vec<u8>, TreeItem>,
    ) -> Vec<TreeItem> {
        let mut items = Vec::new();
        while let Some(entry) = entries.next_if(|entry| entry.parent == parent) {
            let item = if let Some(group) = &entry.group {
                let nested = self.location_items(entry.id, entries, previous, fixed);
                let open = !group.collapsed && !nested.is_empty();
                let editing = self
                    .group_edit
                    .as_ref()
                    .is_some_and(|edit| edit.id == entry.id);
                if group.section && open && !editing {
                    items.extend(nested);
                    continue;
                }
                let mut item = TreeItem::new(format!("group-{}", entry.id), group.name.clone())
                    .expanded(open && !group.section);
                item.children = nested;
                item
            } else {
                let Some(path) = entry.folder.as_ref().and_then(platform::decode) else {
                    continue;
                };
                let old = previous
                    .remove(&entry.id)
                    .or_else(|| fixed.remove(&entry.key));
                self.folder(path.into(), None, old)
            };
            self.locations.ids.insert(item.id.clone(), entry.id);
            items.push(item);
        }
        items
    }

    // Visit only registered rows. Expanded filesystem branches are skipped
    // using the same spans as sticky parents and keyboard navigation.
    pub(super) fn index_locations(&mut self, roots: &[usize], sizes: &mut [Size<Pixels>]) {
        let locations = &mut self.locations;
        locations.rows.clear();
        locations.sections.clear();
        locations.collapsed.clear();
        let sections: HashSet<_> = self
            .shortcuts
            .entries
            .iter()
            .filter(|s| s.group.as_ref().is_some_and(|g| g.section))
            .map(|s| s.id)
            .collect();
        let parents: HashMap<_, _> = self
            .shortcuts
            .entries
            .iter()
            .map(|s| (s.id, s.parent))
            .collect();
        for index in self.shortcut_roots.clone() {
            let root = &self.roots[index];
            let id = locations.ids[&root.id];
            let section = [id, parents[&id]]
                .into_iter()
                .find(|i| sections.contains(i));
            let start = roots[index];
            let end = roots[index + 1];
            if let Some(section) = section {
                if let Some(last) = locations.sections.last_mut().filter(|s| s.id == section) {
                    last.rows.end = end;
                } else {
                    locations.sections.push(SectionSpan {
                        id: section,
                        rows: start..end,
                    });
                }
            }
            let mut row = start;
            let mut stack = vec![(root, 0)];
            while let Some((item, depth)) = stack.pop() {
                let end = self
                    .expanded
                    .binary_search_by_key(&row, |s| s.start)
                    .map_or(row + 1, |i| self.expanded[i].end);
                locations.rows.push(LocationRow {
                    id: locations.ids[&item.id],
                    rows: row..end,
                    depth,
                    section,
                });
                if let Some(path) = self.paths.get(&item.id) {
                    sizes[row].height = Caption::tree_height(path, self.hide_paths) * self.ui_scale;
                    row = end;
                } else {
                    if item.is_expanded() {
                        stack.extend(item.children.iter().rev().map(|child| (child, depth + 1)));
                    } else if !item.children.is_empty() {
                        locations.collapsed.push(row);
                    }
                    row += 1;
                }
            }
        }
    }

    // A folder's physical children stay with it. The middle of a group
    // heading accepts children; its edges target siblings. At a section
    // boundary the outer few pixels are for dropping outside the bar.
    fn drop_slot(&self, source: &Shortcut, y: Pixels) -> Option<(u64, usize, Insertion)> {
        let mut slot = Insertion {
            row: self.trash_row(),
            top: px(0.),
            height: px(0.),
            depth: 0,
            section: None,
            into: None,
        };
        let rows = &self.locations.rows;
        let at = self.layout.row_at(y)?;
        if at >= slot.row {
            return Some((0, self.shortcut_count(), slot));
        }
        let Some(index) = rows.partition_point(|r| r.rows.start <= at).checked_sub(1) else {
            slot.row = self.layout.root_rows[self.shortcut_roots.start];
            return Some((0, 0, slot));
        };
        let moving_section = source.group.as_ref().is_some_and(|g| g.section);
        let row = if moving_section {
            rows[..=index].iter().rev().find(|r| r.depth == 0)?
        } else {
            &rows[index]
        };
        let item = self.shortcuts.entry(row.id)?;
        let height = self.layout.height(row.rows.start);
        let dy = y - self.layout.edge(row.rows.start)?;
        let after = dy >= height * 0.5;
        if let Some(section) = row.section {
            let span = &self.sections().iter().find(|s| s.id == section)?.rows;
            let top = self.layout.edge(span.start)?;
            let bottom = self.layout.edge(span.end)?;
            let edge = px(4.) * self.ui_scale;
            if moving_section || y < top + edge || y >= bottom - edge {
                let after = y >= top + (bottom - top) * 0.5;
                slot.row = if after { span.end } else { span.start };
                let position = self.shortcuts.children(0).position(|s| s.id == section)?;
                return Some((0, position + usize::from(after), slot));
            }
        }
        slot.depth = row.depth;
        slot.section = row.section;
        if !moving_section
            && let Some(group) = &item.group
            && (group.section || (dy >= height * 0.25 && dy < height * 0.75))
        {
            slot.row = row.rows.end;
            slot.depth += usize::from(!group.section);
            slot.into = Some(item.id);
            return Some((item.id, self.shortcuts.children(item.id).count(), slot));
        }
        slot.row = if after { row.rows.end } else { row.rows.start };
        let position = self
            .shortcuts
            .children(item.parent)
            .position(|s| s.id == item.id)?;
        Some((item.parent, position + usize::from(after), slot))
    }

    pub fn aim(&self, drag: &mut ShortcutDrag, at: Point<Pixels>) -> Option<Insertion> {
        drag.gap = None;
        let viewport = self.layout.scroll.bounds();
        if !viewport.contains(&at) {
            return None;
        }
        let offset = self.layout.scroll.offset().y;
        let source = drag.source.as_ref()?;
        let (parent, gap, mut slot) = self.drop_slot(source, at.y - viewport.top() - offset)?;
        if !self.shortcuts.can_place(source, parent) {
            return None;
        }
        drag.parent = parent;
        let count = self.shortcuts.children(parent).count() as u64;
        if !drag.aim(count, Some(gap as u64)).changes_order() {
            return None;
        }
        slot.top = (self.layout.edge(slot.row)? + offset).clamp(px(0.), viewport.size.height);
        slot.height =
            ((ROW_HEIGHT * 0.5 - ROW_GAP) * self.ui_scale).min(viewport.size.height - slot.top);
        Some(slot)
    }
}
