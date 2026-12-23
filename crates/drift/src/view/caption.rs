use super::*;

pub(crate) enum Caption {
    Tab(u64),
    TreeRoot,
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
            return self.lines(name, None, None, p);
        }
        if matches!(self, Self::TreeRoot)
            && let Some(host) = crate::platform::named_server(path)
        {
            let hint = view
                .tree
                .server_hint(host)
                .map(|ips| (ips.to_owned(), div().truncate().child(ips.to_owned())));
            return self.lines(name, hint, None, p);
        }
        let hint = crate::platform::parent(path).map(|parent| {
            let content = path_hint(&parent);
            (parent.to_string_lossy().into_owned(), content)
        });
        self.lines(name, hint, None, p)
    }

    pub(super) fn search(self, title: String, has_query: bool, locale: Locale, p: Palette) -> Div {
        let label = locale.text(text::SEARCH_GLOBAL);
        let hint = has_query.then(|| (label.to_owned(), div().truncate().child(label)));
        self.lines(title, hint, None, p)
    }

    pub(super) fn drive(
        self,
        name: String,
        label: &str,
        space: Option<crate::places::DriveSpace>,
        locale: Locale,
        p: Palette,
    ) -> Div {
        let hint = design::VOLUME_LABEL
            .enabled(&p.design)
            .then(|| (label.to_owned(), div().truncate().child(label.to_owned())));
        let space = space
            .filter(|_| matches!(self, Self::TreeRoot) && design::DRIVE_SPACE.enabled(&p.design))
            .map(|space| capacity::render(space, locale, p));
        let name = match self {
            Self::TreeRoot => name.trim_end_matches(['\\', '/']).to_owned(),
            Self::Tab(_) => name,
        };
        self.lines(name, hint, space, p)
    }

    fn lines(
        self,
        name: String,
        hint: Option<(String, Div)>,
        space: Option<AnyElement>,
        p: Palette,
    ) -> Div {
        let (title_id, hint_id): (ElementId, ElementId) = match self {
            Self::Tab(id) => (("tab-title", id).into(), ("tab-parent", id).into()),
            Self::TreeRoot => ("place-title".into(), "place-parent".into()),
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
        let hint = hint.map(|(label, line)| line.id(hint_id).aria_label(label));
        stack(first, hint, p)
    }
}

pub(super) fn stack(first: impl IntoElement, hint: Option<Stateful<Div>>, p: Palette) -> Div {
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
                    .text_color(p.dim.opacity(design::HINT_OPACITY.fraction(&p.design)))
                    .test_support(),
            )
        })
}
