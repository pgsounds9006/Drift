mod editor;
use super::*;
use crate::index::manager::{Command, Problem, Schedule, Service, State, Status};
use crate::platform::region;
use crate::settings::{IndexPage, IndexSection};
use drift_core::v1::{IndexOmission, IndexRefreshPolicy};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum FolderChoice {
    Register,
    Exclude(Uuid),
    Hide(Uuid),
    Storage,
}

impl FolderChoice {
    fn label(self) -> Message {
        match self {
            Self::Register => text::INDEX_ADD,
            Self::Hide(_) => text::INDEX_HIDE,
            Self::Exclude(_) => text::INDEX_EXCLUDE,
            Self::Storage => text::INDEX_MOVE,
        }
    }

    fn button(self, locale: Locale, revision: u64, cx: &Context<Explorer>) -> Button {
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
                            Self::Hide(key) => Command::Hide(key, folder, true),
                            Self::Exclude(key) => Command::Exclude(key, folder),
                            Self::Storage => Command::Move(Some(folder)),
                        };
                        let _ = this.update(cx, |_, cx| {
                            Service::send(cx, Command::At(revision, Box::new(command)))
                        });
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
    fn button(self, locale: Locale, revision: u64, cx: &Context<Explorer>) -> Button {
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
                        let _ = this.update(cx, |_, cx| {
                            Service::send(cx, Command::At(revision, Box::new(command)))
                        });
                    }
                })
                .detach();
            }))
    }
}

fn problem(error: Problem) -> Message {
    match error {
        Problem::Busy => text::INDEX_BUSY,
        Problem::StaleRevision => text::INDEX_STALE,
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
    caption::path_hint(path)
        .id("index-path")
        .flex_1()
        .aria_label(label.clone())
        .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
        .test_support()
}

fn items(locale: Locale, count: usize) -> String {
    text::index_verified(locale, region::number(&count.to_string(), true))
}

fn disclosure(
    section: IndexSection,
    label: String,
    expanded: bool,
    p: Palette,
    cx: &Context<Explorer>,
) -> Stateful<Div> {
    let id = match section {
        IndexSection::Location(_) => "index-details",
        IndexSection::Storage => "index-storage",
    };
    horizontal()
        .id(id)
        .role(Role::Button)
        .aria_expanded(expanded)
        .aria_label(label.clone())
        .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
        .on_click(cx.listener(move |view, _, _, cx| {
            view.settings.index_page.toggle(section);
            cx.notify();
        }))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.underline())
        .flex_1()
        .py(PANE_INSET)
        .px(INSET)
        .gap(ICON_GAP)
        .rounded(ROW_RADIUS)
        .hover(|s| s.bg(p.states.hover))
        .active(|s| s.bg(p.states.pressed))
        .child(
            icon(if expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .text_color(p.dim),
        )
}

impl IndexPage {
    // Move just far enough to see the newly opened controls while keeping
    // the originating row in view. Consume the request on this layout only.
    fn panel(&self, section: IndexSection) -> Div {
        let body = div().flex().flex_col().min_w_0();
        if self.reveal.get() != Some(section) {
            return body;
        }
        let scroll = self.scroll.clone();
        let reveal = self.reveal.clone();
        body.on_children_prepainted(move |children, window, _| {
            let (Some(first), Some(last)) = (children.first(), children.last()) else {
                return;
            };
            if reveal.take() != Some(section) {
                return;
            }
            let viewport = scroll.bounds();
            let distance =
                (last.bottom() + INSET - viewport.bottom()).min(first.top() - viewport.top());
            if distance > px(0.) {
                scroll.set_offset(scroll.offset() - point(px(0.), distance));
                window.on_next_frame(|window, _| window.refresh());
            }
        })
    }
}

impl Explorer {
    pub(super) fn index_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        layout: Layout<'_>,
        cx: &Context<Self>,
    ) -> P {
        let p = layout.p;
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
        if !state.loaded {
            return content.child(
                horizontal()
                    .gap(GROUP_GAP)
                    .child(Spinner::new().small())
                    .child(locale.text(text::SEARCH_LOADING_INDEX)),
            );
        }
        let revision = state.configuration.revision;
        let count: usize = state.locations.iter().map(Status::count).sum();
        let paused = state.paused;
        let empty = state.locations.is_empty();
        let pause = if paused {
            text::INDEX_RESUME
        } else {
            text::INDEX_PAUSE
        };
        let disk = text::index_disk(
            locale,
            crate::listing::size_label(state.disk_bytes, locale).to_string(),
        );
        let summary = if paused {
            locale.text(text::INDEX_PAUSED).to_owned()
        } else if empty {
            locale.text(text::INDEX_LOCATIONS).to_owned()
        } else if state.collecting() && count == 0 {
            locale.text(text::INDEX_PREPARING).to_owned()
        } else if state.collecting() {
            text::index_search_ready(locale, region::number(&count.to_string(), true))
        } else {
            items(locale, count)
        };
        content
            .child(
                horizontal()
                    .w_full()
                    .flex_wrap()
                    .gap(GROUP_GAP)
                    .justify_between()
                    .child(
                        div()
                            .id("index-summary")
                            .aria_label(summary.clone())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(summary)
                            .test_support(),
                    )
                    .child(
                        horizontal()
                            .flex_wrap()
                            .gap(GROUP_GAP)
                            .when(paused || !empty, |controls| {
                                controls.child(
                                    Button::new("index-pause")
                                        .small()
                                        .label(locale.text(pause))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            Service::send(cx, Command::Pause(!paused))
                                        })),
                                )
                            })
                            .child(
                                FolderChoice::Register
                                    .button(locale, revision, cx)
                                    .icon(IconName::Plus),
                            ),
                    ),
            )
            .when_some(state.problem, |body, err| {
                body.child(
                    div()
                        .mt(GROUP_GAP)
                        .text_color(p.error)
                        .child(locale.text(problem(err))),
                )
            })
            .when(empty, |body| {
                body.child(
                    div()
                        .py(SECTION_GAP)
                        .text_color(p.dim)
                        .child(locale.text(text::INDEX_EMPTY))
                        .child(div().secondary_text().child(locale.text(text::INDEX_INTRO))),
                )
            })
            .when(!empty, |body| {
                body.child(heading(locale.text(text::INDEX_LOCATIONS)))
            })
            .when(paused, |body| {
                body.child(
                    div()
                        .secondary_text()
                        .text_color(p.dim)
                        .child(locale.text(text::INDEX_PAUSE_HINT)),
                )
            })
            .children(
                state
                    .locations
                    .iter()
                    .map(|loc| self.index_location(&state, loc, layout, cx)),
            )
            .child(heading(locale.text(text::INDEX_COMMON)))
            .child(editor::rules(locale, &state, None, p, cx))
            .child(self.storage_settings(&state, disk, p, cx))
    }

    fn storage_settings(&self, state: &State, disk: String, p: Palette, cx: &Context<Self>) -> Div {
        let revision = state.configuration.revision;
        let locale = self.locale;
        let section = IndexSection::Storage;
        let expanded = self.settings.index_page.expanded.contains(&section);
        let title = locale.text(text::INDEX_STORAGE);
        self.settings
            .index_page
            .panel(section)
            .mt(scaled(SECTION_TOP))
            .gap(GROUP_GAP)
            .child(
                horizontal().child(
                    disclosure(
                        section,
                        format!("{title}  {disk}  {}", state.storage.display()),
                        expanded,
                        p,
                        cx,
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                horizontal()
                                    .gap(GROUP_GAP)
                                    .flex_wrap()
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                                    .child(div().secondary_text().text_color(p.dim).child(disk)),
                            )
                            .child(
                                horizontal()
                                    .secondary_text()
                                    .text_color(p.dim)
                                    .child(path_label(&state.storage)),
                            ),
                    )
                    .test_support(),
                ),
            )
            .when(expanded, |body| {
                body.child(
                    div()
                        .secondary_text()
                        .text_color(p.dim)
                        .child(locale.text(text::INDEX_STORAGE_HINT)),
                )
                .child(
                    horizontal()
                        .flex_wrap()
                        .gap(GROUP_GAP)
                        .child(
                            FolderChoice::Storage
                                .button(locale, revision, cx)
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
                        .child(Confirm::Clear.button(locale, revision, cx).disabled(
                            state.locations.is_empty() || (state.paused && state.disk_bytes == 0),
                        )),
                )
            })
    }

    fn index_location(
        &self,
        state: &State,
        loc: &Status,
        layout: Layout<'_>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = layout.p;
        let locale = self.locale;
        let key = loc.id;
        let section = IndexSection::Location(key);
        let expanded = self.settings.index_page.expanded.contains(&section);
        let active = loc.enabled && !state.paused;
        let progress = state.progress(key);
        let busy = progress.is_some() || loc.queued;
        let ready = active && !busy;
        let wide = layout.width >= px(620.) * p.zoom;
        let (status, details) = summary(state, loc, locale);
        let policy = refresh_label(loc.refresh, locale);
        let success = loc
            .success()
            .and_then(region::date_time)
            .map(|time| text::index_last(locale, time));
        let explanation = [
            Some(&status),
            details.as_ref(),
            Some(&policy),
            success.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("  ·  ");
        let title = format!("{}\n{explanation}", loc.root.display());
        let sync = locale.text(text::INDEX_SYNC);
        let inset = if wide {
            ICON_SIZE * p.zoom + ICON_GAP + INSET
        } else {
            INSET
        };
        let name = crate::view::label(&loc.root);
        let location = Caption::IndexLocation.folder(&loc.root, name, self, p);
        let status = horizontal()
            .items_start()
            .gap(INSET)
            .text_color(if ready && loc.problem().is_some() {
                p.error
            } else {
                p.ink
            })
            .when(active && progress.is_some(), |line| {
                line.child(Spinner::new().xsmall().color(p.dim))
            })
            .child(div().min_w_0().child(status));
        let detail = |value| div().secondary_text().text_color(p.dim).child(value);
        let summary = if wide {
            horizontal()
                .flex_1()
                .min_w_0()
                .gap(SECTION_GAP)
                .child(location)
                .child(
                    div()
                        .w(relative(0.22))
                        .min_w_0()
                        .child(status)
                        .when_some(details, |body, text| body.child(detail(text))),
                )
                .child(
                    div()
                        .w(relative(0.43))
                        .min_w_0()
                        .child(policy)
                        .when_some(success.clone(), |body, last| body.child(detail(last))),
                )
        } else {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(horizontal().child(location))
                .child(
                    horizontal()
                        .secondary_text()
                        .gap(GROUP_GAP)
                        .flex_wrap()
                        .child(status)
                        .when_some(details, |body, text| body.child(detail(text))),
                )
                .child(detail(policy))
        };
        let row = horizontal()
            .gap(GROUP_GAP)
            .py(INSET)
            .pr(INSET)
            .child(
                disclosure(section, title, expanded, p, cx)
                    .child(summary)
                    .test_support(),
            )
            .child(
                Button::new("index-sync")
                    .small()
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .tooltip(sync)
                    .accessibility_label(format!("{sync}  {}", loc.root.display()))
                    .disabled(!ready)
                    .on_click(
                        cx.listener(move |_, _, _, cx| Service::send(cx, Command::Sync(key))),
                    ),
            )
            .child(
                Switch::new("index-enabled")
                    .checked(loc.enabled)
                    .accessibility_label(loc.root.to_string_lossy().into_owned())
                    .on_change(cx.listener(move |_, &enabled, _, cx| {
                        Service::send(cx, Command::Enable(key, enabled))
                    })),
            );
        self.settings
            .index_page
            .panel(section)
            .id(SharedString::from(key.to_string()))
            .border_b_1()
            .border_color(p.line)
            .min_w_0()
            .child(row)
            .when(expanded, |body| {
                let next = loc
                    .next_scan
                    .and_then(region::date_time)
                    .map(|time| text::index_next(locale, time));
                let times = [success.filter(|_| !wide), next.filter(|_| active)]
                    .into_iter()
                    .flatten();
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .pl(inset)
                        .pr(INSET)
                        .pb(SECTION_GAP)
                        .children(
                            times.map(|time| div().secondary_text().text_color(p.dim).child(time)),
                        )
                        .child(self.location_policy(
                            loc,
                            state.configuration.revision,
                            layout.inset(inset + INSET),
                            cx,
                        ))
                        .child(heading(locale.text(text::INDEX_LOCAL)))
                        .child(editor::rules(locale, state, Some(loc), p, cx))
                        .child(
                            horizontal()
                                .mt(SECTION_GAP)
                                .gap(GROUP_GAP)
                                .flex_wrap()
                                .justify_end()
                                .child(
                                    Confirm::Rebuild(loc)
                                        .button(locale, state.configuration.revision, cx)
                                        .disabled(!ready),
                                )
                                .child(Confirm::Remove(loc).button(
                                    locale,
                                    state.configuration.revision,
                                    cx,
                                )),
                        ),
                )
            })
    }

    fn location_policy(
        &self,
        loc: &Status,
        revision: u64,
        layout: Layout<'_>,
        cx: &Context<Self>,
    ) -> Div {
        let p = layout.p;
        let locale = self.locale;
        let key = loc.id;
        let refresh = loc.refresh;
        let target = editor::Target::from(loc);
        let schedule = layout.choice(
            ("index-schedule", text::INDEX_SCHEDULE),
            Rescan::from(refresh.schedule),
            [
                (Rescan::Manual, "index-manual", text::INDEX_MANUAL),
                (Rescan::Hourly, "index-hourly", text::INDEX_HOURLY),
                (Rescan::Daily, "index-auto", text::INDEX_AUTO),
                (Rescan::Custom, "index-daily", text::INDEX_DAILY),
            ],
            move |_, value, window, cx| {
                let schedule = match value {
                    Rescan::Manual => Schedule::NoSchedule(Default::default()),
                    Rescan::Hourly => Schedule::IntervalMinutes(60),
                    Rescan::Daily => Schedule::IntervalMinutes(1440),
                    Rescan::Custom => {
                        editor::custom(target.clone(), revision, &refresh, locale, window, cx);
                        return;
                    }
                };
                Service::send(
                    cx,
                    Command::At(
                        revision,
                        Box::new(Command::Refresh(
                            key,
                            IndexRefreshPolicy {
                                schedule: Some(schedule),
                                ..refresh
                            },
                        )),
                    ),
                )
            },
            cx,
        );
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(switch_row(
                locale.text(text::INDEX_WATCH),
                None,
                Switch::new("index-watch")
                    .checked(refresh.watch_changes)
                    .on_change(cx.listener(move |_, &watch_changes, _, cx| {
                        Service::send(
                            cx,
                            Command::Refresh(
                                key,
                                IndexRefreshPolicy {
                                    watch_changes,
                                    ..refresh
                                },
                            ),
                        )
                    })),
                p,
            ))
            .child(schedule)
            .child(switch_row(
                locale.text(text::INDEX_RECURSIVE),
                None,
                Switch::new("index-recursive")
                    .checked(loc.recursive)
                    .on_change(cx.listener(move |_, &recursive, _, cx| {
                        Service::send(cx, Command::Recursive(key, recursive))
                    })),
                p,
            ))
            .child(switch_row(
                locale.text(text::INDEX_RETAIN),
                None,
                Switch::new("index-retain")
                    .checked(loc.retain)
                    .on_change(cx.listener(move |_, &keep, _, cx| {
                        Service::send(cx, Command::Retain(key, keep))
                    })),
                p,
            ))
    }
}

fn summary(state: &State, loc: &Status, locale: Locale) -> (String, Option<String>) {
    let status_only = |key| (locale.text(key).to_owned(), None);
    if !loc.enabled {
        return status_only(text::INDEX_INACTIVE);
    }
    if state.paused {
        return status_only(text::INDEX_PAUSED);
    }
    if let Some(count) = state.progress(loc.id) {
        return (
            text::analysis_visited(locale, region::number(&count.to_string(), true)),
            None,
        );
    }
    if loc.queued {
        return status_only(text::INDEX_QUEUED);
    }
    if let Some(error) = loc.problem() {
        return status_only(problem(error));
    }
    let no_watch = loc.verified() && loc.refresh.watch_changes && !loc.watching;
    let status = if loc.pending() {
        text::INDEX_PENDING
    } else if loc
        .omissions()
        .iter()
        .any(|r| *r != IndexOmission::Excluded)
    {
        text::INDEX_PARTIAL
    } else if !loc.verified() {
        text::INDEX_MANUAL_IDLE
    } else if no_watch {
        text::INDEX_NO_WATCH
    } else if !loc.watching {
        text::INDEX_SYNCED
    } else {
        text::INDEX_CURRENT
    };
    let mut parts = Vec::new();
    if loc.verified() {
        parts.push(items(locale, loc.count()));
    }
    if no_watch && status != text::INDEX_NO_WATCH {
        parts.push(locale.text(text::INDEX_NO_WATCH).to_owned());
    }
    parts.extend(
        loc.omissions()
            .iter()
            .map(|r| locale.text(reason(*r)).to_owned()),
    );
    (
        locale.text(status).to_owned(),
        (!parts.is_empty()).then(|| parts.join("  ·  ")),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rescan {
    Manual,
    Hourly,
    Daily,
    Custom,
}

impl From<Option<Schedule>> for Rescan {
    fn from(value: Option<Schedule>) -> Self {
        match value {
            Some(Schedule::IntervalMinutes(60)) => Self::Hourly,
            Some(Schedule::IntervalMinutes(1440)) => Self::Daily,
            Some(Schedule::IntervalMinutes(_) | Schedule::DailyLocalMinute(_)) => Self::Custom,
            _ => Self::Manual,
        }
    }
}

fn refresh_label(refresh: IndexRefreshPolicy, locale: Locale) -> String {
    let mut parts = Vec::new();
    if refresh.watch_changes {
        parts.push(locale.text(text::INDEX_WATCH).to_owned());
    }
    match refresh.schedule {
        Some(Schedule::DailyLocalMinute(m)) => parts.push(text::index_every_day(
            locale,
            format!("{:02}:{:02}", m / 60, m % 60),
        )),
        Some(Schedule::IntervalMinutes(60)) => {
            parts.push(locale.text(text::INDEX_HOURLY).to_owned())
        }
        Some(Schedule::IntervalMinutes(1440)) => {
            parts.push(locale.text(text::INDEX_EVERY_24H).to_owned())
        }
        Some(Schedule::IntervalMinutes(m)) => {
            parts.push(text::index_minutes(locale, m.to_string()))
        }
        _ if !refresh.watch_changes => parts.push(locale.text(text::INDEX_ON_DEMAND).to_owned()),
        _ => {}
    }
    parts.join("  ·  ")
}
