use super::{Entry, Store, Workspace, lesson, platform, shortcut};
use crate::{
    feedback::Notice,
    localization::{Message, text},
    theme::tokens::*,
};
use drift_core::v1::{ActionError, Empty, Shortcut, ShortcutEdit, shortcut_edit::Operation};
use futures_util::future::{Either, select};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        scroll::ScrollableElement,
    },
    prelude::*,
    *,
};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, LazyLock},
    time::Duration,
};

static APP_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../resources/drift.svg").to_vec(),
    ))
});

struct Candidate {
    path: PathBuf,
    checked: bool,
    registered: bool,
}

pub(super) struct Picker {
    pub focus: FocusHandle,
    entry: Entry,
    query: Option<Task<()>>,
    message: Message,
    folders: Vec<Candidate>,
    demo: bool,
}

impl Workspace {
    fn register(&self, folders: &[Shortcut], cx: &mut Context<Self>) {
        self.live.update(cx, |live, cx| {
            for folder in folders {
                live.tree.edit(
                    ShortcutEdit {
                        target: Some(folder.clone()),
                        operation: Some(Operation::Ensure(Empty {})),
                        ..Default::default()
                    },
                    &live.host.places,
                    cx,
                );
            }
            live.save_shortcuts(cx);
            cx.notify();
        });
    }

    pub(super) fn choose(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.player.is_some()
            || self.picker.is_some()
            || self.disks.is_some()
            || cx.has_active_drag()
        {
            return;
        }
        let live = self.live.read(cx);
        match &entry {
            Entry::First(defaults) => {
                // Keep both defaults even if the lookup stalls or the user skips.
                if live.tree.shortcut_count() != 0 {
                    return;
                }
                self.register(defaults, cx);
                self.live.update(cx, |live, cx| live.remember_tabs(cx));
            }
            Entry::Upgrade => {
                // Never cover a storage warning or replace a restored session.
                if live.settings.profile.favorites_import_accepted.is_some()
                    || live.settings.warning.is_some()
                    || !live.tabs.can_save()
                    || !live.host.shortcuts.as_ref().is_some_and(Store::readable)
                {
                    return;
                }
            }
            Entry::Settings => {}
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let folders = (self.live.read(cx).host.favorites)();
        let query = cx.spawn_in(window, async move |this, cx| {
            let timeout = cx.background_executor().timer(Duration::from_secs(5));
            let result = match select(folders, timeout).await {
                Either::Left((result, _)) => result.map(|list| {
                    list.folders
                        .iter()
                        .filter_map(platform::decode)
                        .map(PathBuf::from)
                        .collect()
                }),
                Either::Right(_) => Err(ActionError::Unavailable),
            };
            let _ = this.update_in(cx, |this, w, cx| this.loaded(result, w, cx));
        });
        self.picker = Some(Picker {
            focus,
            demo: !matches!(entry, Entry::Settings)
                || !self.live.read(cx).settings.values.skip_import_demo,
            entry,
            query: Some(query),
            folders: Vec::new(),
            message: text::FAVORITES_LOADING,
        });
        cx.notify();
    }

    pub(super) fn loaded(
        &mut self,
        folders: Result<Vec<PathBuf>, ActionError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        picker.query = None;
        let tree = &self.live.read(cx).tree;
        picker.message = match folders {
            Ok(paths) => {
                let mut seen = HashSet::new();
                for path in paths {
                    let key = platform::path_key(&path);
                    let registered = tree.shortcut_state().pinned(&key);
                    if tree.shortcut_state().can_pin(&key)
                        && (matches!(picker.entry, Entry::Settings) || !registered)
                        && seen.insert(key)
                    {
                        picker.folders.push(Candidate {
                            path,
                            checked: true,
                            registered,
                        });
                    }
                }
                text::FAVORITES_EMPTY
            }
            Err(_) => text::FAVORITES_FAILED,
        };
        if picker.folders.is_empty() && !matches!(picker.entry, Entry::Settings) {
            self.confirm(window, cx);
        }
        cx.notify();
    }

    pub(super) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker.take()
            && !matches!(picker.entry, Entry::Settings)
        {
            self.live.update(cx, |live, cx| {
                live.change_settings_and_profile(
                    |_, profile| profile.favorites_import_accepted = Some(false),
                    cx,
                );
            });
        }
        self.live.read(cx).focus.clone().focus(window, cx);
        self.offer_index(window, cx);
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        let live = self.live.read(cx);
        let first = matches!(picker.entry, Entry::First(_));
        let manual = matches!(picker.entry, Entry::Settings);
        let mut demo = match picker.entry {
            Entry::First(defaults) => defaults,
            _ => Vec::new(),
        };
        let mut additions = Vec::new();
        for item in picker.folders {
            if !item.checked || !live.tree.can_pin(&item.path) {
                continue;
            }
            let target = shortcut(&item.path);
            if !live.tree.pinned(&item.path) {
                additions.push(target.clone());
            }
            demo.push(target);
        }
        if picker.demo && !demo.is_empty() {
            self.preview(first, window, cx);
        }
        self.live.update(cx, |live, cx| {
            live.change_settings_and_profile(
                |p, profile| {
                    if manual {
                        p.skip_import_demo = !picker.demo;
                    }
                    if !additions.is_empty() {
                        profile.favorites_import_accepted = Some(true);
                    } else if !manual {
                        profile.favorites_import_accepted = Some(false);
                    }
                },
                cx,
            );
        });
        if !additions.is_empty() {
            self.live.update(cx, |live, cx| {
                live.notify(Notice::Message(text::FAVORITES_IMPORTED), cx)
            });
            self.register(&additions, cx);
        }
        if self.copy.is_some() {
            self.animate(lesson::import(lesson::Lesson { folders: demo }), window, cx);
        } else {
            self.live.read(cx).focus.clone().focus(window, cx);
        }
        self.offer_index(window, cx);
        cx.notify();
    }
}

impl Picker {
    pub(super) fn draw(
        &self,
        live: &crate::explorer::Explorer,
        window: &Window,
        cx: &Context<Workspace>,
    ) -> Div {
        let theme = cx.theme();
        let locale = live.locale;
        let design = live.settings.resolved_design();
        let count = self.folders.iter().filter(|item| item.checked).count();
        let new_count = self
            .folders
            .iter()
            .filter(|item| item.checked && !item.registered)
            .count();
        let onboarding = !matches!(self.entry, Entry::Settings);
        let mut panel = panel(window, cx)
            .when(onboarding, |panel| {
                panel
                    .when(window.viewport_size().height < px(400.), |panel| {
                        panel.gap(INSET).py(GROUP_GAP)
                    })
                    .child(
                        div()
                            .id("onboarding-welcome")
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .gap(SECTION_GAP)
                            .pb(INSET)
                            .child(img(APP_ICON.clone()).size(px(56.)).flex_shrink_0())
                            .child(
                                div()
                                    .title_text()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(locale.text(text::FAVORITES_WELCOME)),
                            )
                            .test_support(),
                    )
            })
            .child(
                div()
                    .text_size(px(17.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(locale.text(text::FAVORITES_TITLE)),
            );
        if self.folders.is_empty() {
            panel = panel.child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(locale.text(self.message)),
            );
        } else {
            let all = Checkbox::new("favorites-all")
                .small()
                .checked(count == self.folders.len())
                .indeterminate(count > 0 && count < self.folders.len())
                .label(format!(
                    "{}  {count} / {}",
                    locale.text(text::SELECT_ALL),
                    self.folders.len()
                ))
                .on_change(cx.listener(|this, &checked, _, cx| {
                    if let Some(picker) = &mut this.picker {
                        for item in &mut picker.folders {
                            item.checked = checked;
                        }
                        cx.notify();
                    }
                }));
            let list = div()
                .id("favorite-folders")
                .min_h_0()
                .max_h(TWO_LINE_HEIGHT * 7.)
                .overflow_y_scrollbar()
                .children(self.folders.iter().enumerate().map(|(index, item)| {
                    let path = &item.path;
                    let name = platform::folder_name(path).to_string_lossy().into_owned();
                    let full = path.to_string_lossy().into_owned();
                    Checkbox::new(("favorite", index))
                        .w_full()
                        .min_h(TWO_LINE_HEIGHT)
                        .py(TIGHT_GAP)
                        .px(PANE_INSET)
                        .small()
                        .rounded(design.row_radius)
                        .hover(|style| {
                            style.bg(crate::theme::StateLayers::new(theme.is_dark()).hover)
                        })
                        .checked(item.checked)
                        .accessibility_label(full.clone())
                        .tooltip(full.clone())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().body_text().child(name))
                                .child(
                                    div()
                                        .truncate()
                                        .text_ellipsis_start()
                                        .caption_hint(&design)
                                        .text_color(
                                            theme.muted_foreground.opacity(design.hint_opacity),
                                        )
                                        .child(full),
                                ),
                        )
                        .when(item.registered, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .secondary_text()
                                    .text_color(theme.muted_foreground)
                                    .child(locale.text(text::FAVORITES_ADDED)),
                            )
                        })
                        .on_change(cx.listener(move |this, &value, _, cx| {
                            if let Some(picker) = &mut this.picker {
                                picker.folders[index].checked = value;
                                cx.notify();
                            }
                        }))
                }));
            if matches!(self.entry, Entry::First(_)) {
                panel = panel.child(
                    div()
                        .secondary_text()
                        .text_color(theme.muted_foreground)
                        .child(locale.text(text::FAVORITES_DEFAULT)),
                );
            }
            panel = panel.child(all).child(list);
        }
        let actions = div()
            .flex()
            .items_center()
            .gap(GROUP_GAP)
            .flex_shrink_0()
            .when(!onboarding && !self.folders.is_empty(), |row| {
                row.child(
                    Checkbox::new("import-demo")
                        .small()
                        .checked(self.demo)
                        .label(locale.text(text::FAVORITES_DEMO))
                        .on_change(cx.listener(|this, &value, _, cx| {
                            if let Some(picker) = &mut this.picker {
                                picker.demo = value;
                                cx.notify();
                            }
                        })),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("import-cancel")
                    .small()
                    .ghost()
                    .label(if onboarding {
                        locale.text(text::FAVORITES_SKIP)
                    } else if self.folders.is_empty() {
                        locale.text(text::WINDOW_CLOSE)
                    } else {
                        locale.text(text::FILE_CANCEL)
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
            )
            .when(!self.folders.is_empty(), |row| {
                row.child(
                    Button::new("import-confirm")
                        .small()
                        .primary()
                        .disabled(count == 0)
                        .label(if new_count > 0 || count == 0 {
                            text::favorites_count(locale, new_count)
                        } else if self.demo {
                            locale.text(text::FAVORITES_PREVIEW).to_owned()
                        } else {
                            locale.text(text::FAVORITES_CONFIRM).to_owned()
                        })
                        .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                )
            });
        shield(&self.focus, panel.child(actions))
    }
}

pub(super) fn panel(window: &Window, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap(SECTION_GAP)
        .w(px(468.))
        .max_w((window.viewport_size().width - px(32.)).max(px(0.)))
        .max_h((window.viewport_size().height - px(32.)).max(px(0.)))
        .p(SECTION_GAP)
        .bg(theme.background)
        .text_color(theme.foreground)
        .rounded(px(12.))
        .shadow_lg()
        .body_text()
        .font_family(FONT_FAMILY)
}

pub(super) fn shield(focus: &FocusHandle, panel: Div) -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .track_focus(focus)
        .flex()
        .items_center()
        .justify_center()
        .bg(black().opacity(0.28))
        .child(panel)
}
