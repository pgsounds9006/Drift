use super::*;

pub(crate) enum Caption {
    Tab(u64),
    TreeRoot,
    IndexLocation,
}

enum Detail<'a> {
    Text(&'a str),
    Path(std::path::PathBuf),
    Drive {
        label: &'a str,
        space: Option<crate::places::DriveSpace>,
        locale: Locale,
    },
}

pub(super) fn file(
    name: &columns::FileName,
    path: Option<&Path>,
    p: Palette,
    window: &Window,
    cx: &App,
) -> Div {
    let label = name.label(window, cx);
    let Some(path) = path else {
        return label;
    };
    let hint = crate::platform::parent(path)
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| {
            let path: SharedString = parent.to_string_lossy().into_owned().into();
            path_hint(&parent)
                .min_w_0()
                .id(("entry-location", name.ordinal))
                .aria_label(path.clone())
                .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
        });
    stack(label, hint, p)
}

pub(super) fn path_hint(parent: &Path) -> Div {
    // Let text layout elide the middle while retaining the drive or share.
    let (root, tail) = crate::platform::split_root(parent);
    horizontal()
        .child(
            div()
                .flex_shrink_0()
                .truncate()
                .max_w(relative(if tail.as_os_str().is_empty() { 1. } else { 0.5 }))
                .child(root.to_string_lossy().into_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_ellipsis_start()
                .child(tail.to_string_lossy().into_owned()),
        )
}

impl Caption {
    pub(crate) fn tree_height(root: &Path, hide_paths: bool) -> Pixels {
        if crate::platform::drive_letter(root).is_some()
            || (!hide_paths
                && (crate::platform::parent(root).is_some()
                    || crate::platform::named_server(root).is_some()))
        {
            TWO_LINE_HEIGHT
        } else {
            ROW_HEIGHT
        }
    }

    pub(super) fn folder(self, path: &Path, name: String, view: &Explorer, p: Palette) -> Div {
        if let Some(letter) = crate::platform::drive_letter(path) {
            let info = view.host.places.drive(letter);
            let hint = match info {
                Some(drive) => drive
                    .label
                    .as_deref()
                    .unwrap_or_else(|| view.locale.text(drive.kind)),
                None => view.locale.text(text::DRIVE_GENERIC),
            };
            return self.drive(
                name,
                hint,
                info.and_then(|drive| drive.space),
                view.locale,
                p,
            );
        }

        if matches!(self, Self::TreeRoot) && view.settings.values.hide_tree_paths {
            return self.lines(name, None, p);
        }
        if matches!(self, Self::TreeRoot)
            && let Some(host) = crate::platform::named_server(path)
        {
            let hint = view.tree.server_hint(host).map(Detail::Text);
            return self.lines(name, hint, p);
        }
        self.lines(name, crate::platform::parent(path).map(Detail::Path), p)
    }

    pub(super) fn named(self, title: String, subtitle: Option<&'static str>, p: Palette) -> Div {
        self.lines(title, subtitle.map(Detail::Text), p)
    }

    pub(super) fn drive(
        self,
        name: String,
        label: &str,
        space: Option<crate::places::DriveSpace>,
        locale: Locale,
        p: Palette,
    ) -> Div {
        let name = match self {
            Self::TreeRoot => name.trim_end_matches(['\\', '/']).to_owned(),
            Self::Tab(_) | Self::IndexLocation => name,
        };
        self.lines(
            name,
            Some(Detail::Drive {
                label,
                space,
                locale,
            }),
            p,
        )
    }

    fn lines(self, name: String, detail: Option<Detail<'_>>, p: Palette) -> Div {
        let (title_id, hint_id): (ElementId, ElementId) = match self {
            Self::Tab(id) => (("tab-title", id).into(), ("tab-parent", id).into()),
            Self::TreeRoot => ("place-title".into(), "place-parent".into()),
            Self::IndexLocation => ("index-name".into(), "index-parent".into()),
        };
        let text = |label: &str| {
            let label = SharedString::from(label.to_owned());
            div()
                .truncate()
                .id(hint_id.clone())
                .aria_label(label.clone())
                .child(label)
        };
        let (hint, space) = match detail {
            None => (None, None),
            Some(Detail::Text(label)) => (Some(text(label)), None),
            Some(Detail::Path(parent)) => (
                Some(
                    path_hint(&parent)
                        .id(hint_id)
                        .aria_label(parent.to_string_lossy().into_owned()),
                ),
                None,
            ),
            Some(Detail::Drive {
                label,
                space,
                locale,
            }) => (
                p.design.volume_label.then(|| text(label)),
                space
                    .filter(|_| matches!(self, Self::TreeRoot) && p.design.drive_space)
                    .map(|space| capacity::render(space, locale, p)),
            ),
        };
        let title = name_label(p.name_end)
            .id(title_id)
            .aria_label(name.clone())
            .body_text()
            .text_color(p.ink)
            .child(name)
            .test_support();
        let first = match space {
            // Let the gauge extend above and below the text without moving
            // either caption when capacity arrives.
            Some(space) => horizontal()
                .w_full()
                .h(BODY_LINE * p.zoom)
                .gap(TIGHT_GAP)
                .child(title.flex_1())
                .child(space)
                .into_any_element(),
            None => title.w_full().into_any_element(),
        };
        stack(first, hint, p)
    }
}

fn stack(first: impl IntoElement, hint: Option<Stateful<Div>>, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .flex_1()
        .min_w_0()
        .child(first)
        .when_some(hint, |caption, line| {
            caption.child(
                line.w_full()
                    .caption_hint(&p.design)
                    .font_weight(FontWeight::NORMAL)
                    .text_color(p.dim.opacity(p.design.hint_opacity))
                    .test_support(),
            )
        })
}
