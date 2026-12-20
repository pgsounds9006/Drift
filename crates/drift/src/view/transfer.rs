//! GPUI keeps the in-window gesture until the pointer crosses the viewport.
//! Freeze one native snapshot at pickup. Never re-read a later selection.
use super::*;
use std::{cell::Cell, path::PathBuf};

type Paths = Vec<(PathBuf, bool)>;
#[derive(Default)]
pub(super) struct Pickup(Cell<Option<Paths>>);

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
    pub(super) fn file_source(
        element: Stateful<Div>,
        cx: &Context<Self>,
        snapshot: impl Fn(&mut Self) -> Option<Paths> + 'static,
    ) -> Stateful<Div> {
        let view = cx.weak_entity();
        element
            .on_drag(Pickup::default(), move |pickup, offset, _, cx| {
                let (paths, locale) = view
                    .update(cx, |view, _| (snapshot(view), view.locale))
                    .unwrap_or_else(|_| (None, Locale::english()));
                let count = paths.as_ref().map_or(0, Vec::len);
                pickup.0.set(paths);
                cx.new(|_| CarriedEntries {
                    count,
                    offset,
                    locale,
                })
            })
            .external_drag_payload(|pickup: &Pickup, _, cx| offer(pickup.0.take()?, cx))
    }

    fn folder_payload(&self) -> Option<Paths> {
        let path = self
            .shortcut_drag
            .as_ref()?
            .source
            .as_ref()?
            .folder
            .as_ref()?;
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
        color: Hsla,
        cx: &Context<Self>,
    ) -> T {
        if !destination.is_absolute() || crate::platform::server(destination).is_some() {
            return element;
        }
        let folder = destination.to_owned();
        element
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(color))
            .on_drop(cx.listener(move |this, files: &ExternalPaths, window, cx| {
                this.copy_into(&folder, files, window, cx);
            }))
    }
}

struct CarriedEntries {
    count: usize,
    offset: Point<Pixels>,
    locale: Locale,
}

impl Render for CarriedEntries {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.count == 0 {
            return div().into_any_element();
        };
        let theme = cx.theme();
        horizontal()
            .id("carried-entries")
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
            .child(Icon::new(gpui_kit::assets::IconName::Layers).size(ICON_SIZE))
            .child(text::item_count(self.locale, self.count))
            .test_support()
            .into_any_element()
    }
}
