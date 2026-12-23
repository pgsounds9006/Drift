//! Text navigation in the focused pane. Use GPUI text input so a composed
//! syllable updates the search instead of also matching its physical keys.
use std::{
    ops::Range,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, Focusable,
    IntoElement, Pixels, Point, ScrollStrategy, SharedString, Styled, UTF16Selection, Window,
    base::TreeEntry, canvas,
};

use unicode_normalization::UnicodeNormalization;

use crate::{explorer::Explorer, tree::FolderTree};

#[derive(Default)]
pub(crate) struct TypeAhead {
    prefix: String,
    marked: String,
    last_key: Option<Instant>,
    last_match: Option<usize>,
    tree_parent: Option<SharedString>,
    tree_cursor: Option<(SharedString, bool)>,
}

fn cursor(entry: &TreeEntry) -> (SharedString, bool) {
    (entry.item().id.clone(), entry.is_expanded())
}

fn starts_with(label: &str, prefix: &str) -> bool {
    // Keep the common ASCII path allocation-free. Only normalize the part
    // of the displayed name needed for a match, never the actual file name.
    if prefix.is_ascii()
        && label.len() >= prefix.len()
        && label.as_bytes()[..label.len().min(prefix.len() + 1)].is_ascii()
    {
        return label.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes());
    }
    let mut chars = label.chars().flat_map(char::to_lowercase).nfc();
    prefix.chars().all(|ch| chars.next() == Some(ch))
}

impl TypeAhead {
    pub(crate) fn interrupt(&mut self, stroke: &gpui_kit::Keystroke) {
        let modifiers = stroke.modifiers;
        if modifiers.control
            || modifiers.alt
            || modifiers.platform
            || matches!(
                stroke.key.as_str(),
                "escape" | "enter" | "up" | "down" | "left" | "right" | "tab"
            )
        {
            *self = Default::default();
        }
    }

    pub(crate) fn is_composing(&self) -> bool {
        !self.marked.is_empty()
    }

    // Input methods may replace just part of the current UTF-16 preedit.
    fn replacement(&self, range: Option<Range<usize>>, text: &str) -> Option<String> {
        let Some(range) = range else {
            return Some(text.to_owned());
        };
        let mut units: Vec<_> = self.marked.encode_utf16().collect();
        units.get(range.clone())?;
        units.splice(range, text.encode_utf16());
        String::from_utf16(&units).ok()
    }

    // Capture the level once. Selecting an expanded match while typing must
    // not redirect the rest of the prefix (or an IME update) into its children.
    fn begin(&mut self, now: Instant, tree: Option<(&FolderTree, &App)>) {
        // Tree actions can move the cursor without passing through key_down.
        // Compare occurrences, not row numbers that may shift as scans finish.
        let selected = tree.and_then(|(tree, cx)| tree.state.read(cx).selected_entry().map(cursor));
        if self.tree_cursor != selected
            || (self.marked.is_empty()
                && self
                    .last_key
                    .is_none_or(|at| now.duration_since(at) > Duration::from_secs(1)))
        {
            *self = Self {
                tree_parent: tree.and_then(|(tree, cx)| tree.search_parent(cx)),
                tree_cursor: selected,
                ..Default::default()
            };
        } else if let Some((tree, cx)) = tree
            && self.last_match.is_some()
            && self.marked.is_empty()
        {
            self.last_match = tree.state.read(cx).selected_index();
        }
        self.last_key = Some(now);
    }

    fn find<'a>(
        &mut self,
        text: &str,
        composing: bool,
        names: impl Iterator<Item = (usize, &'a str)> + Clone,
    ) -> Option<usize> {
        self.marked.clear();
        if text.is_empty() || text.chars().any(char::is_control) {
            return None;
        }
        if composing {
            self.marked.push_str(text);
        }
        let key: String = text.chars().flat_map(char::to_lowercase).nfc().collect();
        let mut query: String = self.prefix.chars().chain(key.chars()).nfc().collect();
        let first = |prefix: &str, from: usize| {
            names
                .clone()
                .find(|(index, label)| *index >= from && starts_with(label, prefix))
                .map(|(index, _)| index)
        };
        // Repeating one letter cycles through its matches. A new prefix
        // always starts at the top of the current display order.
        let found = if self.prefix == key && key.chars().count() == 1 {
            query = key;
            let from = self.last_match.map_or(0, |index| index + 1);
            first(&query, from).or_else(|| first(&query, 0))
        } else {
            first(&query, 0).or_else(|| {
                if self.prefix.is_empty() {
                    return None;
                }
                query = key;
                first(&query, 0)
            })
        };
        if !composing {
            self.last_match = found;
            self.prefix = if found.is_some() {
                query
            } else {
                String::new()
            };
        }
        found
    }
}

impl Explorer {
    pub(super) fn list_input(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let tree = self.tree.state.read(cx).focus_handle(cx);
        let contents = self.focus.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let focus = if tree.is_focused(window) {
                    &tree
                } else {
                    &contents
                };
                window.handle_input(focus, ElementInputHandler::new(bounds, view), cx);
            },
        )
        .absolute()
        .inset_0()
    }

    fn find_name(&mut self, text: &str, composing: bool, window: &Window, cx: &mut Context<Self>) {
        if self.menu_session.is_some()
            || self.gesture.selecting()
            || self.pointer.is_some()
            || self.gesture.pressed()
            || cx.has_active_drag()
        {
            return;
        }
        let now = Instant::now();
        let tree = self.tree.state.read(cx);
        if tree.focus_handle(cx).is_focused(window) {
            self.type_ahead.begin(now, Some((&self.tree, cx)));
            let names =
                self.tree
                    .level_names(self.type_ahead.tree_parent.as_ref(), self.locale, cx);
            let Some(index) = self.type_ahead.find(text, composing, names) else {
                return;
            };
            self.type_ahead.tree_cursor = tree.entry(index).map(cursor);
            self.tree.select(index, cx);
        } else if self.focus.is_focused(window) {
            self.type_ahead.begin(now, None);
            let listing = self.tabs.active_mut();
            // An incoming batch can shift the last match. Keep the fast path
            // when the same entry still occupies the cached position.
            if let Some(index) = self.type_ahead.last_match
                && self.type_ahead.marked.is_empty()
            {
                self.type_ahead.last_match = listing.selection.single().and_then(|id| {
                    if listing.rows.get(index).is_some_and(|row| row.ordinal == id) {
                        Some(index)
                    } else {
                        listing.rows.iter().position(|row| row.ordinal == id)
                    }
                });
            }
            let names = listing
                .rows
                .iter()
                .map(|row| row.label.as_ref())
                .enumerate();
            let Some(index) = self.type_ahead.find(text, composing, names) else {
                return;
            };
            listing.select(listing.rows[index].ordinal, false, false);
            listing
                .scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        } else {
            return;
        }
        cx.notify();
    }
}

// Only the currently composing text belongs to the input method. Committed
// characters select rows and never become editable path or file-name text.
impl EntityInputHandler for Explorer {
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(value) = self.type_ahead.replacement(range, text) {
            self.find_name(&value, false, w, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(value) = self.type_ahead.replacement(range, text) {
            self.find_name(&value, true, w, cx);
        }
    }

    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // Keep the mark until find() commits it. The live selection is a
        // preview, not the starting point for another cycle.
        let text = self.type_ahead.marked.clone();
        if !text.is_empty() {
            self.find_name(&text, false, w, cx);
        }
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let end = self.type_ahead.marked.encode_utf16().count();
        (end > 0).then_some(0..end)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.type_ahead.marked.encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text: Vec<_> = self.type_ahead.marked.encode_utf16().collect();
        String::from_utf16(text.get(range)?).ok()
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let tree = self.tree.state.read(cx);
        if tree.focus_handle(cx).is_focused(w) {
            let row = self
                .tree
                .layout
                .visible_bounds(tree.selected_index().unwrap_or(0))?;
            return Some(row.intersect(&self.tree.layout.scroll.bounds()));
        }
        let listing = self.active();
        let selected = listing
            .selection
            .single()
            .and_then(|id| listing.rows.iter().position(|row| row.ordinal == id));
        let scroll = listing.scroll.0.borrow();
        let list = &scroll.base_handle;
        let index = selected
            .unwrap_or_else(|| list.top_item())
            .clamp(list.top_item(), list.bottom_item());
        let mut row = list.bounds_for_item(index)?;
        row.origin += list.offset();
        Some(row.intersect(&list.bounds()))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn paste(&mut self, _: ClipboardItem, _: &mut Window, _: &mut Context<Self>) {}
}

#[test]
fn composing_replaces_the_current_syllable_and_a_pause_starts_a_new_prefix() {
    let mut search = TypeAhead::default();
    let names = ["가방", "가족", "방문"].into_iter().enumerate();
    let now = Instant::now();
    let mut input = |text: &str, composing, time| {
        search.begin(time, None);
        search.find(text, composing, names.clone())
    };
    assert_eq!(input("ㄱ", true, now), None);
    assert_eq!(input("가", true, now), Some(0));
    assert_eq!(input("가", false, now), Some(0));
    assert_eq!(input("족", true, now), Some(1));
    assert_eq!(input("족", false, now), Some(1));
    assert_eq!(input("가", false, now), Some(0));
    assert_eq!(input("방", false, now + Duration::from_secs(2)), Some(2));
}
