pub(crate) mod tokens;

use crate::{explorer::Explorer, platform};
use drift_core::v1::preferences::ColorMode;
use gpui_kit::{
    App, Context, Global, Hsla, Styled, Window, WindowAppearance, base::Root, component::Theme,
    rgb, transparent_black,
};

/// Keep the latest system values even while the user pins a color mode.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct SystemAppearance {
    pub mode: WindowAppearance,
    pub accent: Option<Hsla>,
    pub transparency: bool,
}

impl Global for SystemAppearance {}

impl SystemAppearance {
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_else(|| Self {
            mode: cx.window_appearance(),
            accent: None,
            transparency: false,
        })
    }
}

/// Composite once over the actual surface, including the OS backdrop. Persistent
/// selection and the system accent are independent of pointer feedback.
#[derive(Clone, Copy)]
pub(crate) struct StateLayers {
    pub drop_area: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub drop_target: Hsla,
}

impl StateLayers {
    pub fn new(dark: bool) -> Self {
        let neutral: Hsla = rgb(if dark { 0xffffff } else { 0 }).into();
        Self {
            drop_area: neutral.opacity(0.04),
            hover: neutral.opacity(0.08),
            pressed: neutral.opacity(0.12),
            drop_target: neutral.opacity(0.16),
        }
    }
}

impl Explorer {
    pub(crate) fn apply_appearance(&self, window: &Window, cx: &mut Context<Self>) {
        let system = SystemAppearance::current(cx);
        let mode = match self.settings.values.color_mode() {
            ColorMode::System => system.mode,
            ColorMode::Light => WindowAppearance::Light,
            ColorMode::Dark => WindowAppearance::Dark,
        };
        let dark = matches!(mode, WindowAppearance::Dark | WindowAppearance::VibrantDark);
        platform::set_window_mode(window, dark, self.settings.effective_backdrop(system));
        apply(mode, self.settings.accent(system), cx);
        Theme::update(cx, |theme| {
            theme.font_size = gpui_kit::px(16.) * self.settings.scale()
        });
        cx.notify();
    }
}

// Kit installs an opaque theme background below every view. Override just
// the window surface after its Root mounts, keeping menus and inputs opaque.
pub(super) fn prepare_window(window: &Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        if let Some(root) = window.root::<Root>().flatten() {
            root.update(cx, |root, cx| {
                root.style().background = Some(transparent_black().into());
                cx.notify();
            });
        }
    });
}

/// One translation from system preferences to GPUI and Drift controls.
pub(super) fn apply(appearance: WindowAppearance, accent: Option<Hsla>, cx: &mut App) {
    Theme::change(appearance, None, cx);
    Theme::update(cx, |theme| {
        let dark = theme.is_dark();
        let gray = |light: u32, night: u32| -> Hsla {
            rgb((if dark { night } else { light }) * 0x010101).into()
        };
        let paper = gray(255, 29);
        let shell = gray(245, 37);
        let ink = gray(37, 235);
        let states = StateLayers::new(dark);
        let line = gray(228, 57);
        let accent = accent.unwrap_or_else(|| gray(100, 185));
        theme.background = paper;
        theme.foreground = ink;
        theme.title_bar = shell;
        theme.title_bar_border = line;
        theme.border = line;
        theme.muted = shell;
        theme.tab_bar = shell;
        theme.muted_foreground = gray(99, 180);
        // Kit's "accent" token is also used by ordinary button hover states.
        theme.accent = states.hover;
        theme.accent_foreground = ink;
        theme.secondary = shell;
        theme.secondary_hover = states.hover;
        theme.secondary_active = states.pressed;
        theme.secondary_foreground = ink;
        theme.button_hover = states.hover;
        theme.button_active = states.pressed;
        theme.button_foreground = ink;
        theme.ring = gray(105, 178);
        theme.caret = accent;
        theme.selection = paper.blend(accent.opacity(if dark { 0.26 } else { 0.14 }));
    });
}
