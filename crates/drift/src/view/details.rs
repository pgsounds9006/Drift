use super::item_list::{DetailRows, Item, ItemList, Source};
use super::*;
use crate::{
    explorer::LocalAction as Command,
    listing::{Listing, ListingSource},
};
use gpui_kit::component::{
    Disableable,
    menu::{ContextMenuExt, PopupMenuItem},
};

impl Source for DetailRows {
    fn current(list: &Listing, item: &Item) -> bool {
        let Some(search) = list.search() else {
            return true;
        };
        search.hit(item.row.ordinal as usize).is_some_and(|hit| {
            hit.item.path == item.path && hit.item.directory == item.row.directory
        })
    }

    fn prepare(v: &mut Explorer, range: std::ops::Range<usize>, cx: &mut Context<Explorer>) {
        if v.active().search().is_some() {
            v.fetch_pages(range, cx);
        }
    }

    fn item(&self, v: &Explorer, index: usize) -> Option<Item> {
        let list = v.active();
        if let Some(search) = list.search() {
            let hit = search.hit(index)?;
            let probe = hit
                .icon_scan
                .clone()
                .probe(hit.item.directory, hit.file.may_be_placeholder);
            return Some(Item {
                row: hit.file.clone(),
                path: hit.item.path.clone(),
                measured: None,
                probe,
                when: None,
            });
        }

        let row = list.rows.get(index)?.clone();
        let ordinal = row.ordinal as usize;
        let entry = list.details.entries.get(ordinal)?;
        let (probe, when) = match &list.source {
            ListingSource::Collection { .. } => (Probe::Ordinary, None),
            ListingSource::History => {
                let when = entry.time.map(|time| {
                    let full =
                        crate::platform::region::date_time(time / 1_000_000).unwrap_or_default();
                    let relative = search::visit_time(v.locale, time);
                    (full.clone().into(), format!("{relative} · {full}").into())
                });
                (Probe::Ordinary, when)
            }
            ListingSource::Trash(trash) => {
                let id = trash.ids.get(ordinal)?;
                let when = entry
                    .time
                    .and_then(crate::platform::region::date_time)
                    .map(|s| (s.clone().into(), s.into()));
                (Probe::Recycled(id.as_slice().into()), when)
            }
            _ => return None,
        };
        Some(Item {
            row,
            path: entry.path.clone(),
            probe,
            measured: None,
            when,
        })
    }

    fn order(v: &Explorer) -> (Field, bool) {
        if let Some(search) = v.tabs.active_tab().and_then(|tab| tab.search()) {
            return (Field::from_search(search.order()), search.descending);
        }
        let details = &v.active().details;
        (details.field, !details.ascending)
    }

    fn sort(v: &mut Explorer, field: Field, cx: &mut Context<Explorer>) {
        match &v.active().source {
            ListingSource::Search(_) => v.start_search_in(
                v.tabs.active_id(),
                crate::search::SearchStart::Sort(field.search_order()),
                cx,
            ),
            ListingSource::Collection { .. } | ListingSource::History | ListingSource::Trash(_) => {
                let id = v.tabs.active_id();
                let list = v.tabs.active_mut();
                let options = &mut list.details;
                options.ascending = options.field != field || !options.ascending;
                options.field = field;
                let mut rows = list.unfiltered_rows().clone();
                list.details.sort(&mut rows);
                list.set_rows(rows, id, cx);
                cx.notify();
            }
            ListingSource::Directory { .. } | ListingSource::Analysis(_) => {}
        }
    }
}

pub(super) fn local_menu(
    view: &Explorer,
    ordinal: u64,
    cx: &Context<Explorer>,
) -> Option<impl IntoElement + use<>> {
    use gpui_kit::assets::IconName as Art;
    let actions = view.active().source.local_actions()?;
    let owner = cx.weak_entity();
    let origin = view.tabs.origin();
    let locale = view.locale;
    let layer = div()
        .id(("row-menu", ordinal))
        .absolute()
        .inset_0()
        .context_menu(move |menu, window, cx| {
            let Ok(Some((selected, busy))) = owner.update(cx, |view, cx| {
                if view.tabs.origin() != origin {
                    return None;
                }
                let list = view.tabs.listing_mut(origin.tab())?;
                if !list.selection.contains(ordinal) {
                    list.select(ordinal, false, false);
                }
                let selected = list.selection.ordinals.clone();
                cx.notify();
                Some((selected, view.transferring()))
            }) else {
                return menu;
            };
            let mut menu = crate::menu::popup(window, cx, menu);
            for &command in actions {
                let (label, icon, disabled) = match command {
                    Command::Visit => (text::MENU_OPEN, Art::FolderOpen, selected.len() != 1),
                    Command::Reveal => (text::MENU_REVEAL, Art::Folder, selected.len() != 1),
                    Command::Copy => (text::FILE_COPY, Art::Copy, false),
                    Command::CopyPath => (text::FILE_COPY_PATH, Art::Link, false),
                    Command::OriginalPath => (text::TRASH_COPY_PATH, Art::Link, false),
                    Command::Forget => (text::HISTORY_REMOVE, Art::ListX, false),
                    Command::Restore => (text::TRASH_RESTORE, Art::Undo2, busy),
                    Command::Purge => (text::FILE_DELETE_PERMANENTLY, Art::Trash, busy),
                };
                let owner = owner.clone();
                let current = selected.clone();
                menu = menu.item(
                    PopupMenuItem::new(locale.text(label))
                        .icon(icon)
                        .disabled(disabled)
                        .on_click(move |_, w, cx| {
                            let _ = owner.update(cx, |view, cx| {
                                if view.tabs.origin() != origin
                                    || view.active().selection.ordinals != current
                                {
                                    return;
                                }
                                view.focus.focus(w, cx);
                                view.invoke_local(command, w, cx);
                            });
                        }),
                );
            }
            menu
        });
    Some(layer)
}

impl Explorer {
    pub(super) fn detail_contents(
        &self,
        width: Pixels,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let list = self.active();
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden();
        if let Some(search) = list.search()
            && search.total.unwrap_or(0) == 0
        {
            return self.results(search, p, cx);
        }
        let Some(table) = ItemList::details(self, width, p, window) else {
            return body;
        };
        body = body.child(table.header(self, p, cx));
        if list.trash().is_some_and(|trash| trash.incomplete) {
            body = body.child(
                div()
                    .p(PANE_INSET)
                    .text_color(p.error)
                    .child(self.locale.text(text::TRASH_INCOMPLETE)),
            );
        }
        if list.row_order().len() != 0 {
            return body.child(table.body(self, p, cx));
        }
        let message = match &list.source {
            ListingSource::Trash(_) if list.scan.is_some() => text::TRASH_LOADING,
            ListingSource::Trash(trash) if trash.incomplete => return body,
            ListingSource::Trash(trash) => trash.error.unwrap_or(text::TRASH_EMPTY),
            ListingSource::Collection { .. } => text::SEARCH_NO_RESULTS,
            ListingSource::History if self.recent.has_entries() => text::SEARCH_NO_RESULTS,
            ListingSource::History => text::HISTORY_EMPTY,
            _ => return body,
        };
        body.child(
            div()
                .id("search-message")
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.dim)
                .child(self.locale.text(message))
                .test_support(),
        )
    }

    pub(super) fn trash_controls(&self, cx: &Context<Self>) -> Div {
        horizontal()
            .child(
                Button::new("trash-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .accessibility_label(self.locale.text(text::MENU_REFRESH))
                    .tooltip(self.locale.text(text::MENU_REFRESH))
                    .disabled(self.active().scan.is_some())
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.dispatch(Intent::Refresh(Empty {}), w, cx)
                    })),
            )
            .child(
                Button::new("trash-restore")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::assets::IconName::Undo2)
                    .label(self.locale.text(text::TRASH_RESTORE))
                    .disabled(self.active().selection.ordinals.is_empty() || self.transferring())
                    .on_click(
                        cx.listener(|this, _, w, cx| this.invoke_local(Command::Restore, w, cx)),
                    ),
            )
    }
}
