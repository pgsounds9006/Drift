//! Persisted preferences. Page navigation belongs to the window.
mod config;
pub(crate) mod design;
mod folders;
pub(crate) mod keyboard;
pub(crate) mod update;

use drift_core::{
    InternalUri,
    v1::{
        ActionError, ConfigureLaunchShortcut, ConfigureQuickLaunch, LaunchShortcut, Preferences,
        QuickLaunch, preferences::TabBackdrop,
    },
};
use gpui_kit::{
    AppContext, Context, Entity, Hsla, Subscription, Task, Window,
    component::{
        ActiveTheme,
        color_picker::{ColorPickerEvent, ColorPickerState},
        slider::{SliderEvent, SliderState},
    },
    rgb,
};

use crate::{
    explorer::Explorer,
    localization::{Locale, Message, text},
    platform, shortcuts,
    theme::SystemAppearance,
};

pub(crate) const SCALES: [u32; 5] = [80, 90, 100, 110, 125];
pub const DEFAULT_STRENGTH: u32 = 35;

#[derive(Default)]
pub struct Settings {
    pub(crate) folders: folders::Folders,
    pub(crate) keyboard: keyboard::Keyboard,
    pub values: Preferences,
    pub quick: QuickLaunch,
    pub quick_busy: bool,
    pub quick_error: bool,
    pub launch: LaunchShortcut,
    pub launch_busy: bool,
    pub launch_error: bool,
    pub warning: Option<Message>,
    files: Option<config::Files>,
    saving: Option<Task<()>>,
    slider: Option<(Entity<SliderState>, Subscription)>,
    accent_picker: Option<(Entity<ColorPickerState>, Subscription)>,
    preview: Option<u32>,
    controls: design::Controls,
    pub(crate) design_section: usize,
}

impl Settings {
    pub fn load(shortcuts: Option<&shortcuts::Store>) -> Self {
        let mut settings = Self {
            values: config::defaults(),
            ..Self::default()
        };
        if let Some(shortcuts) = shortcuts {
            settings.keyboard.path = Some(shortcuts.sibling_path(config::FILE));
            settings.read();
            match folders::Folders::load(shortcuts) {
                Ok(folders) => settings.folders = folders,
                Err(_) => settings.warning = Some(text::SETTINGS_READ_ERROR),
            }
        }
        settings
    }

    fn read(&mut self) -> bool {
        let Some(path) = &self.keyboard.path else {
            return false;
        };
        self.saving = None;
        self.files = None; // Finish any queued UI writes before reading from disk.
        match config::load(path, update::legacy_source()) {
            Ok(loaded) => {
                self.values = loaded.values;
                self.files = Some(loaded.files);
                self.keyboard.map = std::rc::Rc::new(loaded.keys);
                self.keyboard.error = None;
                self.warning = None;
                true
            }
            Err(error) => {
                self.keyboard.error = Some(error);
                self.warning = Some(text::SETTINGS_READ_ERROR);
                false
            }
        }
    }

    pub(crate) fn configure_updates(&self, cx: &mut gpui_kit::App) {
        let source = self
            .values
            .update_source
            .as_deref()
            .and_then(|s| drift_update::Source::parse(s).ok());
        update::Updates::configure(source, cx);
    }

    pub(crate) fn scale(&self) -> f32 {
        self.values.ui_scale.unwrap_or(100) as f32 / 100.
    }

    pub fn strength(&self) -> u32 {
        self.preview
            .or(self.values.acrylic_strength)
            .unwrap_or(DEFAULT_STRENGTH)
    }

    pub(crate) fn effective_backdrop(&self, system: SystemAppearance) -> TabBackdrop {
        match self.values.tab_backdrop() {
            _ if !system.transparency => TabBackdrop::Solid,
            TabBackdrop::Acrylic if self.strength() == 0 => TabBackdrop::Solid,
            backdrop => backdrop,
        }
    }

    pub(crate) fn accent(&self, system: SystemAppearance) -> Option<Hsla> {
        self.values
            .accent_color
            .map(|value| rgb(value).into())
            .or(system.accent)
    }

    pub(crate) fn accent_picker(&self) -> &Entity<ColorPickerState> {
        &self
            .accent_picker
            .as_ref()
            .expect("appearance page mounted")
            .0
    }

    pub fn slider(&self) -> &Entity<SliderState> {
        &self.slider.as_ref().expect("appearance page mounted").0
    }

    fn failed(&mut self, error: ActionError) {
        self.warning = Some(match error {
            ActionError::Conflict => text::SETTINGS_SAVE_CONFLICT,
            _ => text::SETTINGS_SAVE_ERROR,
        });
    }
}

impl Explorer {
    pub(crate) fn edit_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = &self.settings.keyboard.path
            && !path.exists()
        {
            if let Err(error) =
                crate::storage::create_if_missing(path, keyboard::template().as_bytes())
            {
                self.settings.failed(error);
                cx.notify();
                return;
            }
            self.reload_config(window, cx);
        }
        self.settings.keyboard.edit();
        cx.notify();
    }

    pub(crate) fn reload_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.settings.values.folders_first;
        if self.settings.read() {
            self.settings.configure_updates(cx);
            self.update_folder_order(before, cx);
            let tag = self.settings.values.ui_language.clone();
            self.change_language(&tag, window, cx);
            self.apply_appearance(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn configure_quick(&mut self, enabled: Option<bool>, cx: &mut Context<Self>) {
        if self.settings.quick_busy {
            return;
        }
        self.settings.quick_busy = true;
        self.settings.quick_error = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            use drift_core::v1::quick_launch::State;
            let result = cx
                .background_executor()
                .spawn(
                    async move { drift_launch::configure_quick(ConfigureQuickLaunch { enabled }) },
                )
                .await;
            // The originating view can disappear during the host transaction.
            // Apply its outcome to the session even after the last window closes.
            let applied = match (&result, enabled) {
                (Ok(quick), Some(_)) => {
                    cx.update(|cx| crate::lifetime::set_resident(quick.state() == State::On, cx))
                }
                _ => true,
            };
            let _ = this.update(cx, |this, cx| {
                this.settings.quick_busy = false;
                match result {
                    Ok(quick) => {
                        this.settings.quick = quick;
                        this.settings.quick_error = !applied;
                    }
                    Err(_) => this.settings.quick_error = true,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn configure_launch(&mut self, enabled: Option<bool>, cx: &mut Context<Self>) {
        if self.settings.launch_busy {
            return;
        }
        self.settings.launch_busy = true;
        self.settings.launch_error = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { drift_launch::configure(ConfigureLaunchShortcut { enabled }) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings.launch_busy = false;
                match result {
                    Ok(observed) => this.settings.launch = observed,
                    Err(_) => this.settings.launch_error = true,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn change_language(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(|prefs| prefs.ui_language = tag.to_owned(), cx);
        let locale = Locale::from_preference(tag);
        if self.locale == locale {
            return;
        }
        self.locale = locale;
        locale.activate_components();
        for listing in self.listings.values() {
            if let Some(field) = &listing.field {
                let placeholder = if listing.search.as_ref().is_some_and(|s| s.recent.is_some()) {
                    locale.text(text::HISTORY_FILTER)
                } else {
                    crate::search::query_placeholder(locale, listing.search.is_some())
                };
                field.input.update(cx, |input, cx| {
                    input.set_placeholder(placeholder, window, cx)
                });
            }
        }
        window.refresh();
        cx.notify();
    }

    pub(crate) fn appearance_controls(
        &mut self,
        page: Option<InternalUri>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if page != Some(InternalUri::Appearance) {
            self.settings.controls = Default::default();
            self.settings.slider = None;
            self.settings.accent_picker = None;
            if self.settings.preview.take().is_some() {
                self.apply_appearance(window, cx);
            }
            return;
        }
        if self.settings.slider.is_some() {
            return;
        }
        let accent = self.settings.values.accent_color;
        let picker = cx.new(|cx| {
            let picker = ColorPickerState::new(window, cx);
            match accent {
                Some(color) => picker.default_value(rgb(color)),
                None => picker,
            }
        });
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, picker, event: &ColorPickerEvent, window, cx| {
                let ColorPickerEvent::Change(Some(color)) = *event else {
                    return;
                };
                let color = color.to_rgb();
                let [r, g, b] =
                    [color.r, color.g, color.b].map(|value| (value * 255.).round() as u8);
                let value = u32::from_be_bytes([0, r, g, b]);
                if color.a != 1. {
                    picker.update(cx, |picker, cx| picker.set_value(rgb(value), window, cx));
                }
                if this.settings.values.accent_color != Some(value) {
                    this.change_settings(|prefs| prefs.accent_color = Some(value), cx);
                    this.apply_appearance(window, cx);
                }
            },
        );
        self.settings.accent_picker = Some((picker, subscription));
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(5.)
                .default_value(self.settings.strength() as f32)
        });
        let subscription = cx.subscribe_in(
            &slider,
            window,
            |this, _, event: &SliderEvent, window, cx| match event {
                SliderEvent::Change(value) => {
                    let strength = value.end().round() as u32;
                    let system = SystemAppearance::current(cx);
                    let previous = this.settings.effective_backdrop(system);
                    this.settings.preview = Some(strength);
                    let backdrop = this.settings.effective_backdrop(system);
                    if previous != backdrop {
                        platform::set_window_mode(window, cx.theme().is_dark(), backdrop);
                    }
                    cx.notify();
                }
                SliderEvent::Release(value) => {
                    this.settings.preview = None;
                    this.change_settings(
                        |pref| pref.acrylic_strength = Some(value.end().round() as u32),
                        cx,
                    );
                }
            },
        );
        self.settings.slider = Some((slider, subscription));
        self.mount_design(window, cx);
    }

    fn update_folder_order(&mut self, before: bool, cx: &mut Context<Self>) {
        let folders_first = self.settings.values.folders_first;
        if before != folders_first {
            for id in self.listings.keys().copied().collect::<Vec<_>>() {
                let view = self.listings.get_mut(&id).unwrap();
                view.sort.folders_first = folders_first;
                if view.source().len() > 1 {
                    self.resort(id, cx);
                }
            }
        }
    }

    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut Preferences),
        cx: &mut Context<Self>,
    ) {
        let before = self.settings.values.clone();
        change(&mut self.settings.values);
        if before == self.settings.values {
            return;
        }
        self.update_folder_order(before.folders_first, cx);
        cx.notify();
        let settings = &mut self.settings;
        let Some(files) = &mut settings.files else {
            return;
        };
        settings.saving = None;
        let state = settings.values.favorites_import_accepted;
        let mut before = before;
        let state_changed = before.favorites_import_accepted != state;
        before.favorites_import_accepted = state;
        let mut save = || -> Result<_, ActionError> {
            let mut replies = Vec::new();
            if before != settings.values {
                replies.push(
                    files
                        .config
                        .save_with(settings.values.clone(), config::encode)?,
                );
            }
            if state_changed {
                replies.push(files.state.save(drift_core::v1::ProfileState {
                    favorites_import_accepted: state,
                    config_migrated: true,
                })?);
            }
            Ok(replies)
        };
        match save() {
            Err(error) => settings.failed(error),
            Ok(replies) => {
                settings.saving = Some(cx.spawn(async move |view, cx| {
                    let mut error = None;
                    for reply in replies {
                        error = error.or(reply.recv().await.unwrap_or_default().failure());
                    }
                    let _ = view.update(cx, |this, cx| {
                        if let Some(error) = error {
                            this.settings.failed(error);
                        } else {
                            this.settings.warning = None;
                        }
                        cx.notify();
                    });
                }));
            }
        }
    }
}
