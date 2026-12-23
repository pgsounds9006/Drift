use super::*;
use crate::settings::keyboard::Slot;

impl Explorer {
    pub(super) fn keyboard_settings(
        &self,
        mut content: Div,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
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
        let input = editor.input.read(cx);
        let label = self.locale.text(text::KEYBOARD_SEARCH);
        let query = input.value().trim().to_lowercase();
        let search = input_bar(
            "key-search-bar",
            input.focus_handle(cx).is_focused(window),
            p,
        )
        .min_w(px(164.))
        .flex_1()
        .child(icon(IconName::Search).text_color(p.dim))
        .child(bar_input(&editor.input).id("key-search").aria_label(label));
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
                && slot.numbered()
                && slot.command() == command
            {
                content = content.child(binding_problem(problem, p));
            }
        }
        rows.retain(|slot, keys| {
            !slot.numbered()
                && (matches(&slot.label(self.locale)) || keys.iter().any(|key| matches(key)))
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
                let mut prompt = div()
                    .flex()
                    .flex_col()
                    .gap(TIGHT_GAP)
                    .child(slot.label(self.locale));
                if let Some((_, problem)) = &editor.problem {
                    prompt = prompt.child(binding_problem(problem, p));
                } else {
                    let caption = match &editor.candidate {
                        Some((key, _)) => key.clone(),
                        None => self.locale.text(text::KEYBOARD_RECORD).to_owned(),
                    };
                    let caption = match keys.get(index) {
                        Some(original) => format!("{original} → {caption}"),
                        None => caption,
                    };
                    prompt = prompt.child(div().text_color(p.dim).child(caption));
                }
                content = content.child(row(
                    prompt,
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
                if keys.len() > 1 {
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
            content = content.child(row(slot.label(self.locale), controls, p));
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

fn binding_problem(problem: &str, p: Palette) -> impl IntoElement {
    div()
        .id("key-problem")
        .aria_label(problem.to_owned())
        .text_color(p.error)
        .child(problem.to_owned())
        .test_support()
}
