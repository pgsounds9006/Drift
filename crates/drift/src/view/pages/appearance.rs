use super::*;
use crate::view::label as path_label;
use crate::{platform::region, settings::design::Editor};
use drift_core::v1::preferences::{ColorMode, TabBackdrop};
use gpui_kit::component::color_picker::ColorSelect;

impl Explorer {
    pub(super) fn appearance_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> P {
        const MODES: [(ColorMode, &str, Message); 3] = [
            (
                ColorMode::System,
                "mode-system",
                text::SETTINGS_COLOR_SYSTEM,
            ),
            (ColorMode::Light, "mode-light", text::SETTINGS_COLOR_LIGHT),
            (ColorMode::Dark, "mode-dark", text::SETTINGS_COLOR_DARK),
        ];
        let zoom = self.settings.values.ui_scale.unwrap_or(100);
        let scales = ButtonGroup::new("app-scales")
            .small()
            .children(crate::settings::SCALES.map(|v| {
                Button::new(SharedString::from(format!("scale-{v}")))
                    .label(region::percent(v))
                    .selected(zoom == v)
            }))
            .on_click(cx.listener(|this, selected: &Vec<usize>, window, cx| {
                if let Some(&scale) = selected
                    .first()
                    .and_then(|&i| crate::settings::SCALES.get(i))
                {
                    this.change_settings(|prefs| prefs.ui_scale = Some(scale), cx);
                    this.apply_appearance(window, cx);
                    window.refresh();
                }
            }));
        let modes = self.choice_row(
            ("color-mode", text::SETTINGS_APP_MODE),
            self.settings.values.color_mode(),
            MODES,
            |this, mode, window, cx| {
                if this.settings.values.color_mode() != mode {
                    this.change_settings(|pref| pref.color_mode = mode.into(), cx);
                    this.apply_appearance(window, cx);
                }
            },
            p,
            cx,
        );
        let placeholder = self.locale.text(text::SETTINGS_CHOOSE_COLOR);
        // Small ColorSelect uses 0.875rem text, two icons and two gaps.
        // Padding and border stay in px even when the UI scale changes.
        let text_width = label_width(window, placeholder.into(), px(14.)).max(label_width(
            window,
            "#DDDDDD".into(),
            px(14.),
        ));
        let field_width = text_width.ceil() + window.rem_size() * 3. + px(20.);
        let accent = horizontal()
            .flex_wrap()
            .justify_end()
            .gap(INSET)
            .child(
                Button::new("accent-windows")
                    .small()
                    .label(self.locale.text(text::SETTINGS_WINDOWS))
                    .selected(self.settings.values.accent_color.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.settings.values.accent_color.is_some() {
                            this.settings.accent_picker().update(cx, |picker, cx| {
                                picker.clear_value(window, cx);
                                picker.set_open(false, cx);
                            });
                            this.change_settings(|prefs| prefs.accent_color = None, cx);
                            this.apply_appearance(window, cx);
                        }
                    })),
            )
            .child(
                div()
                    .id("accent-field")
                    .w(field_width)
                    .flex_shrink_0()
                    .child(
                        ColorSelect::new(self.settings.accent_picker())
                            .small()
                            .placeholder(placeholder)
                            .accessibility_label(placeholder),
                    )
                    .test_support(),
            );
        let content = content
            .child(heading(self.locale.text(text::SETTINGS_THEME)))
            .child(modes)
            .child(row(self.locale.text(text::SETTINGS_ACCENT), accent, p));
        let content = self
            .backdrop_settings(content, p, cx)
            .child(heading(self.locale.text(text::SETTINGS_DISPLAY)))
            .child(row(self.locale.text(text::SETTINGS_APP_SCALE), scales, p));
        let content = content.child(self.choice_row(
            ("name-ellipsis", text::SETTINGS_NAME_ELLIPSIS),
            p.name_end,
            [
                (false, "ellipsis-middle", text::SETTINGS_ELLIPSIS_MIDDLE),
                (true, "ellipsis-end", text::SETTINGS_ELLIPSIS_END),
            ],
            |this, at_end, _, cx| {
                this.change_settings(|prefs| prefs.name_ellipsis_at_end = at_end, cx);
            },
            p,
            cx,
        ));
        let content = content.child(annotated_row(
            self.locale.text(text::SETTINGS_RESET_DISPLAY).into(),
            Some(Note::Hint(self.locale.text(text::SETTINGS_KEEP_DESIGN))),
            Button::new("reset-display")
                .small()
                .label(self.locale.text(text::SETTINGS_RESTORE_DEFAULTS))
                .on_click(cx.listener(|view, _, window, cx| view.reset_display(window, cx))),
            p,
        ));
        let content = content.child(
            horizontal().mt(SECTION_GAP).flex_wrap().gap(INSET).child(
                Button::new("toggle-design")
                    .ghost()
                    .small()
                    .icon(if self.settings.design_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .label(self.locale.text(text::SETTINGS_DESIGN))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.settings.design_open = !this.settings.design_open;
                        this.mount_design(window, cx);
                        cx.notify();
                    })),
            ),
        );
        if !self.settings.design_open {
            return content;
        }
        self.design_settings(content, p, cx)
    }

    fn backdrop_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        const BACKDROPS: [(TabBackdrop, &str, Message); 4] = [
            (
                TabBackdrop::Solid,
                "backdrop-solid",
                text::SETTINGS_BACKDROP_SOLID,
            ),
            (
                TabBackdrop::Acrylic,
                "backdrop-acrylic",
                text::SETTINGS_BACKDROP_ACRYLIC,
            ),
            (
                TabBackdrop::Mica,
                "backdrop-mica",
                text::SETTINGS_BACKDROP_MICA,
            ),
            (
                TabBackdrop::MicaAlt,
                "backdrop-mica-alt",
                text::SETTINGS_BACKDROP_MICA_ALT,
            ),
        ];
        let current = self.settings.values.tab_backdrop();
        let available = crate::theme::SystemAppearance::current(cx).transparency;
        content
            .child(self.choice_row(
                ("tab-backdrop", text::SETTINGS_BACKDROP),
                current,
                BACKDROPS,
                |this, effect, window, cx| {
                    if this.settings.values.tab_backdrop() != effect {
                        this.change_settings(|prefs| prefs.tab_backdrop = effect.into(), cx);
                        this.apply_appearance(window, cx);
                    }
                },
                p,
                cx,
            ))
            .when(current == TabBackdrop::Acrylic, |content| {
                content.child(slider_row(
                    "acrylic-strength",
                    self.locale.text(text::SETTINGS_ACRYLIC_STRENGTH),
                    None,
                    self.settings.slider(),
                    region::percent(self.settings.strength()),
                    available,
                    p,
                ))
            })
            .when(current != TabBackdrop::Solid && !available, |content| {
                content.child(
                    div()
                        .mt(SECTION_GAP)
                        .text_color(p.dim)
                        .child(self.locale.text(text::SETTINGS_BACKDROP_UNAVAILABLE)),
                )
            })
            .when(current == TabBackdrop::Acrylic && available, |content| {
                content.child(
                    div()
                        .mt(SECTION_GAP)
                        .text_color(p.dim)
                        .child(text::settings_acrylic_hint(self.locale, region::percent(0))),
                )
            })
    }

    fn design_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        let selected = self.settings.design_section;
        let section = design::SECTIONS[selected].0;
        let sections = horizontal()
            .w_full()
            .flex_wrap()
            .gap(TIGHT_GAP)
            .mt(INSET)
            .children(
                design::SECTIONS
                    .iter()
                    .enumerate()
                    .map(|(index, &(name, _))| {
                        tab_button(name.id(), self.locale.text(name), index == selected).on_click(
                            cx.listener(move |this, _, window, cx| {
                                if this.settings.design_section != index {
                                    this.settings.design_section = index;
                                    this.mount_design(window, cx);
                                    cx.notify();
                                }
                            }),
                        )
                    }),
            );
        let content = content.child(sections).when(
            section == text::SETTINGS_ROWS || section == text::SETTINGS_DRIVES,
            |content| content.child(self.design_sample(section, p)),
        );
        let content = if section == text::SETTINGS_DRIVES && !p.design.drive_space {
            content.child(
                div()
                    .py(GROUP_GAP)
                    .text_color(p.dim)
                    .child(self.locale.text(text::SETTINGS_GAUGE_HINT)),
            )
        } else {
            self.option_rows(content, p, cx)
        };
        content.child(
            horizontal().mt(GROUP_GAP).justify_end().child(
                Button::new("reset-design")
                    .small()
                    .label(self.locale.text(text::SETTINGS_RESET_DESIGN))
                    .on_click(cx.listener(|this, _, window, cx| this.reset_design(window, cx))),
            ),
        )
    }

    pub(super) fn option_rows<P: ParentElement>(
        &self,
        content: P,
        p: Palette,
        cx: &Context<Self>,
    ) -> P {
        content.children(
            self.settings
                .design_editors(self.locale)
                .map(|(spec, editor)| {
                    let id = spec.label().id();
                    let label = self.locale.text(spec.label());
                    match editor {
                        Editor::Toggle(checked) => switch_row(
                            label,
                            None,
                            Switch::new(id).checked(checked).on_change(cx.listener(
                                move |this, &checked, _, cx| {
                                    this.set_design(spec, u32::from(checked), cx);
                                },
                            )),
                            p,
                        ),
                        Editor::Slider(state, value) => {
                            slider_row(id, label, None, state, value, true, p)
                        }
                        Editor::Choices { selected, choices } => row(
                            label,
                            ButtonGroup::new(id)
                                .small()
                                .children(choices.into_iter().map(|(value, caption)| {
                                    Button::new((id, value as usize))
                                        .label(caption)
                                        .selected(value == selected)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_design(spec, value, cx);
                                        }))
                                })),
                            p,
                        ),
                    }
                }),
        )
    }

    fn design_sample(&self, section: Message, p: Palette) -> AnyElement {
        let drives = section == text::SETTINGS_DRIVES;
        let sample = |id: &'static str, selected| {
            let path = Path::new(id);
            let caption = if drives {
                let hint = self.locale.text(text::DRIVE_LOCAL);
                let space = crate::places::DriveSpace {
                    used: 286 << 30,
                    total: 476 << 30,
                };
                Caption::TreeRoot.drive(path_label(path), hint, Some(space), self.locale, p)
            } else {
                Caption::TreeRoot.folder(path, path_label(path), self, p)
            };
            RowFill::resolve(selected, false)
                .row(p)
                .id(id)
                .h(TWO_LINE_HEIGHT * p.zoom)
                .w_full()
                .px(PANE_INSET)
                .gap(ICON_GAP)
                .child(icon(folder_icon(path)).text_color(p.dim))
                .child(caption)
        };
        annotated_row(
            self.locale.text(text::SETTINGS_PREVIEW).into(),
            Some(Note::Preview),
            div()
                .w(px(242.))
                .max_w_full()
                .flex()
                .flex_col()
                .map(|panel| {
                    if drives {
                        panel.child(sample(r"C:\", false))
                    } else {
                        panel
                            .child(sample(r"C:\Projects\Design", true))
                            .child(sample(r"C:\Projects\Prototype", true))
                    }
                }),
            p,
        )
    }
}
