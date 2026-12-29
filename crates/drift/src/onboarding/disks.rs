//! A single offer follows the favorites tour, or appears on its own after
//! an upgrade. Only an explicit selection registers a drive.
use super::{Workspace, picker};
use crate::{
    explorer::Explorer,
    index::manager::{Command, Service},
    localization::text,
    platform,
    theme::{StateLayers, tokens::*},
};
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
use std::path::PathBuf;

struct Disk {
    path: PathBuf,
    selected: bool,
    covered: bool,
}
#[derive(PartialEq)]
enum Step {
    Ready,
    Registering,
    Deferring,
    Failed,
}

pub(super) struct Choice {
    pub focus: FocusHandle,
    disks: Vec<Disk>,
    step: Step,
}

impl Workspace {
    pub(super) fn offer_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.player.is_some() || self.picker.is_some() || self.copy.is_some() {
            return;
        }
        let Some(service) = cx.try_global::<Service>() else {
            return;
        };
        let state = service.state();
        let failure = state.problem.is_some() || state.unavailable.is_some();
        if state.configuration.introduction_seen
            || (failure
                && self
                    .disks
                    .as_ref()
                    .is_some_and(|d| d.step == Step::Deferring))
        {
            drop(state);
            if self.disks.take().is_some() {
                self.live.read(cx).focus.clone().focus(window, cx);
                cx.notify();
            }
            return;
        }
        if let Some(dialog) = &mut self.disks {
            if dialog.step == Step::Registering && failure {
                drop(state);
                dialog.step = Step::Failed;
                cx.notify();
            }
            return;
        }
        if !state.loaded
            || state.unavailable.is_some()
            || self.live.read(cx).settings.warning.is_some()
            || !service.claim_introduction()
        {
            return;
        }
        let disks = state
            .fixed_roots
            .iter()
            .map(|path| Disk {
                path: path.clone(),
                selected: false,
                covered: state.locations.iter().any(|loc| {
                    platform::path_key(&loc.root).starts_with(&platform::path_key(path))
                }),
            })
            .collect();
        drop(state);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.disks = Some(Choice {
            focus,
            disks,
            step: Step::Ready,
        });
        cx.notify();
    }

    pub(super) fn finish_index(
        &mut self,
        accept: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = &mut self.disks else {
            return;
        };
        if choice.pending() {
            return;
        }
        if !accept && cx.try_global::<Service>().is_none_or(|s| !s.state().loaded) {
            self.disks = None;
            self.live.read(cx).focus.clone().focus(window, cx);
            cx.notify();
            return;
        }
        let selected = choice
            .disks
            .iter()
            .filter(|disk| accept && disk.selected && !disk.covered)
            .map(|disk| disk.path.clone())
            .collect();
        choice.step = if accept {
            Step::Registering
        } else {
            Step::Deferring
        };
        Service::send(cx, Command::Introduce(selected));
        cx.notify();
    }
}

impl Choice {
    fn pending(&self) -> bool {
        matches!(self.step, Step::Registering | Step::Deferring)
    }

    pub fn draw(&self, live: &Explorer, window: &Window, cx: &Context<Workspace>) -> Div {
        let locale = live.locale;
        let theme = cx.theme();
        let layers = StateLayers::new(theme.is_dark());
        let radius = live.settings.resolved_design().row_radius;
        let selectable = self.disks.iter().any(|d| !d.covered);
        let checked = self.disks.iter().any(|d| d.selected && !d.covered);
        let pending = self.pending();
        let failed = self.step == Step::Failed;
        let list = div()
            .id("index-disks")
            .min_h_0()
            .max_h(TWO_LINE_HEIGHT * 6.)
            .overflow_y_scrollbar()
            .children(self.disks.iter().enumerate().map(|(at, disk)| {
                let path = disk.path.to_string_lossy().into_owned();
                let label = path
                    .as_bytes()
                    .first()
                    .and_then(|letter| live.host.places.drive(*letter))
                    .and_then(|info| info.label.as_deref())
                    .map_or_else(|| path.clone(), |label| format!("{path}   {label}"));
                Checkbox::new(("index-disk", at))
                    .w_full()
                    .min_h(ROW_HEIGHT)
                    .px(PANE_INSET)
                    .small()
                    .rounded(radius)
                    .hover(|s| s.bg(layers.hover))
                    .active(|s| s.bg(layers.pressed))
                    .accessibility_label(label.clone())
                    .disabled(disk.covered || pending)
                    .checked(disk.selected)
                    .child(div().flex_1().min_w_0().truncate().body_text().child(label))
                    .when(disk.covered, |row| {
                        row.child(
                            div()
                                .secondary_text()
                                .text_color(theme.muted_foreground)
                                .child(locale.text(text::INDEX_COVERED)),
                        )
                    })
                    .on_change(cx.listener(move |this, &checked, _, cx| {
                        if let Some(choice) = &mut this.disks
                            && !choice.pending()
                            && let Some(disk) = choice.disks.get_mut(at)
                            && !disk.covered
                        {
                            disk.selected = checked;
                            cx.notify();
                        }
                    }))
            }));
        let content = picker::panel(window, cx)
            .when(window.viewport_size().height < px(400.), |panel| {
                panel.gap(INSET).py(GROUP_GAP)
            })
            .child(
                div()
                    .id("index-welcome")
                    .title_text()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(locale.text(text::INDEX_WELCOME))
                    .test_support(),
            )
            .child(
                div()
                    .secondary_text()
                    .text_color(theme.muted_foreground)
                    .child(locale.text(if selectable {
                        text::INDEX_EXPLAIN
                    } else {
                        text::INDEX_NO_NEW_DISKS
                    })),
            )
            .when(!self.disks.is_empty(), |panel| panel.child(list))
            .child(
                div()
                    .secondary_text()
                    .text_color(if failed {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(locale.text(if failed {
                        text::INDEX_OFFER_FAILED
                    } else {
                        text::INDEX_LATER_HINT
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(GROUP_GAP)
                    .flex_shrink_0()
                    .child(
                        Button::new("index-later")
                            .small()
                            .ghost()
                            .disabled(pending)
                            .label(locale.text(if selectable {
                                text::INDEX_LATER
                            } else {
                                text::WINDOW_CLOSE
                            }))
                            .on_click(
                                cx.listener(|this, _, w, cx| this.finish_index(false, w, cx)),
                            ),
                    )
                    .when(selectable, |row| {
                        row.child(
                            Button::new("index-start")
                                .small()
                                .primary()
                                .disabled(!checked || pending)
                                .label(locale.text(text::INDEX_START))
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.finish_index(true, w, cx)),
                                ),
                        )
                    }),
            );
        picker::shield(&self.focus, content)
    }
}
