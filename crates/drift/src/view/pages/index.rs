use super::*;
use crate::index::manager::{Command, Problem, Schedule, Service, State, Status};
use crate::platform::region;
use drift_core::v1::IndexOmission;
use uuid::Uuid;

#[derive(Clone, Copy)]
enum FolderChoice {
    Register,
    Exclude(Uuid),
    Storage,
}

impl FolderChoice {
    fn label(self) -> Message {
        match self {
            Self::Register => text::INDEX_ADD,
            Self::Exclude(_) => text::INDEX_EXCLUDE,
            Self::Storage => text::INDEX_MOVE,
        }
    }

    fn button(self, locale: Locale, cx: &Context<Explorer>) -> Button {
        let label = locale.text(self.label());
        Button::new(self.label().id())
            .small()
            .label(label)
            .on_click(cx.listener(move |_, _, window, cx| {
                let answer = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(label.into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(mut paths))) = answer.await
                        && let Some(folder) = paths.pop()
                    {
                        let command = match self {
                            Self::Register => Command::Add(folder),
                            Self::Exclude(key) => Command::Exclude(key, folder),
                            Self::Storage => Command::Move(Some(folder)),
                        };
                        let _ = this.update(cx, |_, cx| Service::send(cx, command));
                    }
                })
                .detach();
            }))
    }
}

enum Confirm<'a> {
    Clear,
    Remove(&'a Status),
    Rebuild(&'a Status),
}

impl Confirm<'_> {
    fn button(self, locale: Locale, cx: &Context<Explorer>) -> Button {
        let target = match &self {
            Self::Clear => None,
            Self::Remove(loc) | Self::Rebuild(loc) => Some(loc.root.clone()),
        };
        let (label, hint, command) = match self {
            Self::Clear => (text::INDEX_CLEAR, text::INDEX_CLEAR_HINT, Command::Clear),
            Self::Remove(loc) => (
                text::INDEX_REMOVE,
                text::INDEX_REMOVE_HINT,
                Command::Remove(loc.id),
            ),
            Self::Rebuild(loc) => (
                text::INDEX_REBUILD,
                text::INDEX_REBUILD_HINT,
                Command::Rebuild(loc.id),
            ),
        };
        let name = locale.text(label);
        Button::new(label.id())
            .small()
            .label(name)
            .on_click(cx.listener(move |_, _, window, cx| {
                let detail = target
                    .as_ref()
                    .map(|path| format!("{}\n\n{}", path.display(), locale.text(hint)));
                let reply = window.prompt(
                    PromptLevel::Warning,
                    name,
                    Some(detail.as_deref().unwrap_or_else(|| locale.text(hint))),
                    &[
                        PromptButton::cancel(locale.text(text::FILE_CANCEL)),
                        PromptButton::new(name),
                    ],
                    cx,
                );
                let command = command.clone();
                cx.spawn_in(window, async move |this, cx| {
                    if matches!(reply.await, Ok(1)) {
                        let _ = this.update(cx, |_, cx| Service::send(cx, command));
                    }
                })
                .detach();
            }))
    }
}

fn problem(error: Problem) -> Message {
    match error {
        Problem::Busy => text::INDEX_BUSY,
        Problem::Changed => text::INDEX_CHANGED,
        Problem::Invalid => text::INDEX_INVALID,
        Problem::Overlap => text::INDEX_OVERLAP,
        Problem::Storage => text::INDEX_ERROR,
        Problem::Cancelled => text::FOLDER_READ_CANCELLED,
        Problem::Folder(DirectoryError::UnsupportedLocation) => text::INDEX_UNSUPPORTED,
        Problem::Folder(error) => folder_error(error),
    }
}

fn reason(reason: IndexOmission) -> Message {
    match reason {
        IndexOmission::AccessDenied => text::FOLDER_ACCESS_DENIED,
        IndexOmission::Excluded => text::INDEX_EXCLUDED,
        IndexOmission::SizeUnknown => text::INDEX_UNKNOWN_SIZE,
        IndexOmission::Unavailable => text::INDEX_UNAVAILABLE,
        IndexOmission::Overflow => text::INDEX_OVERFLOW,
        _ => text::INDEX_READ_FAILED,
    }
}

fn path_label(path: &Path) -> impl IntoElement + use<> {
    let label = path.to_string_lossy().into_owned();
    div()
        .id("index-path")
        .min_w_0()
        .flex_1()
        .truncate()
        .aria_label(label.clone())
        .child(label.clone())
        .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
        .test_support()
}

fn items(locale: Locale, count: usize) -> String {
    text::index_verified(locale, region::number(&count.to_string(), true))
}

impl Explorer {
    pub(super) fn index_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let locale = self.locale;
        let Some(service) = cx.try_global::<Service>() else {
            return content.child(
                div()
                    .text_color(p.error)
                    .child(locale.text(text::INDEX_ERROR)),
            );
        };
        let state = service.state();
        if let Some(err) = state.unavailable {
            return content.child(row(
                locale.text(problem(err)),
                Button::new("index-retry")
                    .small()
                    .label(locale.text(text::RETRY))
                    .on_click(cx.listener(|_, _, _, cx| Service::send(cx, Command::Retry))),
                p,
            ));
        }
        let count = state.locations.iter().map(Status::count).sum();
        let paused = state.paused;
        let pause = if paused {
            text::INDEX_RESUME
        } else {
            text::INDEX_PAUSE
        };
        let total = items(locale, count);
        let disk = text::index_disk(
            locale,
            crate::listing::size_label(state.disk_bytes, locale).to_string(),
        );
        content
            .child(
                div()
                    .text_color(p.dim)
                    .secondary_text()
                    .mb(GROUP_GAP)
                    .child(locale.text(text::INDEX_INTRO)),
            )
            .when_some(state.problem, |body, err| {
                body.child(div().text_color(p.error).child(locale.text(problem(err))))
            })
            .when(paused || !state.locations.is_empty(), |body| {
                body.child(row(
                    format!("{total}  ·  {disk}"),
                    Button::new("index-pause")
                        .small()
                        .label(locale.text(pause))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            Service::send(cx, Command::Pause(!paused))
                        })),
                    p,
                ))
            })
            .child(
                horizontal()
                    .mt(scaled(SECTION_TOP))
                    .mb(INSET)
                    .flex_wrap()
                    .gap(INSET)
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(locale.text(text::INDEX_LOCATIONS)),
                    )
                    .child(FolderChoice::Register.button(locale, cx)),
            )
            .when(state.locations.is_empty(), |body| {
                body.child(
                    div()
                        .py(GROUP_GAP)
                        .text_color(p.dim)
                        .child(locale.text(text::INDEX_EMPTY)),
                )
            })
            .children(
                state
                    .locations
                    .iter()
                    .map(|loc| self.index_location(&state, loc, p, cx)),
            )
            .child(heading(locale.text(text::INDEX_STORAGE)))
            .child(horizontal().gap(INSET).child(path_label(&state.storage)))
            .child(
                div()
                    .secondary_text()
                    .text_color(p.dim)
                    .child(locale.text(text::INDEX_STORAGE_HINT)),
            )
            .child(
                horizontal()
                    .mt(GROUP_GAP)
                    .flex_wrap()
                    .gap(INSET)
                    .child(
                        FolderChoice::Storage
                            .button(locale, cx)
                            .disabled(state.busy()),
                    )
                    .when(state.custom_storage, |controls| {
                        controls.child(
                            Button::new("index-default-storage")
                                .small()
                                .label(locale.text(text::INDEX_DEFAULT_STORAGE))
                                .disabled(state.busy())
                                .on_click(cx.listener(|_, _, _, cx| {
                                    Service::send(cx, Command::Move(None))
                                })),
                        )
                    })
                    .child(Confirm::Clear.button(locale, cx).disabled(
                        state.locations.is_empty() || (state.paused && state.disk_bytes == 0),
                    )),
            )
    }

    fn index_location(
        &self,
        state: &State,
        loc: &Status,
        p: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let locale = self.locale;
        let key = loc.id;
        let progress = state.progress(key);
        let active = loc.enabled && !state.paused;
        let busy = progress.is_some() || loc.queued;
        let status = if !loc.enabled {
            text::INDEX_INACTIVE
        } else if state.paused {
            text::INDEX_PAUSED
        } else if busy {
            text::INDEX_QUEUED
        } else if let Some(error) = loc.problem() {
            problem(error)
        } else if loc.pending() {
            text::INDEX_PENDING
        } else if loc
            .omissions()
            .iter()
            .any(|r| *r != IndexOmission::Excluded)
        {
            text::INDEX_PARTIAL
        } else if !loc.verified() {
            text::INDEX_MANUAL_IDLE
        } else if loc.schedule != Schedule::Automatic {
            text::INDEX_SYNCED
        } else {
            text::INDEX_CURRENT
        };
        let mut parts = vec![if let Some(count) = progress {
            text::analysis_visited(locale, region::number(&count.to_string(), true))
        } else {
            locale.text(status).to_owned()
        }];
        if active && !busy && loc.problem().is_none() && loc.verified() {
            parts.push(items(locale, loc.count()));
            parts.extend(
                loc.omissions()
                    .iter()
                    .map(|r| locale.text(reason(*r)).to_owned()),
            );
        }
        if let Some(time) = loc.success().and_then(region::date_time) {
            parts.push(text::index_last(locale, time));
        }
        let line = parts.join("  ·  ");
        let toggle = Switch::new("index-enabled")
            .checked(loc.enabled)
            .accessibility_label(loc.root.to_string_lossy().into_owned())
            .on_change(cx.listener(move |_, &enabled, _, cx| {
                Service::send(cx, Command::Enable(key, enabled))
            }));
        let schedule = self.choice_row(
            ("index-schedule", text::INDEX_SCHEDULE),
            loc.schedule,
            [
                (Schedule::Automatic, "index-auto", text::INDEX_AUTO),
                (Schedule::Hourly, "index-hourly", text::INDEX_HOURLY),
                (Schedule::Manual, "index-manual", text::INDEX_MANUAL),
            ],
            move |_, schedule, _, cx| Service::send(cx, Command::Schedule(key, schedule)),
            p,
            cx,
        );
        div()
            .id(SharedString::from(key.to_string()))
            .flex()
            .flex_col()
            .py(GROUP_GAP)
            .border_b_1()
            .border_color(p.line)
            .gap(INSET)
            .min_w_0()
            .child(
                horizontal()
                    .gap(GROUP_GAP)
                    .child(path_label(&loc.root))
                    .child(toggle),
            )
            .child(
                div()
                    .secondary_text()
                    .text_color(if loc.problem().is_some() {
                        p.error
                    } else {
                        p.dim
                    })
                    .child(line),
            )
            .child(schedule)
            .children(loc.excluded.iter().enumerate().map(|(i, path)| {
                let folder = path.clone();
                horizontal()
                    .id(("index-exclusion", i))
                    .gap(INSET)
                    .child(path_label(path))
                    .child(
                        Button::new("index-include")
                            .small()
                            .label(locale.text(text::INDEX_INCLUDED))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                Service::send(cx, Command::Include(key, folder.clone()))
                            })),
                    )
            }))
            .child(
                horizontal()
                    .gap(INSET)
                    .flex_wrap()
                    .child(
                        Button::new("index-sync")
                            .small()
                            .label(locale.text(text::INDEX_SYNC))
                            .disabled(!active || busy)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                Service::send(cx, Command::Sync(key))
                            })),
                    )
                    .child(
                        Confirm::Rebuild(loc)
                            .button(locale, cx)
                            .disabled(!active || busy),
                    )
                    .child(FolderChoice::Exclude(key).button(locale, cx))
                    .child(Confirm::Remove(loc).button(locale, cx)),
            )
    }
}
