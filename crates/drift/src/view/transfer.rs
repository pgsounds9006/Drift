//! GPUI keeps the in-window gesture until the pointer crosses the viewport.
//! The same captured items support a local drop and a native handoff.
use super::*;
use crate::{filesystem::Transfer, platform};
use drift_core::v1::{DropItems, ItemKind, ItemTarget, Tab, drop_items::Effect};
use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable;
use std::{
    cell::{Cell, OnceCell},
    path::PathBuf,
    rc::Rc,
};

type Paths = Vec<(PathBuf, bool)>;
#[derive(Clone, Default)]
pub(super) struct Pickup(OnceCell<Rc<Batch>>);

// A drop site determines both the accepted gesture and the outline to paint.
#[derive(Clone, Copy)]
pub(super) enum DropSite<'a> {
    ListFolder(&'a Path),
    TreeFolder(&'a Path),
    Tab(&'a Tab),
    TrashRow,
}

fn accepts_pickup(tab: &Tab) -> bool {
    matches!(
        tab.directory_load(),
        Some(Load::Ready(_) | Load::Dormant(_))
    )
}

impl DropSite<'_> {
    fn surface(self, p: Palette) -> Div {
        match self {
            Self::Tab(_) => tabs::tab_feedback(p),
            Self::ListFolder(_) | Self::TreeFolder(_) | Self::TrashRow => list_surface(p),
        }
    }
}

struct Batch {
    origin: crate::listing::ListingOrigin,
    items: Vec<ItemTarget>,
    sources: Option<platform::DropSources>,
    hover: Rc<Cell<Hover>>,
}

#[derive(Clone, Copy, Default)]
enum Hover {
    #[default]
    None,
    Shortcut,
    Folder(Effect),
    Trash,
}

impl Hover {
    fn effect(self, keys: Modifiers) -> Option<Effect> {
        match self {
            Self::Folder(default) => effect(Some(default), keys),
            Self::Trash if !keys.control && !keys.alt => Some(Effect::Move),
            _ => None,
        }
    }
}

#[derive(Clone)]
enum Destination {
    Folder(Rc<PathBuf>),
    Trash,
}

impl Destination {
    fn hover(&self, pickup: &Pickup) -> Hover {
        match self {
            Self::Folder(folder) => pickup.target(folder).map_or(Hover::None, Hover::Folder),
            Self::Trash if pickup.0.get().is_some_and(|batch| batch.sources.is_some()) => {
                Hover::Trash
            }
            Self::Trash => Hover::None,
        }
    }

    fn preview(&self, pickup: &Pickup, keys: Modifiers) -> Option<Effect> {
        let hover = self.hover(pickup);
        if let Some(batch) = pickup.0.get() {
            batch.hover.set(hover);
        }
        hover.effect(keys)
    }
}

fn accepts_transfer(keys: Modifiers) -> bool {
    // Link gestures are not file moves.
    !(keys.alt || keys.control && keys.shift)
}

fn effect(default: Option<Effect>, keys: Modifiers) -> Option<Effect> {
    if !accepts_transfer(keys) {
        return None;
    }
    default.map(|normal| {
        if keys.control {
            Effect::Copy
        } else if keys.shift {
            Effect::Move
        } else {
            normal
        }
    })
}

fn feedback(action: Option<Effect>, window: &mut Window, cx: &mut App) {
    let cursor = match action {
        Some(Effect::Move) => CursorStyle::ClosedHand,
        Some(Effect::Copy) => CursorStyle::DragCopy,
        _ => CursorStyle::OperationNotAllowed,
    };
    if cx.active_drag_cursor_style() != Some(cursor) {
        cx.set_active_drag_cursor_style(cursor, window);
    }
}

impl Pickup {
    fn target(&self, folder: &Path) -> Option<Effect> {
        self.0.get()?.sources.as_ref()?.default_effect(folder)
    }

    // Scrolling can bring a different row under a stationary pointer.
    pub(super) fn preview_trash(&self, window: &mut Window, cx: &mut App) {
        feedback(
            Destination::Trash.preview(self, window.modifiers()),
            window,
            cx,
        );
    }

    pub(super) fn preview_shortcut(&self, inserting: bool) {
        if let Some(batch) = self.0.get() {
            batch.hover.set(if inserting {
                Hover::Shortcut
            } else {
                Hover::None
            });
        }
    }
}

fn offer(paths: Paths, _cx: &mut App) -> Option<ExternalDragPayload> {
    // FileDragPaths can resolve relative names or omit invalid entries. Offer
    // only a complete, absolute group, never a drive or a bare server.
    if paths.is_empty()
        || paths.iter().any(|(p, _)| {
            !p.is_absolute()
                || p.file_name().is_none()
                || p.as_os_str().as_encoded_bytes().contains(&0)
        })
    {
        return None;
    }
    let files = FileDragPaths::new(paths);
    #[cfg(test)]
    _cx.set_global(crate::tests::OfferedFiles(files.clone()));
    Some(ExternalDragPayload::Files(files))
}

impl Explorer {
    pub(super) fn transfer_status(
        &self,
        bar: Stateful<Div>,
        p: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let status = self.transfer_status_data();
        let percent = status.and_then(|job| job.percent);
        let stopping = status.is_some_and(|job| job.stopping);
        // Only the label and meter shrink. Let the outer bar reserve space
        // for the percentage and cancel button alongside other status items.
        let progress = horizontal()
            .id("transfer-status")
            .test_support()
            .gap(GROUP_GAP)
            .child(
                status_text(
                    "transfer-progress",
                    self.locale.text(if stopping {
                        text::TRANSFER_CANCELLING
                    } else {
                        text::TRANSFER_RUNNING
                    }),
                )
                .test_support(),
            )
            .when_some(percent, |row, percent| {
                row.child(
                    proportion_bar(f64::from(percent) / 100., p)
                        .w(px(72.) * p.zoom)
                        .min_w_0(),
                )
            });
        bar.child(progress)
            .when_some(percent, |row, percent| {
                row.child(
                    status_text("transfer-percent", platform::region::percent(percent))
                        .w(px(38.) * p.zoom)
                        .flex_shrink_0()
                        .text_right()
                        .text_color(p.ink)
                        .test_support(),
                )
            })
            .when_some(status, |row, job| {
                row.child(
                    Button::new(("cancel-transfer", job.id))
                        .ghost()
                        .xsmall()
                        .flex_shrink_0()
                        .disabled(stopping)
                        .label(self.locale.text(text::TRANSFER_CANCEL))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.cancel_transfer(job.id, cx);
                        })),
                )
            })
    }

    pub(super) fn file_source(element: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let view = cx.weak_entity();
        element
            .on_drag(Pickup::default(), move |pickup, offset, window, cx| {
                let hover = Rc::new(Cell::new(Hover::None));
                let (locale, name_end, shortcut) = view
                    .update(cx, |view, cx| {
                        let items = view.take_pickup(cx).unwrap_or_default();
                        view.clear_drag();
                        let mut shortcut = None;
                        if view.active().is_directory()
                            && let [item] = items.as_slice()
                            && item.kind() == ItemKind::Folder
                            && let Some(path) = item.path.as_ref().and_then(platform::decode)
                            && view.tree.can_pin(Path::new(&path))
                        {
                            let path = Path::new(&path);
                            view.begin_shortcut(crate::tree::shortcut(path), cx);
                            shortcut =
                                Some(DragPreview::new(view, path, offset, window.scale_factor()));
                        }
                        let sources = platform::DropSources::new(&items);
                        let _ = pickup.0.set(Rc::new(Batch {
                            origin: view.tabs.origin(),
                            items,
                            sources,
                            hover: hover.clone(),
                        }));
                        (
                            view.locale,
                            view.settings.values.name_ellipsis_at_end,
                            shortcut,
                        )
                    })
                    .unwrap_or_else(|_| (Locale::english(), false, None));
                let caption = pickup.0.get().and_then(|batch| batch.caption(locale));
                cx.new(|_| CarriedEntries {
                    caption,
                    name_end,
                    offset,
                    locale,
                    shortcut,
                    hover,
                })
            })
            .external_drag_payload(|pickup: &Pickup, _, cx| {
                let paths = pickup
                    .0
                    .get()?
                    .items
                    .iter()
                    .map(|item| {
                        let path = platform::decode(item.path.as_ref()?)?;
                        Some((PathBuf::from(path), item.kind() == ItemKind::Folder))
                    })
                    .collect::<Option<_>>()?;
                offer(paths, cx)
            })
    }

    fn file_tab_at(&self, at: Point<Pixels>) -> Option<(u64, PathBuf)> {
        let (row, _) = self.tab_at(at)?;
        let tab = self.tabs.ordered().get(row)?;
        if tab.id == self.tabs.active_id() || !accepts_pickup(tab) {
            return None;
        }
        Some((tab.id, path(tab.location()?)?))
    }

    pub(super) fn move_pickup(
        &mut self,
        event: &DragMoveEvent<Pickup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = event.event.position;
        self.track_drag(DragSource::Entries(event.drag(cx).clone()), at, window, cx);
        let tab = self.file_tab_at(at).filter(|(_, folder)| {
            effect(event.drag(cx).target(folder), event.event.modifiers).is_some()
        });
        self.drag.hover(tab, |target| {
            cx.spawn_in(window, async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(550))
                    .await;
                let _ = view.update_in(cx, |this, w, cx| {
                    if cx.has_active_drag()
                        && this.page.is_none()
                        && accepts_transfer(w.modifiers())
                        && this.file_tab_at(w.mouse_position()).as_ref() == Some(&target)
                    {
                        this.dispatch(Intent::ActivateTab(target.0), w, cx);
                    }
                    this.drag.end_hover();
                });
            })
        });
    }

    // The entire row receives drops. Only its existing surface is painted, behind
    // the caption and buttons, even when the pointer is in the gap between rows.
    pub(super) fn file_target<T: InteractiveElement + ParentElement + FluentBuilder>(
        element: T,
        site: DropSite<'_>,
        p: Palette,
        cx: &Context<Self>,
    ) -> T {
        // Internal drags over ordinary tree folders are for pinning.
        let folder = match site {
            DropSite::ListFolder(path) => Some((path.to_owned(), true)),
            DropSite::TreeFolder(path) => Some((path.to_owned(), false)),
            DropSite::Tab(tab) if tab.is_trash() => None,
            DropSite::Tab(tab) => {
                let Some(folder) = tab.location().and_then(path) else {
                    return element;
                };
                Some((folder, accepts_pickup(tab)))
            }
            DropSite::TrashRow => None,
        };
        let (element, destination) = if let Some((path, internal)) = folder {
            if !path.is_absolute() || platform::server(&path).is_some() {
                return element;
            }
            let folder = Rc::new(path);
            let element = Self::external_target(element, folder.clone(), cx);
            (element, internal.then_some(Destination::Folder(folder)))
        } else {
            (element, Some(Destination::Trash))
        };
        let element = element.when(cx.has_active_drag(), |row| {
            row.child(
                div()
                    .absolute()
                    .inset_0()
                    .invisible()
                    .when(!matches!(destination, Some(Destination::Trash)), |layer| {
                        layer.drag_over::<ExternalPaths>(|style, _, _, _| style.visible())
                    })
                    .when_some(destination.clone(), |layer, target| {
                        layer.drag_over::<Pickup>(move |style, pickup, window, _| {
                            if target.hover(pickup).effect(window.modifiers()).is_some() {
                                style.visible()
                            } else {
                                style
                            }
                        })
                    })
                    .child(site.surface(p).bg(p.states.drop_target)),
            )
        });
        let Some(destination) = destination else {
            return element;
        };
        let target = destination.clone();
        element
            .on_drag_move(move |event: &DragMoveEvent<Pickup>, window, cx| {
                if event.bounds.contains(&event.event.position) {
                    let action = target.preview(event.drag(cx), event.event.modifiers);
                    feedback(action, window, cx);
                }
            })
            .on_drop(cx.listener(move |this, pickup: &Pickup, window, cx| {
                this.clear_drag();
                if this.page.is_some() {
                    return;
                }
                let Some(action) = destination.hover(pickup).effect(window.modifiers()) else {
                    return;
                };
                let Some(batch) = pickup.0.get() else {
                    return;
                };
                match &destination {
                    Destination::Trash => {
                        this.recycle_drop(batch.items.clone(), batch.origin, window, cx)
                    }
                    Destination::Folder(folder) => this.transfer_from(
                        batch.origin,
                        Transfer::InternalDrop(DropItems {
                            items: batch.items.clone(),
                            destination: Some(platform::encode(folder.as_os_str())),
                            effect: action.into(),
                        }),
                        window,
                        cx,
                    ),
                }
            }))
    }

    fn folder_payload(&self) -> Option<Paths> {
        let path = self.drag.shortcut()?.source.as_ref()?.folder.as_ref()?;
        Some(vec![(crate::platform::decode(path)?.into(), true)])
    }

    pub(super) fn folder_source(element: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let view = cx.weak_entity();
        element.external_drag_payload(move |_: &DragSource, _, cx| {
            let files = view.read_with(cx, |view, _| view.folder_payload()).ok()??;
            offer(files, cx)
        })
    }

    pub(super) fn drop_target<T: InteractiveElement>(
        element: T,
        destination: &Path,
        p: Palette,
        cx: &Context<Self>,
    ) -> T {
        if !destination.is_absolute() || crate::platform::server(destination).is_some() {
            return element;
        }
        // This parent also receives drag-over events above its child folders.
        // Keep the background weaker than the specific destination.
        Self::external_target(element, Rc::new(destination.to_owned()), cx)
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.rounded(p.design.row_radius).bg(p.states.drop_area)
            })
    }

    fn external_target<T: InteractiveElement>(
        element: T,
        folder: Rc<PathBuf>,
        cx: &Context<Self>,
    ) -> T {
        element.on_drop(cx.listener(move |this, files: &ExternalPaths, window, cx| {
            this.copy_into(&folder, files, window, cx);
        }))
    }
}

impl Batch {
    fn caption(&self, locale: Locale) -> Option<(IconName, SharedString)> {
        match self.items.as_slice() {
            [] => None,
            [item] => {
                let path = platform::decode(item.path.as_ref()?)?;
                let icon = if item.kind() == ItemKind::Folder {
                    IconName::FolderClosed
                } else {
                    IconName::FileText
                };
                Some((icon, label(Path::new(&path)).into()))
            }
            items => Some((
                IconName::Layers,
                text::item_count(locale, items.len()).into(),
            )),
        }
    }
}

struct CarriedEntries {
    caption: Option<(IconName, SharedString)>,
    name_end: bool,
    offset: Point<Pixels>,
    locale: Locale,
    shortcut: Option<DragPreview>,
    hover: Rc<Cell<Hover>>,
}

impl Render for CarriedEntries {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((symbol, caption)) = &self.caption else {
            return div().into_any_element();
        };
        if let Some(shortcut) = &self.shortcut
            && matches!(self.hover.get(), Hover::Shortcut)
        {
            return shortcut
                .draw(false, cx)
                .relative()
                .left(self.offset.x + px(14.))
                .top(self.offset.y + px(12.))
                .into_any_element();
        }
        let hover = self.hover.get();
        let action = hover.effect(window.modifiers());
        let theme = cx.theme();
        horizontal()
            .id("carried-entries")
            .aria_label(caption.clone())
            .relative()
            .left(self.offset.x + px(14.))
            .top(self.offset.y + px(12.))
            .rounded(ROW_RADIUS)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .body_text()
            .px(GROUP_GAP)
            .h(px(32.))
            .gap(ICON_GAP)
            .child(icon(*symbol))
            .child(
                name_label(self.name_end)
                    .max_w(px(240.))
                    .child(caption.clone()),
            )
            .when_some(action, |el, action| {
                el.child(self.locale.text(if matches!(hover, Hover::Trash) {
                    text::TRASH_MOVE
                } else if action == Effect::Move {
                    text::FILE_MOVE
                } else {
                    text::FILE_COPY
                }))
            })
            .on_modifiers_changed(cx.listener(
                |this, change: &ModifiersChangedEvent, window, cx| {
                    let hover = this.hover.get();
                    if matches!(hover, Hover::Folder(_) | Hover::Trash) {
                        feedback(hover.effect(change.modifiers), window, cx);
                        cx.notify();
                    }
                },
            ))
            .test_support()
            .into_any_element()
    }
}
