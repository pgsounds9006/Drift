use super::item_list::{
    ColumnSpec, Editor, Item, ItemList, PathHeading, Pickup, Source, file_editor, live_item,
};
use super::*;
use crate::{
    explorer::LocalAction as Command,
    listing::{Listing, ListingSource},
};
use gpui_kit::component::{
    Disableable,
    menu::{ContextMenuExt, PopupMenuItem},
};

struct History;
struct Recycle;
struct Results;

const NAME: Field = Field::File(Column::Name);
const SIZE: Field = Field::File(Column::Size);
const MODIFIED: Field = Field::File(Column::Modified);

impl<S: Source> ItemList<S> {
    fn details(
        source: S,
        location: Message,
        fields: &[(Field, Message)],
        view: &Explorer,
        width: Pixels,
        p: Palette,
        window: &Window,
    ) -> Self {
        let list = view.active();
        let date = view.column_metrics(window).modified.max(px(118.) * p.zoom);
        let drag = view
            .column_drag
            .filter(|d| d.tab == view.session.active_tab_id && d.next.is_some());
        let heading = |title| {
            label_width(window, view.locale.text(title).into(), SECONDARY_SIZE).ceil()
                + PANE_INSET * 2.
                + ICON_SIZE * p.zoom
                + INSET
        };
        let path = PathHeading {
            title: location,
            width: heading(location),
        };
        let mut columns = Vec::with_capacity(fields.len() + 1);
        for (field, title) in
            std::iter::once((NAME, text::COLUMN_ITEM)).chain(fields.iter().copied())
        {
            let (id, default) = match field {
                NAME => ("sort-name", px(280.) * p.zoom),
                Field::Location => unreachable!("location shares the item column"),
                Field::Time => ("sort-time", date),
                MODIFIED => ("sort-modified", date),
                SIZE => ("sort-size", px(76.) * p.zoom),
            };
            let (min, max) = field.limits();
            let minimum = if field == NAME {
                heading(title) + path.width
            } else {
                min * p.zoom
            };
            let width = drag
                .filter(|d| d.field == field)
                .and_then(|d| d.next)
                .or_else(|| {
                    list.details
                        .widths
                        .iter()
                        .find_map(|(k, n)| (*k == field).then_some(*n))
                })
                .map(|n| px(n as f32) * p.zoom)
                .unwrap_or(default)
                .clamp(minimum, max * p.zoom);
            columns.push(ColumnSpec {
                field,
                header: (id, title),
                width,
                path: (field == NAME).then_some(path),
            });
        }
        Self {
            source,
            columns,
            viewport: width,
            short_date: false,
        }
    }
}

fn toggle(list: &mut Listing, field: Field) {
    let options = &mut list.details;
    options.ascending = options.field != field || !options.ascending;
    options.field = field;
}

fn sort_local(view: &mut Explorer, field: Field, cx: &mut Context<Explorer>) {
    let list = view.listings.get_mut(&view.session.active_tab_id).unwrap();
    toggle(list, field);
    list.details.sort(&mut list.rows);
    cx.notify();
}

impl Source for History {
    type Item = Item;
    const ROW: &'static str = "result";
    const AREA: &'static str = "results";
    fn item(&self, v: &Explorer, index: usize) -> Option<Item> {
        let list = v.active();
        let row = list.rows.get(index)?.clone();
        let d = list.details.entries.get(row.ordinal as usize)?;
        let when = d.time.map(|time| {
            let full = crate::platform::region::date_time(time / 1_000_000).unwrap_or_default();
            let relative = search::visit_time(v.locale, time);
            (full.clone().into(), format!("{relative} · {full}").into())
        });
        Some(Item {
            row,
            path: d.path.clone(),
            probe: Probe::Ordinary,
            measured: None,
            when,
        })
    }
    fn sort(v: &mut Explorer, f: Field, cx: &mut Context<Explorer>) {
        sort_local(v, f, cx)
    }
    fn bind(
        v: &Explorer,
        el: Stateful<Div>,
        item: &Item,
        _: Palette,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        let folder = item.path.clone();
        let el = el.on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |v, _, w, cx| v.open_recent_folder(folder.clone(), w, cx)),
        );
        local_menu(v, el, item, cx)
    }
}

impl Source for Recycle {
    type Item = Item;
    const ROW: &'static str = "trash-row";
    const AREA: &'static str = "trash-list";
    fn item(&self, v: &Explorer, index: usize) -> Option<Item> {
        let list = v.active();
        let row = list.rows.get(index)?.clone();
        let ordinal = row.ordinal as usize;
        let d = list.details.entries.get(ordinal)?;
        let id = list.trash()?.ids.get(ordinal)?;
        let when = d
            .time
            .and_then(crate::platform::region::date_time)
            .map(|s| (s.clone().into(), s.into()));
        Some(Item {
            row,
            path: d.path.clone(),
            probe: Probe::Recycled(id.as_slice().into()),
            measured: None,
            when,
        })
    }
    fn sort(v: &mut Explorer, f: Field, cx: &mut Context<Explorer>) {
        sort_local(v, f, cx)
    }
    fn bind(
        v: &Explorer,
        el: Stateful<Div>,
        item: &Item,
        _: Palette,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        local_menu(v, el, item, cx)
    }
}

impl Source for Results {
    type Item = Item;
    const ROW: &'static str = "result";
    const AREA: &'static str = "results";
    const PICKUP: Option<Pickup<Item>> = Some(Self::pickup);
    const EDITOR: Option<Editor<Item>> = Some(file_editor);
    fn current(list: &Listing, item: &Item) -> bool {
        list.search()
            .and_then(|s| s.hit(item.row.ordinal as usize))
            .is_some_and(|hit| {
                hit.item.path == item.path && hit.item.directory == item.row.directory
            })
    }
    fn prepare(v: &mut Explorer, range: std::ops::Range<usize>, cx: &mut Context<Explorer>) {
        v.fetch_pages(range, cx);
    }
    fn item(&self, v: &Explorer, index: usize) -> Option<Item> {
        let list = v.active();
        let hit = list.search()?.hit(index)?;
        let probe = Scan::Search(list.displayed.sequence())
            .probe(hit.item.directory, hit.file.may_be_placeholder);
        Some(Item {
            row: hit.file.clone(),
            path: hit.item.path.clone(),
            measured: None,
            probe,
            when: None,
        })
    }
    fn order(v: &Explorer) -> (Field, bool) {
        let search = v.session.active_tab().unwrap().search().unwrap();
        (Field::from_search(search.order()), search.descending)
    }
    fn sort(v: &mut Explorer, f: Field, cx: &mut Context<Explorer>) {
        v.start_search_in(
            v.session.active_tab_id,
            crate::search::SearchStart::Sort(f.search_order()),
            cx,
        );
    }
    fn bind(
        v: &Explorer,
        el: Stateful<Div>,
        item: &Item,
        p: Palette,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        live_item(
            v,
            el,
            item,
            Target::Search(item.row.ordinal as usize),
            p,
            cx,
        )
    }
}

impl Results {
    fn pickup(
        v: &Explorer,
        el: Stateful<Div>,
        item: &Item,
        _: drift_core::v1::EntryPress,
        cx: &Context<Explorer>,
    ) -> Stateful<Div> {
        let origin = v.listing_origin();
        let picked = crate::search::Hit {
            path: item.path.clone(),
            directory: item.row.directory,
        };
        let index = item.row.ordinal as usize;
        Explorer::file_source(el, cx, false, move |v| {
            if v.listing_origin() != origin {
                return None;
            }
            let list = v.active();
            list.search()?.drag_items(index, &picked, &list.selection)
        })
    }
}

fn local_menu(
    view: &Explorer,
    el: Stateful<Div>,
    item: &Item,
    cx: &Context<Explorer>,
) -> AnyElement {
    use gpui_kit::assets::IconName as Art;
    let Some(actions) = view.active().source.local_actions() else {
        return el.test_support().into_any_element();
    };
    let owner = cx.weak_entity();
    let origin = view.listing_origin();
    let ordinal = item.row.ordinal;
    let locale = view.locale;
    el.child(
        div()
            .id(("row-menu", ordinal))
            .absolute()
            .inset_0()
            .context_menu(move |menu, window, cx| {
                let Ok(Some((selected, busy))) = owner.update(cx, |view, cx| {
                    if view.listing_origin() != origin {
                        return None;
                    }
                    let list = view.listings.get_mut(&origin.tab())?;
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
                                    if view.listing_origin() != origin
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
            }),
    )
    .test_support()
    .into_any_element()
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
        let message = match &list.source {
            ListingSource::Directory { .. } | ListingSource::Analysis(_) => return body,
            ListingSource::Trash(trash) => {
                let table = ItemList::details(
                    Recycle,
                    text::COLUMN_ORIGINAL,
                    &[
                        (Field::Time, text::COLUMN_REMOVED),
                        (SIZE, text::COLUMN_SIZE),
                        (MODIFIED, text::COLUMN_MODIFIED),
                    ],
                    self,
                    width,
                    p,
                    window,
                );
                body = body.child(table.header(self, p, cx));
                if trash.incomplete {
                    body = body.child(
                        div()
                            .p(PANE_INSET)
                            .text_color(p.error)
                            .child(self.locale.text(text::TRASH_INCOMPLETE)),
                    );
                }
                if !list.rows.is_empty() {
                    return body.child(table.body(self, p, cx));
                }
                if list.scan.is_some() {
                    text::TRASH_LOADING
                } else if trash.incomplete {
                    return body;
                } else {
                    trash.error.unwrap_or(text::TRASH_EMPTY)
                }
            }
            ListingSource::History => {
                let table = ItemList::details(
                    History,
                    text::COLUMN_LOCATION,
                    &[(Field::Time, text::COLUMN_VISITED)],
                    self,
                    width,
                    p,
                    window,
                );
                body = body.child(table.header(self, p, cx));
                if !list.rows.is_empty() {
                    return body.child(table.body(self, p, cx));
                }
                if self.recent.has_entries() {
                    text::SEARCH_NO_RESULTS
                } else {
                    text::HISTORY_EMPTY
                }
            }
            ListingSource::Search(search) => {
                if search.total.unwrap_or(0) == 0 {
                    return self.results(search, p, cx);
                }
                let table = ItemList::details(
                    Results,
                    text::COLUMN_LOCATION,
                    &[(MODIFIED, text::COLUMN_MODIFIED), (SIZE, text::COLUMN_SIZE)],
                    self,
                    width,
                    p,
                    window,
                );
                return body
                    .child(table.header(self, p, cx))
                    .child(table.body(self, p, cx));
            }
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
