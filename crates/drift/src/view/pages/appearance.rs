use super::*;
use crate::view::label as path_label;
use crate::{
    platform::region,
    settings::design::{OptionSpec, Unit},
};
use drift_core::v1::preferences::{ColorMode, TabBackdrop};
use gpui_kit::component::color_picker::ColorSelect;

impl Explorer {
    pub(super) fn appearance_settings(
        &self,
        content: Div,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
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
        let current = self.settings.values.color_mode();
        let modes = ButtonGroup::new("color-mode")
            .small()
            .children(MODES.map(|(mode, id, label)| {
                Button::new(id)
                    .label(self.locale.text(label))
                    .selected(mode == current)
            }))
            .on_click(cx.listener(|this, selected: &Vec<usize>, window, cx| {
                let Some(&(mode, _, _)) = selected.first().and_then(|&i| MODES.get(i)) else {
                    return;
                };
                if this.settings.values.color_mode() != mode {
                    this.change_settings(|pref| pref.color_mode = mode.into(), cx);
                    this.apply_appearance(window, cx);
                }
            }));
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
            .child(row(self.locale.text(text::SETTINGS_APP_MODE), modes, p))
            .child(row(self.locale.text(text::SETTINGS_ACCENT), accent, p));
        let content = self.backdrop_settings(content, p, cx).child(row(
            self.locale.text(text::SETTINGS_APP_SCALE),
            scales,
            p,
        ));
        let ellipsis = ButtonGroup::new("name-ellipsis")
            .small()
            .child(
                Button::new("ellipsis-middle")
                    .label(self.locale.text(text::SETTINGS_ELLIPSIS_MIDDLE))
                    .selected(!p.name_end),
            )
            .child(
                Button::new("ellipsis-end")
                    .label(self.locale.text(text::SETTINGS_ELLIPSIS_END))
                    .selected(p.name_end),
            )
            .on_click(cx.listener(|this, indices: &Vec<usize>, _, cx| {
                if let Some(&i) = indices.first() {
                    this.change_settings(|prefs| prefs.name_ellipsis_at_end = i == 1, cx);
                }
            }));
        let content = content.child(row(
            self.locale.text(text::SETTINGS_NAME_ELLIPSIS),
            ellipsis,
            p,
        ));
        self.design_settings(content, p, cx)
    }

    fn backdrop_settings(&self, content: Div, p: Palette, cx: &Context<Self>) -> Div {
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
        let backdrops = ButtonGroup::new("tab-backdrop")
            .small()
            .children(BACKDROPS.map(|(effect, id, label)| {
                Button::new(id)
                    .label(self.locale.text(label))
                    .selected(effect == current)
            }))
            .on_click(cx.listener(|this, selected: &Vec<usize>, window, cx| {
                let Some(&(effect, _, _)) = selected.first().and_then(|&i| BACKDROPS.get(i)) else {
                    return;
                };
                if this.settings.values.tab_backdrop() != effect {
                    this.change_settings(|prefs| prefs.tab_backdrop = effect.into(), cx);
                    this.apply_appearance(window, cx);
                }
            }));
        content
            .child(row(self.locale.text(text::SETTINGS_BACKDROP), backdrops, p))
            .when(current == TabBackdrop::Acrylic, |content| {
                let title = self.locale.text(text::SETTINGS_ACRYLIC_STRENGTH);
                content.child(row(
                    title,
                    slider_row(
                        "acrylic-strength",
                        title,
                        self.settings.slider(),
                        region::percent(self.settings.strength()),
                        available,
                        p,
                    ),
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

    fn design_settings(&self, content: Div, p: Palette, cx: &Context<Self>) -> Div {
        let selected = self.settings.design_section;
        let (section, options) = design::SECTIONS[selected];
        let sections = horizontal().w_full().flex_wrap().gap(TIGHT_GAP).children(
            design::SECTIONS
                .iter()
                .enumerate()
                .map(|(index, &(name, _))| {
                    Button::new(name.id())
                        .small()
                        .ghost()
                        .selected(index == selected)
                        .label(self.locale.text(name))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.settings.design_section != index {
                                this.settings.design_section = index;
                                this.mount_design(window, cx);
                                cx.notify();
                            }
                        }))
                }),
        );
        content
            .child(
                horizontal()
                    .w_full()
                    .mt(SECTION_GAP)
                    .mb(GROUP_GAP)
                    .justify_between()
                    .flex_wrap()
                    .gap(INSET)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.locale.text(text::SETTINGS_DESIGN)),
                    )
                    .child(
                        Button::new("reset-design")
                            .small()
                            .label(self.locale.text(text::SETTINGS_RESET_DESIGN))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.reset_design(window, cx)),
                            ),
                    ),
            )
            .child(sections)
            .when(
                section == text::SETTINGS_ROWS || section == text::SETTINGS_DRIVES,
                |content| content.child(self.design_sample(section, p)),
            )
            .children(options.iter().map(|&spec| {
                row(
                    self.locale.text(spec.label),
                    self.design_control(spec, p, cx),
                    p,
                )
            }))
    }

    fn design_control(&self, spec: OptionSpec, p: Palette, cx: &Context<Self>) -> AnyElement {
        let id = spec.label.id();
        let label = self.locale.text(spec.label);
        let value = spec.value(&p.design);
        if spec.unit == Unit::Toggle {
            return Switch::new(id)
                .checked(value != 0)
                .accessibility_label(label)
                .on_change(cx.listener(move |this, &checked, _, cx| {
                    this.set_design(spec, u32::from(checked), cx);
                }))
                .into_any_element();
        }
        let formatted = |n: u32| {
            let number = || region::number(&n.to_string(), false);
            match spec.unit {
                Unit::Percent => region::percent(n),
                Unit::Pixels => text::settings_pixels(self.locale, number()),
                Unit::Millis => text::settings_millis(self.locale, number()),
                Unit::Degrees => text::settings_degrees(self.locale, number()),
                Unit::Toggle => unreachable!(),
            }
        };
        if spec.uses_slider() {
            return slider_row(
                id,
                label,
                self.settings.design_slider(spec),
                formatted(value),
                true,
                p,
            )
            .into_any_element();
        }
        ButtonGroup::new(id)
            .small()
            .children((spec.min..=spec.max).step_by(spec.step as usize).map(|n| {
                Button::new((id, n as usize))
                    .label(formatted(n))
                    .selected(n == value)
            }))
            .on_click(cx.listener(move |this, selection: &Vec<usize>, _, cx| {
                if let Some(&index) = selection.first() {
                    this.set_design(spec, spec.min + index as u32 * spec.step, cx);
                }
            }))
            .into_any_element()
    }

    fn design_sample(&self, section: Message, p: Palette) -> Div {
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
            list_row(p, selected, false)
                .id(id)
                .h(TWO_LINE_HEIGHT * p.zoom)
                .w_full()
                .px(PANE_INSET)
                .gap(ICON_GAP)
                .child(icon(folder_icon(path)).text_color(p.dim))
                .child(caption)
        };
        row(
            div()
                .text_color(p.dim)
                .child(self.locale.text(text::SETTINGS_PREVIEW)),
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
