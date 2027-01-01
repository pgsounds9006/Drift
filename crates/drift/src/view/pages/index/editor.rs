//! Editors keep their draft local to a single opening. Submit against the
//! revision that was displayed, even if another window changes the settings.
use super::*;
use crate::view::controls::Checkbox;
use drift_core::v1::{IndexConfiguration, IndexNameRules, IndexRules};
use gpui_kit::component::{WindowExt, dialog::DialogId};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

fn field(initial: String, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        let mut field = InputState::new(window, cx);
        field.set_value(initial, window, cx);
        field
    })
}

/// Capture the address shown to the user together with the registration the
/// command will affect. A draft never follows the current row or selection.
#[derive(Clone)]
pub(super) struct Target {
    key: Uuid,
    root: PathBuf,
}

impl From<Status<'_>> for Target {
    fn from(loc: Status<'_>) -> Self {
        Self {
            key: loc.id,
            root: loc.root.to_owned(),
        }
    }
}

fn target(location: Option<&Target>, locale: Locale) -> impl IntoElement + use<> {
    let label = location
        .map(|t| t.root.to_string_lossy().into_owned())
        .unwrap_or_else(|| locale.text(text::INDEX_COMMON).to_owned());
    let body = match location {
        Some(t) => caption::path_hint(&t.root),
        None => div().child(label.clone()),
    };
    body.id("index-rule-target")
        .font_family(FONT_FAMILY)
        .body_text()
        .mb(INSET)
        .aria_label(label.clone())
        .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
        .test_support()
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Editing,
    Invalid,
    Saving,
    Failed(Problem),
}

struct Save<T> {
    id: Cell<Option<DialogId>>,
    phase: Cell<Phase>,
    // A stale reply requires checking the edited field on the next Apply.
    revision: Cell<Option<u64>>,
    base: RefCell<T>,
}

impl<T: Clone> Save<T> {
    fn new(revision: u64, base: T) -> Rc<Self> {
        Rc::new(Self {
            id: Cell::new(None),
            phase: Cell::new(Phase::Editing),
            revision: Cell::new(Some(revision)),
            base: RefCell::new(base),
        })
    }

    fn baseline(
        &self,
        cx: &App,
        rebase: impl FnOnce(&IndexConfiguration, &T) -> Option<T>,
    ) -> Option<(u64, T)> {
        let base = self.base.borrow();
        if let Some(revision) = self.revision.get() {
            return Some((revision, base.clone()));
        }
        let config = &cx.try_global::<Service>()?.state().configuration;
        Some((config.revision, rebase(config, &base)?))
    }

    fn message(&self, locale: Locale, invalid: impl FnOnce() -> Option<String>) -> Option<String> {
        match self.phase.get() {
            Phase::Failed(error) => Some(locale.text(problem(error)).to_owned()),
            Phase::Invalid => invalid(),
            _ => None,
        }
    }
}

/// Enter and Apply read the same input. Only retry against a newer revision
/// when the field being edited still matches the last acknowledged value.
fn actions<T: Clone + 'static, Value: PartialEq + 'static>(
    locale: Locale,
    save: &Rc<Save<T>>,
    read: impl Fn(&App) -> Option<Value> + Clone + 'static,
    rebase: impl Fn(&IndexConfiguration, &T) -> Option<T> + Clone + 'static,
    edit: impl Fn(&mut T, &Value) -> Command + Clone + 'static,
) -> (
    Div,
    impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
) {
    let state = save.clone();
    let confirm = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
        if state.phase.get() == Phase::Saving {
            return false;
        }
        window.refresh();
        let Some(input) = read(cx) else {
            state.phase.set(Phase::Invalid);
            return false;
        };
        let Some((revision, mut value)) = state.baseline(cx, &rebase) else {
            state.phase.set(Phase::Failed(Problem::StaleRevision));
            return false;
        };
        state.phase.set(Phase::Saving);
        let reply = Service::submit(cx, command::at(revision, edit(&mut value, &input)));
        let read = read.clone();
        let state = state.clone();
        let handle = window.window_handle();
        cx.spawn(async move |cx| {
            let result = reply.await;
            let _ = handle.update(cx, |_, window, cx| {
                match result {
                    Ok(revision) => {
                        state.phase.set(Phase::Editing);
                        state.revision.set(Some(revision));
                        state.base.replace(value);
                        if read(cx).as_ref() == Some(&input)
                            && let Some(id) = state.id.get()
                        {
                            window.close_dialog_by_id(id, cx);
                        }
                    }
                    Err(error) => {
                        if error == Problem::StaleRevision {
                            state.revision.set(None);
                        }
                        state.phase.set(Phase::Failed(error));
                    }
                }
                window.refresh();
            });
        })
        .detach();
        false
    };
    let apply = confirm.clone();
    let buttons = horizontal()
        .justify_end()
        .gap(GROUP_GAP)
        .child(
            Button::new("index-cancel")
                .small()
                .ghost()
                .label(locale.text(text::FILE_CANCEL))
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
        .child(
            Button::new("index-apply")
                .small()
                .primary()
                .label(locale.text(text::INDEX_APPLY))
                .disabled(save.phase.get() == Phase::Saving)
                .on_click(move |event, window, cx| {
                    apply(event, window, cx);
                }),
        );
    (buttons, confirm)
}

// The dialog body scrolls independently. Keep the rejection and the
// action that caused it visible together, including at minimum height.
fn footer(buttons: Div, error: Option<String>, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(GROUP_GAP)
        .when_some(error, |footer, message| {
            footer.child(
                div()
                    .id("index-validation")
                    .role(Role::Alert)
                    .aria_label(message.clone())
                    .secondary_text()
                    .text_color(cx.theme().danger)
                    .child(message)
                    .test_support(),
            )
        })
        .child(buttons)
}

#[derive(Clone, Copy)]
enum Range {
    Collection,
    Search,
}

impl Range {
    fn field(self, rules: &IndexRules) -> Option<&IndexNameRules> {
        match self {
            Self::Collection => rules.collection.as_ref(),
            Self::Search => rules.search.as_ref(),
        }
    }

    fn title(self) -> Message {
        match self {
            Self::Collection => text::INDEX_COLLECT_RULES,
            Self::Search => text::INDEX_SEARCH_RULES,
        }
    }

    fn help(self) -> Message {
        match self {
            Self::Collection => text::INDEX_COLLECT_HINT,
            Self::Search => text::INDEX_HIDE_HINT,
        }
    }

    fn id(self, common: bool) -> &'static str {
        match (self, common) {
            (Self::Collection, true) => "index-common-collection",
            (Self::Collection, false) => "index-collection-rules",
            (Self::Search, true) => "index-common-search",
            (Self::Search, false) => "index-search-rules",
        }
    }
}

pub(super) fn rules(
    locale: Locale,
    state: &State,
    location: Option<Status<'_>>,
    p: Palette,
    cx: &Context<Explorer>,
) -> Div {
    let config = &state.configuration;
    let revision = config.revision;
    let rules = match location {
        Some(loc) => loc.config.rules.as_ref(),
        None => config.common.as_ref(),
    };
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .children([Range::Collection, Range::Search].map(|range| {
            let key = location.map(|l| l.id);
            let title = locale.text(range.title());
            let target = location.map(Target::from);
            let scope = location
                .map(|loc| loc.root.to_string_lossy())
                .unwrap_or_else(|| locale.text(text::INDEX_COMMON).into());
            let snapshot = rules.cloned().unwrap_or_default();
            let active = range.field(&snapshot).is_some();
            let edit = Button::new(range.id(key.is_none()))
                .small()
                .label(locale.text(text::INDEX_RULE_EDIT))
                .accessibility_label(format!(
                    "{scope}  {title}  {}",
                    locale.text(text::INDEX_RULE_EDIT)
                ))
                .when(active, |button| button.icon(IconName::Check))
                .on_click(cx.listener(move |_, _, window, cx| {
                    let editor = RuleEditor {
                        range,
                        revision,
                        location: target.clone(),
                        locale,
                        previous: snapshot.clone(),
                    };
                    editor.open(window, cx);
                }));
            let hint = match range {
                Range::Collection => text::INDEX_COLLECT_SUMMARY,
                Range::Search => text::INDEX_SEARCH_SUMMARY,
            };
            let buttons =
                horizontal()
                    .gap(INSET)
                    .flex_wrap()
                    .child(edit)
                    .when_some(key, |buttons, key| {
                        let add = match range {
                            Range::Collection => FolderChoice::Exclude(key),
                            Range::Search => FolderChoice::Hide(key),
                        };
                        buttons.child(add.button(locale, revision, cx))
                    });
            let summary = rules
                .and_then(|r| range.field(r))
                .map(|rules| pattern_summary(locale, rules));
            let row = setting_item(div(), p)
                .min_w_0()
                .flex()
                .flex_col()
                .py(PANE_INSET)
                .gap(INSET)
                .child(
                    horizontal()
                        .flex_wrap()
                        .gap(GROUP_GAP)
                        .justify_between()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(148.))
                                .max_w_full()
                                .child(title)
                                .child(
                                    div()
                                        .secondary_text()
                                        .text_color(p.dim)
                                        .child(locale.text(hint)),
                                ),
                        )
                        .child(buttons),
                )
                .when_some(summary, |row, summary| {
                    row.child(
                        div()
                            .id((range.id(key.is_none()), 1_usize))
                            .secondary_text()
                            .truncate()
                            .child(summary.clone())
                            .tooltip(move |w, cx| Tooltip::new(summary.clone()).build(w, cx)),
                    )
                });
            let Some(loc) = location else {
                return row;
            };
            let key = loc.id;
            let (folders, group, id, label) = match range {
                Range::Collection => (
                    &loc.config.excluded,
                    "index-exclusion",
                    "index-include",
                    text::INDEX_INCLUDED,
                ),
                Range::Search => (
                    &loc.config.hidden,
                    "index-hidden",
                    "index-unhide",
                    text::INDEX_UNHIDE,
                ),
            };
            row.children(folders.iter().enumerate().filter_map(|(i, value)| {
                let path = PathBuf::from(platform::decode(value)?);
                let folder = value.clone();
                Some(
                    horizontal()
                        .id((group, i))
                        .gap(INSET)
                        .child(path_label(&path))
                        .child(
                            Button::new(id)
                                .small()
                                .ghost()
                                .label(locale.text(label))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let command = match range {
                                        Range::Collection => {
                                            command::location(key, Edit::Include(folder.clone()))
                                        }
                                        Range::Search => {
                                            command::location(key, Edit::Show(folder.clone()))
                                        }
                                    };
                                    submit_index(cx, command)
                                })),
                        ),
                )
            }))
        }))
}

fn pattern_summary(locale: Locale, rules: &IndexNameRules) -> String {
    let mut parts = Vec::new();
    for (key, patterns) in [
        (text::INDEX_RULE_FOLDERS, &rules.exclude_folders),
        (text::INDEX_RULE_FILES, &rules.include_files),
        (text::INDEX_RULE_EXCEPT, &rules.exclude_files),
    ] {
        if !patterns.is_empty() {
            parts.push(format!("{}  {}", locale.text(key), patterns.join("; ")));
        }
    }
    if rules.exclude_hidden {
        parts.push(locale.text(text::INDEX_RULE_HIDDEN).into());
    }
    if rules.exclude_system_managed {
        parts.push(locale.text(text::INDEX_RULE_SYSTEM).into());
    }
    parts.join("  ·  ")
}

struct RuleEditor {
    range: Range,
    location: Option<Target>,
    previous: IndexRules,
    revision: u64,
    locale: Locale,
}

impl RuleEditor {
    fn open(self, window: &mut Window, cx: &mut App) {
        let Self {
            range,
            location,
            previous,
            revision,
            locale,
        } = self;
        let key = location.as_ref().map(|loc| loc.key);
        let draft = Draft::new(range.field(&previous), window, cx);
        let state = Save::new(revision, previous);
        let save = state.clone();
        let id = window.open_dialog(cx, move |dialog, _, cx| {
            let inputs = draft.clone();
            let (submit, confirm) = actions(
                locale,
                &save,
                move |cx| inputs.read(cx).ok(),
                move |config, base| {
                    let rules = match key {
                        Some(key) => config
                            .registrations
                            .iter()
                            .find(|loc| loc.id == key.as_bytes())?
                            .rules
                            .clone(),
                        None => config.common.clone(),
                    }
                    .unwrap_or_default();
                    (range.field(&rules) == range.field(base)).then_some(rules)
                },
                move |rules, input| {
                    let new = (*input != IndexNameRules::default()).then(|| input.clone());
                    match range {
                        Range::Collection => rules.collection = new,
                        Range::Search => rules.search = new,
                    }
                    command::rules(key, rules.clone())
                },
            );
            let reset = draft.clone();
            let reset_error = save.clone();
            let buttons = horizontal()
                .w_full()
                .justify_between()
                .child(
                    Button::new("index-reset-rules")
                        .small()
                        .ghost()
                        .label(locale.text(text::INDEX_RULE_CLEAR))
                        .on_click(move |_, window, cx| {
                            reset.clear(window, cx);
                            if reset_error.phase.get() != Phase::Saving {
                                reset_error.phase.set(Phase::Editing);
                            }
                            window.refresh();
                        }),
                )
                .child(submit);
            let message = save.message(locale, || {
                draft.read(cx).err().map(|i| {
                    format!(
                        "{}  ·  {}",
                        locale.text(RULE_FIELDS[i].1),
                        locale.text(text::INDEX_PATTERN_INVALID)
                    )
                })
            });
            let hint = if key.is_some() {
                text::INDEX_LOCAL_HINT
            } else {
                text::INDEX_COMMON_HINT
            };
            dialog
                .title(locale.text(range.title()))
                .centered()
                .w(px(460.))
                .overlay_closable(false)
                .on_ok(confirm)
                .child(target(location.as_ref(), locale))
                .child(
                    div()
                        .secondary_text()
                        .text_color(cx.theme().muted_foreground)
                        .mb(SECTION_GAP)
                        .child(format!(
                            "{} {}",
                            locale.text(hint),
                            locale.text(range.help())
                        )),
                )
                .child(draft.draw(locale))
                .child(
                    div()
                        .mt(GROUP_GAP)
                        .secondary_text()
                        .text_color(cx.theme().muted_foreground)
                        .child(locale.text(text::INDEX_PATTERN_HINT)),
                )
                .footer(footer(buttons, message, cx))
        });
        state.id.set(Some(id));
    }
}

const RULE_FIELDS: [(&str, Message); 3] = [
    ("index-folders", text::INDEX_RULE_FOLDERS),
    ("index-only", text::INDEX_RULE_ONLY),
    ("index-except", text::INDEX_RULE_EXCEPT),
];

#[derive(Clone)]
struct Draft {
    fields: [Entity<InputState>; 3],
    hidden: Rc<Cell<bool>>,
    system: Rc<Cell<bool>>,
}

impl Draft {
    fn new(rules: Option<&IndexNameRules>, window: &mut Window, cx: &mut App) -> Self {
        let initial = rules.cloned().unwrap_or_default();
        Self {
            fields: [
                initial.exclude_folders,
                initial.include_files,
                initial.exclude_files,
            ]
            .map(|patterns| field(patterns.join("; "), window, cx)),
            hidden: Rc::new(Cell::new(initial.exclude_hidden)),
            system: Rc::new(Cell::new(initial.exclude_system_managed)),
        }
    }
    fn clear(&self, window: &mut Window, cx: &mut App) {
        for field in &self.fields {
            field.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.hidden.set(false);
        self.system.set(false);
    }

    fn read(&self, cx: &App) -> Result<IndexNameRules, usize> {
        let patterns = |index: usize| {
            self.fields[index]
                .read(cx)
                .value()
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    drift_index::NameFilter::valid_pattern(s)
                        .then(|| s.to_owned())
                        .ok_or(index)
                })
                .collect::<Result<_, _>>()
        };
        Ok(IndexNameRules {
            exclude_folders: patterns(0)?,
            include_files: patterns(1)?,
            exclude_files: patterns(2)?,
            exclude_hidden: self.hidden.get(),
            exclude_system_managed: self.system.get(),
        })
    }

    fn draw(&self, locale: Locale) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(GROUP_GAP)
            .children(
                RULE_FIELDS
                    .into_iter()
                    .zip(&self.fields)
                    .map(|((id, title), input)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(INSET)
                            .body_text()
                            .child(locale.text(title))
                            .child(
                                Input::new(input)
                                    .id(id)
                                    .small()
                                    .aria_label(locale.text(title)),
                            )
                    }),
            )
            .children(
                [
                    (
                        "index-rule-hidden",
                        text::INDEX_RULE_HIDDEN,
                        self.hidden.clone(),
                    ),
                    (
                        "index-rule-system",
                        text::INDEX_RULE_SYSTEM,
                        self.system.clone(),
                    ),
                ]
                .map(|(id, label, checked)| {
                    Checkbox::new(id, checked.get())
                        .label(locale.text(label))
                        .on_change(move |&enabled, window, _| {
                            checked.set(enabled);
                            window.refresh();
                        })
                }),
            )
    }
}

fn parse(text: &str) -> Option<Schedule> {
    let text = text.trim();
    if let Some((hours, minutes)) = text.split_once(':') {
        let h = hours.parse::<u32>().ok()?;
        let m = minutes.parse::<u32>().ok()?;
        (h < 24 && m < 60 && minutes.len() == 2).then(|| Schedule::DailyLocalMinute(h * 60 + m))
    } else {
        text.parse::<u32>()
            .ok()
            .filter(|&n| n != 0)
            .map(Schedule::IntervalMinutes)
    }
}

pub(super) fn custom(
    location: Target,
    revision: u64,
    refresh: &IndexRefreshPolicy,
    locale: Locale,
    window: &mut Window,
    cx: &mut App,
) {
    let initial = match refresh.schedule {
        Some(Schedule::DailyLocalMinute(m)) => format!("{:02}:{:02}", m / 60, m % 60),
        Some(Schedule::IntervalMinutes(n)) if n != 60 && n != 1440 => n.to_string(),
        _ => "03:00".into(),
    };
    let key = location.key;
    let editor = field(initial, window, cx);
    editor.update(cx, |input, cx| input.select_all(window, cx));
    let state = Save::new(revision, *refresh);
    let save = state.clone();
    let id = window.open_dialog(cx, move |dialog, _, cx| {
        let value = editor.clone();
        let (buttons, confirm) = actions(
            locale,
            &save,
            move |cx| parse(&value.read(cx).value()),
            move |config, base| {
                let current = config
                    .registrations
                    .iter()
                    .find(|loc| loc.id == key.as_bytes())?
                    .refresh?;
                (current.schedule == base.schedule).then_some(current)
            },
            move |policy, &schedule| {
                policy.schedule = Some(schedule);
                command::location(key, Edit::Refresh(*policy))
            },
        );
        let message = save.message(locale, || {
            parse(&editor.read(cx).value())
                .is_none()
                .then(|| locale.text(text::INDEX_TIME_INVALID).to_owned())
        });
        let title = locale.text(text::INDEX_SCHEDULE);
        dialog
            .title(title)
            .centered()
            .w(px(380.))
            .overlay_closable(false)
            .on_ok(confirm)
            .child(target(Some(&location), locale))
            .child(
                div()
                    .secondary_text()
                    .text_color(cx.theme().muted_foreground)
                    .mb(GROUP_GAP)
                    .child(locale.text(text::INDEX_TIME_HINT)),
            )
            .child(
                Input::new(&editor)
                    .id("index-time")
                    .small()
                    .aria_label(title),
            )
            .footer(footer(buttons, message, cx))
    });
    state.id.set(Some(id));
}

#[cfg(test)]
mod tests {
    use super::{Schedule, parse};
    #[test]
    fn midnight_and_intervals_are_distinct() {
        assert_eq!(parse("00:00"), Some(Schedule::DailyLocalMinute(0)));
        assert_eq!(parse("90"), Some(Schedule::IntervalMinutes(90)));
        for invalid in ["0", "03:65", "24:00", "3:0", "-1", ""] {
            assert_eq!(parse(invalid), None);
        }
    }
}
