use super::*;
use crate::settings::keyboard::Slot;

fn launch_hint(locale: Locale, assigned: bool, cx: &App) -> Note<'static> {
    use drift_core::v1::RegistrationState as State;
    match crate::lifetime::tray(cx).map(|tray| tray.activation_status()) {
        Some(State::RepairRequired) => Note::Error(locale.text(text::KEYBOARD_LAUNCH_FAILED)),
        _ if !assigned => Note::Hint(locale.text(text::KEYBOARD_LAUNCH_DISABLED).into()),
        None => Note::Hint(locale.text(text::KEYBOARD_LAUNCH_QUICK).into()),
        Some(State::On) => Note::Hint(locale.text(text::KEYBOARD_LAUNCH_ACTIVE).into()),
        Some(State::Conflict) => Note::Error(locale.text(text::KEYBOARD_LAUNCH_CONFLICT)),
        Some(_) => Note::Error(locale.text(text::KEYBOARD_LAUNCH_FAILED)),
    }
}

impl Explorer {
    pub(super) fn keyboard_settings<P: ParentElement + FluentBuilder>(
        &self,
        mut content: P,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> P {
        let keyboard = &self.settings.keyboard;
        if keyboard.path.is_some() {
            let controls = horizontal()
                .gap(INSET)
                .flex_wrap()
                .child(
                    Button::new("edit-keybindings")
                        .small()
                        .disabled(keyboard.saving)
                        .label(self.locale.text(text::KEYBOARD_EDIT))
                        .on_click(cx.listener(|this, _, window, cx| this.edit_config(window, cx))),
                )
                .child(
                    Button::new("reload-keybindings")
                        .small()
                        .disabled(keyboard.saving)
                        .label(self.locale.text(text::KEYBOARD_RELOAD))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.reload_config(window, cx)),
                        ),
                );
            content = content.child(row("config.toml", controls, p));
            if let Some(error) = keyboard.error.as_ref() {
                content = content.child(
                    div()
                        .py(INSET)
                        .text_color(p.error)
                        .child(text::keyboard_error(self.locale, error.as_str())),
                );
            }
        }
        let Some(editor) = &keyboard.editor else {
            return content;
        };
        let disabled = keyboard.saving || keyboard.error.is_some() || keyboard.path.is_none();
        let Some((search, query)) = self.command_search("key-search", p, window, cx) else {
            return content;
        };
        let mut rows = Slot::groups(&keyboard.map);
        let customized = rows.iter().any(|(slot, keys)| slot.customized(keys));
        content = content.child(
            horizontal()
                .py(INSET)
                .gap(INSET)
                .flex_wrap()
                .child(search)
                .child(
                    Button::new("reset-keybindings")
                        .small()
                        .disabled(disabled || !customized)
                        .label(self.locale.text(text::KEYBOARD_RESET_ALL))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.begin_binding(None, window, cx)),
                        ),
                ),
        );
        if editor.reset_all {
            content = content.child(row(
                self.locale.text(text::KEYBOARD_CONFIRM),
                self.confirm_binding(true, cx),
                p,
            ));
        } else {
            content = content.child(
                div()
                    .secondary_text()
                    .text_color(p.dim)
                    .py(INSET)
                    .child(self.locale.text(text::KEYBOARD_HELP)),
            );
        }
        let matches = |s: &str| s.to_lowercase().contains(&query);
        let mut show_ranges = false;
        for (command, id, ctrl_id, alt_id) in [
            (Control::ActivateTab, "tab-keys", "tabs-ctrl", "tabs-alt"),
            (
                Control::OpenCustomLocation,
                "location-keys",
                "locations-ctrl",
                "locations-alt",
            ),
        ] {
            let label = control_name(self.locale, command);
            let ctrl = Slot::number_range(&keyboard.map, command, false);
            let alt = Slot::number_range(&keyboard.map, command, true);
            let visible = matches(label)
                || (ctrl && matches("Ctrl+1–9"))
                || (alt && matches("Alt+1–9"))
                || keyboard
                    .map
                    .bindings
                    .iter()
                    .any(|b| b.command() == command && matches(&b.chord()));
            if !visible {
                continue;
            }
            show_ranges = true;
            let group = ButtonGroup::new(id)
                .small()
                .child(
                    Button::new(ctrl_id)
                        .label("Ctrl+1–9")
                        .selected(ctrl)
                        .disabled(disabled),
                )
                .child(
                    Button::new(alt_id)
                        .label("Alt+1–9")
                        .selected(alt)
                        .disabled(disabled),
                )
                .on_click(cx.listener(move |this, indices: &Vec<usize>, _, cx| {
                    if let Some(&index) = indices.first() {
                        this.set_number_keys(command, index == 1, cx);
                    }
                }));
            let controls = horizontal()
                .gap(INSET)
                .when(!ctrl && !alt, |el| {
                    el.child(
                        div()
                            .text_color(p.dim)
                            .child(self.locale.text(text::KEYBOARD_CUSTOM)),
                    )
                })
                .child(group);
            content = content.child(row(label, controls, p));
            if let Some((slot, problem)) = &editor.problem
                && slot.numbered_for(command)
            {
                content = content.child(binding_problem(problem, p));
            }
        }
        rows.retain(|slot, keys| {
            !slot.numbered()
                && (matches(&slot.label(self.locale))
                    || keys.iter().any(|key| matches(key))
                    || (*slot == Slot::Launch && matches(self.locale.text(text::QUICK_TITLE))))
        });
        let show_escape = matches(self.locale.text(text::SETTINGS_ESCAPE)) || matches("Esc");
        if rows.is_empty() && !show_escape && !show_ranges {
            content = content.child(
                div()
                    .py(GROUP_GAP)
                    .text_color(p.dim)
                    .child(self.locale.text(text::KEYBOARD_EMPTY)),
            );
        }
        for (slot, keys) in rows {
            // Keep the editor at the clicked row even near the bottom of the viewport.
            if let Some((target, index)) = editor.recording
                && target == slot
            {
                let note = if let Some((_, problem)) = &editor.problem {
                    Note::BindingProblem(problem)
                } else {
                    let caption = match &editor.candidate {
                        Some((key, _)) => key.clone(),
                        None if slot == Slot::Launch => {
                            self.locale.text(text::KEYBOARD_LAUNCH_INVALID).to_owned()
                        }
                        None => self.locale.text(text::KEYBOARD_RECORD).to_owned(),
                    };
                    let caption = match keys.get(index) {
                        Some(original) => format!("{original} → {caption}"),
                        None => caption,
                    };
                    Note::Recording(caption)
                };
                content = content.child(annotated_row(
                    slot.label(self.locale).into(),
                    Some(note),
                    self.confirm_binding(editor.candidate.is_some(), cx),
                    p,
                ));
                continue;
            }
            let name = slot.name();
            let mut controls = horizontal().flex_wrap().max_w_full().gap(INSET);
            for (i, key) in keys.iter().enumerate() {
                let mut group = horizontal().gap(TIGHT_GAP).flex_shrink_0().child(
                    Button::new(SharedString::from(format!("key-{name}-{i}")))
                        .small()
                        .label(key.clone())
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_binding(Some((slot, i)), window, cx)
                        })),
                );
                if keys.len() > 1 || slot == Slot::Launch {
                    group = group.child(
                        Button::new(SharedString::from(format!("remove-{name}-{i}")))
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .disabled(disabled)
                            .accessibility_label(self.locale.text(text::KEYBOARD_REMOVE))
                            .tooltip(self.locale.text(text::KEYBOARD_REMOVE))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reset_or_remove_binding(slot, Some(i), cx)
                            })),
                    );
                }
                controls = controls.child(group);
            }
            let n = keys.len();
            if slot != Slot::Launch || n == 0 {
                controls = controls.child(
                    Button::new(SharedString::from(format!("bind-{name}")))
                        .small()
                        .ghost()
                        .icon(IconName::Plus)
                        .disabled(disabled)
                        .accessibility_label(self.locale.text(text::KEYBOARD_ADD))
                        .tooltip(self.locale.text(text::KEYBOARD_ADD))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_binding(Some((slot, n)), window, cx)
                        })),
                );
            }
            if slot.customized(&keys) {
                controls = controls.child(
                    Button::new(SharedString::from(format!("reset-{name}")))
                        .small()
                        .label(self.locale.text(text::SETTINGS_RESTORE_DEFAULTS))
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.reset_or_remove_binding(slot, None, cx)
                        })),
                );
            }
            let note = (slot == Slot::Launch).then(|| launch_hint(self.locale, n != 0, cx));
            content = content.child(annotated_row(
                slot.label(self.locale).into(),
                note,
                controls,
                p,
            ));
            if let Some((target, problem)) = &editor.problem
                && *target == slot
            {
                content = content.child(binding_problem(problem, p));
            }
        }
        content.when(show_escape, |el| {
            el.child(row(
                self.locale.text(text::SETTINGS_ESCAPE),
                div().text_color(p.dim).child("Esc"),
                p,
            ))
        })
    }

    fn confirm_binding(&self, ready: bool, cx: &Context<Self>) -> Div {
        horizontal()
            .gap(INSET)
            .child(
                Button::new("cancel-binding")
                    .small()
                    .label(self.locale.text(text::FILE_CANCEL))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_binding(cx))),
            )
            .child(
                Button::new("save-binding")
                    .primary()
                    .small()
                    .label(self.locale.text(text::KEYBOARD_APPLY))
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, _, cx| this.apply_binding(cx))),
            )
    }
}

pub(super) fn binding_problem(problem: &str, p: Palette) -> impl IntoElement {
    div()
        .id("key-problem")
        .aria_label(problem.to_owned())
        .text_color(p.error)
        .child(problem.to_owned())
        .test_support()
}
