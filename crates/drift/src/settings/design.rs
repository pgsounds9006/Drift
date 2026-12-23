//! The same bounds govern controls, saved overrides and runtime rendering.
use super::{Explorer, Settings};
use crate::{
    localization::{Locale, Message, text},
    platform::region,
};
use drift_core::v1::preferences::Design;
use gpui_kit::{
    AppContext, Context, Entity, Pixels, Subscription, Window,
    component::slider::{SliderEvent, SliderState},
    px,
};
use std::{collections::HashMap, time::Duration};

#[derive(Clone, Copy)]
enum Unit {
    Percent,
    Pixels,
    Millis,
    Degrees,
}

impl Unit {
    fn format(self, locale: Locale, value: u32) -> String {
        let number = || region::number(&value.to_string(), false);
        match self {
            Self::Percent => region::percent(value),
            Self::Pixels => text::settings_pixels(locale, number()),
            Self::Millis => text::settings_millis(locale, number()),
            Self::Degrees => text::settings_degrees(locale, number()),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct OptionSpec {
    pub key: &'static str,
    label: Message,
    unit: Option<Unit>,
    min: u32,
    max: u32,
    step: u32,
    default: u32,
    read: fn(&Design) -> Option<u32>,
    write: fn(&mut Design, Option<u32>),
}

impl OptionSpec {
    pub(crate) fn label(self) -> Message {
        self.label
    }

    pub fn value(self, design: &Design) -> u32 {
        (self.read)(design)
            .filter(|n| {
                (self.min..=self.max).contains(n) && (n - self.min).is_multiple_of(self.step)
            })
            .unwrap_or(self.default)
    }

    pub(crate) fn values(self) -> impl Iterator<Item = u32> {
        (self.min..=self.max).step_by(self.step as usize)
    }

    fn uses_slider(self) -> bool {
        self.unit.is_some() && (self.max - self.min) / self.step > 2
    }

    fn pixels(self, design: &Design) -> Pixels {
        debug_assert!(matches!(self.unit, Some(Unit::Pixels)));
        px(self.value(design) as f32)
    }

    fn fraction(self, design: &Design) -> f32 {
        debug_assert!(matches!(self.unit, Some(Unit::Percent)));
        self.value(design) as f32 / 100.
    }

    fn enabled(self, design: &Design) -> bool {
        debug_assert!(self.unit.is_none());
        self.value(design) != 0
    }

    fn set(self, design: &mut Design, value: u32) {
        (self.write)(design, (value != self.default).then_some(value));
    }
}

// Bind each control to one protobuf field, keeping absent and explicit zero distinct.
macro_rules! metric {
    ($name:ident, $field:ident, $label:ident, $unit:ident, $min:literal..=$max:literal, step $step:literal, default $default:literal) => {
        pub(crate) const $name: OptionSpec = OptionSpec {
            key: stringify!($field),
            label: text::$label,
            unit: Some(Unit::$unit),
            default: $default,
            min: $min,
            max: $max,
            step: $step,
            read: |d| d.$field,
            write: |d, value| d.$field = value,
        };
    };
}

macro_rules! toggle {
    ($name:ident, $field:ident, $label:ident, $default:literal) => {
        pub(crate) const $name: OptionSpec = OptionSpec {
            key: stringify!($field),
            label: text::$label,
            unit: None,
            default: $default as u32,
            min: 0,
            max: 1,
            step: 1,
            read: |d| d.$field.map(u32::from),
            write: |d, value| d.$field = value.map(|v| v != 0),
        };
    };
}

metric! { TAB_TINT, tab_tint, SETTINGS_TAB_TINT, Percent, 0..=20, step 1, default 5 }
metric! { TAB_BORDER, tab_border, SETTINGS_TAB_BORDER, Percent, 0..=24, step 1, default 15 }
metric! { PANE_RADIUS, pane_radius, SETTINGS_PANE_RADIUS, Pixels, 0..=12, step 1, default 8 }
toggle! { HEADER_RULE, header_rule, SETTINGS_HEADER_RULE, false }

metric! { ROW_GAP, row_gap, SETTINGS_ROW_GAP, Pixels, 0..=2, step 1, default 2 }
metric! { ROW_RADIUS, row_radius, SETTINGS_ROW_RADIUS, Pixels, 0..=10, step 1, default 6 }
metric! { HINT_SIZE, hint_size, SETTINGS_HINT_SIZE, Pixels, 10..=11, step 1, default 10 }
metric! { HINT_OVERLAP, hint_overlap, SETTINGS_HINT_OVERLAP, Pixels, 0..=2, step 1, default 2 }
metric! { HINT_OPACITY, hint_opacity, SETTINGS_HINT_OPACITY, Percent, 70..=100, step 5, default 70 }

metric! { INPUT_HEIGHT, input_height, SETTINGS_INPUT_HEIGHT, Pixels, 28..=36, step 2, default 32 }
metric! { INPUT_ROUNDING, input_rounding, SETTINGS_INPUT_ROUNDING, Percent, 0..=100, step 10, default 100 }
metric! { INPUT_PADDING, input_padding, SETTINGS_INPUT_PADDING, Pixels, 6..=18, step 1, default 12 }
metric! { TITLE_INSET, title_inset, SETTINGS_TITLE_INSET, Pixels, 6..=16, step 1, default 10 }
metric! { TITLE_MARGIN, title_margin, SETTINGS_TITLE_MARGIN, Pixels, 4..=12, step 1, default 8 }

toggle! { VOLUME_LABEL, volume_label, SETTINGS_VOLUME_LABEL, true }
toggle! { DRIVE_SPACE, drive_space, SETTINGS_DRIVE_SPACE, true }
metric! { GAUGE_OPACITY, gauge_opacity, SETTINGS_GAUGE_OPACITY, Percent, 25..=100, step 5, default 65 }
metric! { GAUGE_HEIGHT, gauge_height, SETTINGS_GAUGE_HEIGHT, Pixels, 16..=22, step 2, default 18 }
metric! { GAUGE_WIDTH, gauge_width, SETTINGS_GAUGE_WIDTH, Pixels, 4..=7, step 1, default 7 }
metric! { GAUGE_ANGLE, gauge_angle, SETTINGS_GAUGE_ANGLE, Degrees, 15..=25, step 1, default 25 }
metric! { LOW_SPACE, low_space, SETTINGS_LOW_SPACE, Percent, 5..=20, step 1, default 10 }

metric! { DIVIDER_INSET, divider_inset, SETTINGS_DIVIDER_INSET, Pixels, 0..=12, step 1, default 6 }
metric! { HOVER_TINT, hover_tint, SETTINGS_HOVER_TINT, Percent, 10..=50, step 5, default 30 }
metric! { HOVER_MS, hover_ms, SETTINGS_HOVER_MS, Millis, 0..=200, step 25, default 100 }
metric! { ACTIVE_WIDTH, active_width, SETTINGS_ACTIVE_WIDTH, Pixels, 1..=3, step 1, default 2 }
metric! { PRESSED_OPACITY, pressed_opacity, SETTINGS_PRESSED_OPACITY, Percent, 35..=75, step 5, default 60 }
metric! { DRAG_OPACITY, drag_opacity, SETTINGS_DRAG_OPACITY, Percent, 80..=100, step 5, default 90 }

pub(crate) const DRIVES: &[OptionSpec] = &[VOLUME_LABEL, DRIVE_SPACE, LOW_SPACE];

// Storage and MCP keys predate the page layout. Only visual groups are reset together.
pub(crate) fn options() -> impl Iterator<Item = OptionSpec> {
    SECTIONS
        .iter()
        .flat_map(|(_, group)| group.iter().copied())
        .chain(DRIVES.iter().copied())
        .chain([HEADER_RULE])
}

pub(crate) const SECTIONS: &[(Message, &[OptionSpec])] = &[
    (
        text::SETTINGS_TAB_AREA,
        &[TAB_TINT, TAB_BORDER, PANE_RADIUS],
    ),
    (
        text::SETTINGS_ROWS,
        &[ROW_GAP, ROW_RADIUS, HINT_SIZE, HINT_OVERLAP, HINT_OPACITY],
    ),
    (
        text::SETTINGS_FIELDS,
        &[
            INPUT_HEIGHT,
            INPUT_ROUNDING,
            INPUT_PADDING,
            TITLE_INSET,
            TITLE_MARGIN,
        ],
    ),
    (
        text::SETTINGS_DRIVES,
        &[GAUGE_OPACITY, GAUGE_HEIGHT, GAUGE_WIDTH, GAUGE_ANGLE],
    ),
    (
        text::SETTINGS_DIVIDERS,
        &[
            DIVIDER_INSET,
            HOVER_TINT,
            HOVER_MS,
            ACTIVE_WIDTH,
            PRESSED_OPACITY,
            DRAG_OPACITY,
        ],
    ),
];

// Resolve saved overrides and the live preview once, before laying out any rows.
// Only the settings editor and the context snapshot deal in raw numeric values.
#[derive(Clone, Copy)]
pub(crate) struct Resolved {
    pub tab_tint: f32,
    pub tab_border: f32,
    pub pane_radius: Pixels,
    pub header_rule: bool,
    pub row_gap: Pixels,
    pub row_radius: Pixels,
    pub hint_size: Pixels,
    pub hint_overlap: Pixels,
    pub hint_opacity: f32,
    pub input_height: Pixels,
    pub input_rounding: f32,
    pub input_padding: Pixels,
    pub title_inset: Pixels,
    pub title_margin: Pixels,
    pub volume_label: bool,
    pub drive_space: bool,
    pub gauge_opacity: f32,
    pub gauge_height: Pixels,
    pub gauge_width: Pixels,
    pub gauge_angle_radians: f32,
    pub low_space_percent: u32,
    pub divider_inset: Pixels,
    pub hover_tint: f32,
    pub hover_duration: Duration,
    pub active_width: Pixels,
    pub pressed_opacity: f32,
    pub drag_opacity: f32,
}

impl Resolved {
    pub(crate) fn new(options: &Design) -> Self {
        Self {
            tab_tint: TAB_TINT.fraction(options),
            tab_border: TAB_BORDER.fraction(options),
            pane_radius: PANE_RADIUS.pixels(options),
            header_rule: HEADER_RULE.enabled(options),
            row_gap: ROW_GAP.pixels(options),
            row_radius: ROW_RADIUS.pixels(options),
            hint_size: HINT_SIZE.pixels(options),
            hint_overlap: HINT_OVERLAP.pixels(options),
            hint_opacity: HINT_OPACITY.fraction(options),
            input_height: INPUT_HEIGHT.pixels(options),
            input_rounding: INPUT_ROUNDING.fraction(options),
            input_padding: INPUT_PADDING.pixels(options),
            title_inset: TITLE_INSET.pixels(options),
            title_margin: TITLE_MARGIN.pixels(options),
            volume_label: VOLUME_LABEL.enabled(options),
            drive_space: DRIVE_SPACE.enabled(options),
            gauge_opacity: GAUGE_OPACITY.fraction(options),
            gauge_height: GAUGE_HEIGHT.pixels(options),
            gauge_width: GAUGE_WIDTH.pixels(options),
            gauge_angle_radians: (GAUGE_ANGLE.value(options) as f32).to_radians(),
            low_space_percent: LOW_SPACE.value(options),
            divider_inset: DIVIDER_INSET.pixels(options),
            hover_tint: HOVER_TINT.fraction(options),
            hover_duration: Duration::from_millis(HOVER_MS.value(options).into()),
            active_width: ACTIVE_WIDTH.pixels(options),
            pressed_opacity: PRESSED_OPACITY.fraction(options),
            drag_opacity: DRAG_OPACITY.fraction(options),
        }
    }
}

pub(crate) enum Editor<'a> {
    Toggle(bool),
    Slider(&'a Entity<SliderState>, String),
    Choices {
        selected: u32,
        choices: Vec<(u32, String)>,
    },
}

#[derive(Default)]
pub(super) struct Controls {
    specs: &'static [OptionSpec],
    sliders: HashMap<&'static str, (Entity<SliderState>, Subscription)>,
    preview: Option<(OptionSpec, u32)>,
}

impl Settings {
    pub(crate) fn resolved_design(&self) -> Resolved {
        Resolved::new(&self.design())
    }

    pub(crate) fn design(&self) -> Design {
        let mut design = self.values.design.unwrap_or_default();
        if let Some((spec, value)) = self.controls.preview {
            spec.set(&mut design, value);
        }
        design
    }

    // Only the active section owns mounted sliders. Never look up a state
    // for a switch, a group of choices or an option from a different section.
    pub(crate) fn design_editors(
        &self,
        locale: Locale,
    ) -> impl Iterator<Item = (OptionSpec, Editor<'_>)> {
        let design = self.design();
        self.controls
            .specs
            .iter()
            .filter(move |spec| spec.key != LOW_SPACE.key || DRIVE_SPACE.enabled(&design))
            .map(move |&spec| {
                let value = spec.value(&design);
                let editor = match spec.unit {
                    None => Editor::Toggle(value != 0),
                    Some(unit) if spec.uses_slider() => Editor::Slider(
                        &self.controls.sliders[spec.label.id()].0,
                        unit.format(locale, value),
                    ),
                    Some(unit) => Editor::Choices {
                        selected: value,
                        choices: spec.values().map(|n| (n, unit.format(locale, n))).collect(),
                    },
                };
                (spec, editor)
            })
    }
}

impl Explorer {
    pub(crate) fn mount_design(&mut self, window: &Window, cx: &mut Context<Self>) {
        let specs = match self.page {
            Some(drift_core::InternalPage::Navigation) => DRIVES,
            Some(drift_core::InternalPage::Appearance) if self.settings.design_open => {
                SECTIONS[self.settings.design_section].1
            }
            _ => &[],
        };
        self.settings.controls = Controls {
            specs,
            ..Default::default()
        };
        let design = self.settings.design();
        for &spec in specs {
            if !spec.uses_slider() {
                continue;
            }
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(spec.min as f32)
                    .max(spec.max as f32)
                    .step(spec.step as f32)
                    .default_value(spec.value(&design) as f32)
            });
            let subscription = cx.subscribe_in(
                &slider,
                window,
                move |this, _, event: &SliderEvent, _, cx| match event {
                    SliderEvent::Change(value) => {
                        this.settings.controls.preview = Some((spec, value.end().round() as u32));
                        cx.notify();
                    }
                    SliderEvent::Release(value) => {
                        this.settings.controls.preview = None;
                        this.set_design(spec, value.end().round() as u32, cx);
                    }
                },
            );
            self.settings
                .controls
                .sliders
                .insert(spec.label.id(), (slider, subscription));
        }
    }

    pub(crate) fn set_design(&mut self, spec: OptionSpec, value: u32, cx: &mut Context<Self>) {
        self.change_settings(
            |pref| {
                let mut options = pref.design.unwrap_or_default();
                spec.set(&mut options, value);
                pref.design = (options != Design::default()).then_some(options);
            },
            cx,
        );
    }

    pub(crate) fn reset_navigation(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.change_settings(
            |pref| {
                pref.show_navigation_buttons = false;
                pref.hide_tree_paths = false;
                pref.always_show_tab_numbers = false;
                pref.always_show_close_buttons = false;
                let mut design = pref.design.unwrap_or_default();
                for spec in DRIVES.iter().chain([&HEADER_RULE]) {
                    (spec.write)(&mut design, None);
                }
                pref.design = (design != Design::default()).then_some(design);
            },
            cx,
        );
        self.mount_design(window, cx);
        cx.notify();
    }

    pub(crate) fn reset_design(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.change_settings(
            |pref| {
                let mut design = pref.design.unwrap_or_default();
                for spec in SECTIONS.iter().flat_map(|(_, group)| *group) {
                    (spec.write)(&mut design, None);
                }
                pref.design = (design != Design::default()).then_some(design);
            },
            cx,
        );
        self.mount_design(window, cx);
        cx.notify();
    }
}
