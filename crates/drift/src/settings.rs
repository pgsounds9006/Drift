//! Persisted preferences. Page navigation belongs to the window.
mod config;
mod context_menu;
pub(crate) use context_menu::MenuTab;
pub(crate) mod design;
mod folders;
pub(crate) mod keyboard;
pub(crate) mod preferences;
pub(crate) mod update;

use drift_core::{
    InternalPage,
    v1::{
        ActionError, ConfigureRegistration, LaunchShortcut, Preferences, ProfileState, QuickLaunch,
        preferences::TabBackdrop,
    },
};
use gpui_kit::{
    AppContext, Context, Entity, Hsla, Subscription, Task, Window,
    component::{
        ActiveTheme,
        color_picker::{ColorPickerEvent, ColorPickerState},
        input::{InputEvent, InputState},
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
pub(crate) const MAX_DRAG_EXTRA_WIDTH: u32 = 64;
pub const DEFAULT_STRENGTH: u32 = 35;

// Only the current settings page owns a search box. Switching pages drops
// both the query and its subscription, including any ongoing IME composition.
pub(crate) struct CommandSearch {
    pub input: Entity<InputState>,
    pub label: Message,
    _subscription: Subscription,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum IndexSection {
    Location(uuid::Uuid),
    Storage,
}

/// Window-local disclosure state. A scan result must never move the viewport.
#[derive(Default)]
pub(crate) struct IndexPage {
    pub expanded: std::collections::HashSet<IndexSection>,
    pub reveal: std::rc::Rc<std::cell::Cell<Option<IndexSection>>>,
    pub scroll: gpui_kit::ScrollHandle,
}

impl IndexPage {
    pub fn toggle(&mut self, section: IndexSection) {
        let opened = !self.expanded.remove(&section);
        if opened {
            self.expanded.insert(section);
        }
        self.reveal.set(opened.then_some(section));
    }
}

#[derive(Default)]
pub struct Settings {
    pub(crate) context_menu: context_menu::ContextMenu,
    pub(crate) command_search: Option<CommandSearch>,
    pub(crate) folders: folders::Folders,
    pub(crate) keyboard: keyboard::Keyboard,
    pub values: Preferences,
    pub(crate) profile: ProfileState,
    pub quick: QuickLaunch,
    pub quick_busy: bool,
    pub quick_error: bool,
    pub launch: LaunchShortcut,
    pub launch_requires_quick: bool,
    pub launch_busy: bool,
    pub launch_error: bool,
    pub warning: Option<Message>,
    files: Option<config::Files>,
    saving: Option<Task<()>>,
    slider: Option<(Entity<SliderState>, Subscription)>,
    drag_slider: Option<(Entity<SliderState>, Subscription)>,
    accent_picker: Option<(Entity<ColorPickerState>, Subscription)>,
    preview: Option<u32>,
    controls: design::Controls,
    pub(crate) design_section: usize,
    pub(crate) design_open: bool,
    index_progress: Option<Task<()>>,
    pub(crate) index_page: IndexPage,
}

impl Settings {
    // GPUI's test scheduler must only be woken by its own thread. Wait for the
    // real file writer before the executor first polls its acknowledgement.
    #[cfg(test)]
    pub(crate) fn flush_config(&mut self) {
        if let Some(files) = &mut self.files {
            files.config.flush();
        }
    }

    pub fn load(shortcuts: Option<&shortcuts::Store>) -> Self {
        let mut settings = Self {
            values: config::defaults(),
            ..Self::default()
        };
        if let Some(shortcuts) = shortcuts {
            settings.context_menu = context_menu::ContextMenu::load(shortcuts);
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
                self.profile = loaded.profile;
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
        &self.slider.as_ref().expect("backdrop controls mounted").0
    }

    // A reset or reload replaces the model behind both editors, even if
    // only one of them is visible on the current page.
    fn clear_display_editors(&mut self) {
        self.accent_picker = None;
        self.slider = None;
        self.preview = None;
    }

    pub(crate) fn drag_slider(&self) -> &Entity<SliderState> {
        &self.drag_slider.as_ref().expect("file list page mounted").0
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
        if self.settings.keyboard.saving {
            return;
        }
        self.settings.command_search = None;
        self.mount_command_search(self.page, window, cx);
        let before = self.settings.values.folders_first;
        if self.settings.read() {
            crate::lifetime::apply_activation(self.settings.keyboard.activation(), cx);
            self.settings.configure_updates(cx);
            self.update_folder_order(before, cx);
            self.settings.clear_display_editors();
            self.settings.drag_slider = None;
            self.settings_controls(self.page, window, cx);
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
            use drift_core::v1::RegistrationState as State;
            let result = cx
                .background_executor()
                .spawn(
                    async move { drift_launch::configure_quick(ConfigureRegistration { enabled }) },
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
            let (result, requires_quick) = cx
                .background_executor()
                .spawn(async move {
                    let result = drift_launch::configure(ConfigureRegistration { enabled });
                    (result, platform::launch::direct_launch())
                })
                .await;
            // Registration outlives the settings view, even on a windowless tray.
            cx.update(|cx| {
                if let Some(tray) = crate::lifetime::tray(cx) {
                    tray.refresh_shortcut();
                }
            });
            let _ = this.update(cx, |this, cx| {
                this.settings.launch_busy = false;
                this.settings.launch_requires_quick = requires_quick;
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
        if let Some(search) = &self.settings.command_search {
            search.input.update(cx, |input, cx| {
                input.set_placeholder(locale.text(search.label), window, cx)
            });
        }
        for (_, listing) in self.tabs.entries() {
            if let Some(field) = &listing.field {
                let placeholder = if listing.is_history() {
                    locale.text(text::HISTORY_FILTER)
                } else {
                    crate::search::query_placeholder(locale, listing.search().is_some())
                };
                field.input.update(cx, |input, cx| {
                    input.set_placeholder(placeholder, window, cx)
                });
            }
        }
        window.refresh();
        cx.notify();
    }

    pub(crate) fn reset_display(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = config::defaults();
        self.change_settings(
            |pref| {
                pref.color_mode = defaults.color_mode;
                pref.tab_backdrop = defaults.tab_backdrop;
                pref.accent_color = defaults.accent_color;
                pref.ui_scale = defaults.ui_scale;
                pref.acrylic_strength = defaults.acrylic_strength;
                pref.name_ellipsis_at_end = defaults.name_ellipsis_at_end;
            },
            cx,
        );
        self.settings.clear_display_editors();
        self.settings_controls(self.page, window, cx);
        self.apply_appearance(window, cx);
        window.refresh();
        cx.notify();
    }

    pub(crate) fn reset_file_list(&mut self, cx: &mut Context<Self>) {
        self.change_settings(preferences::reset_file_list, cx);
        self.mount_drag_slider(cx);
        cx.notify();
    }

    pub(crate) fn reset_drag_area(&mut self, cx: &mut Context<Self>) {
        self.change_settings(|p| (preferences::DRAG_AREA.write)(p, None), cx);
        self.mount_drag_slider(cx);
        cx.notify();
    }

    fn mount_drag_slider(&mut self, cx: &mut Context<Self>) {
        let width = (preferences::DRAG_AREA.read)(&self.settings.values)
            .unwrap_or(preferences::CUSTOM_DISTANCE);
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(MAX_DRAG_EXTRA_WIDTH as f32)
                .step(preferences::DISTANCE_STEP as f32)
                .default_value(width as f32)
        });
        let subscription = cx.subscribe(&slider, |this, _, event: &SliderEvent, cx| match event {
            SliderEvent::Change(_) => cx.notify(),
            SliderEvent::Release(value) => {
                if this.settings.values.drag_extra_width.is_none() {
                    return;
                }
                this.change_settings(
                    |prefs| (preferences::DRAG_AREA.write)(prefs, Some(value.end().round() as u32)),
                    cx,
                );
            }
        });
        self.settings.drag_slider = Some((slider, subscription));
    }

    pub(crate) fn watch_index_progress(&mut self, cx: &mut Context<Self>) {
        if self.page != Some(InternalPage::Index)
            || !cx
                .try_global::<crate::index::manager::Service>()
                .is_some_and(|s| s.state().status.busy)
        {
            self.settings.index_progress = None;
        } else if self.settings.index_progress.is_none() {
            self.settings.index_progress = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn mount_command_search(
        &mut self,
        page: Option<InternalPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = match page {
            Some(InternalPage::Shortcuts) => text::KEYBOARD_SEARCH,
            Some(InternalPage::ContextMenu) => text::SETTINGS_MENU_SEARCH,
            _ => {
                self.settings.command_search = None;
                self.settings.keyboard.editor = None;
                return;
            }
        };
        if self
            .settings
            .command_search
            .as_ref()
            .is_some_and(|s| s.label == label)
        {
            return;
        }
        self.settings.keyboard.editor =
            (page == Some(InternalPage::Shortcuts)).then(keyboard::Editor::default);
        if page == Some(InternalPage::ContextMenu) {
            self.settings.context_menu.refresh(cx);
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(self.locale.text(label)));
        platform::redraw_on_change(&input, window, cx);
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Focus)
                && let Some(editor) = &mut this.settings.keyboard.editor
            {
                editor.cancel();
            }
            if matches!(
                event,
                InputEvent::Focus | InputEvent::Change | InputEvent::Blur
            ) {
                cx.notify();
            }
        });
        self.settings.command_search = Some(CommandSearch {
            input,
            label,
            _subscription: subscription,
        });
    }

    pub(crate) fn settings_controls(
        &mut self,
        page: Option<InternalPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if page != Some(InternalPage::Index) {
            self.settings.index_page = IndexPage::default();
        }
        self.watch_index_progress(cx);
        self.mount_command_search(page, window, cx);
        if page == Some(InternalPage::Files) {
            if self.settings.drag_slider.is_none() {
                self.mount_drag_slider(cx);
            }
        } else {
            self.settings.drag_slider = None;
        }
        if page != Some(InternalPage::Appearance) {
            self.settings.accent_picker = None;
        } else if self.settings.accent_picker.is_none() {
            self.mount_accent_picker(window, cx);
        }
        self.mount_design(window, cx);
        if !matches!(
            page,
            Some(InternalPage::Appearance | InternalPage::Navigation)
        ) {
            self.settings.slider = None;
            if self.settings.preview.take().is_some() {
                self.apply_appearance(window, cx);
            }
            return;
        }
        if self.settings.slider.is_some() {
            return;
        }
        self.mount_acrylic_slider(window, cx);
    }

    fn mount_accent_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    }

    fn mount_acrylic_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    }

    fn update_folder_order(&mut self, before: bool, cx: &mut Context<Self>) {
        let folders_first = self.settings.values.folders_first;
        if before != folders_first {
            for id in self.tabs.entries().map(|(id, _)| id).collect::<Vec<_>>() {
                let view = self.tabs.listing_mut(id).unwrap();
                view.sort.folders_first = folders_first;
                if view.is_directory() && view.unfiltered_rows().len() > 1 {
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
        self.change_settings_and_profile(|values, _| change(values), cx);
    }

    pub(crate) fn change_settings_and_profile(
        &mut self,
        change: impl FnOnce(&mut Preferences, &mut ProfileState),
        cx: &mut Context<Self>,
    ) {
        let settings = &mut self.settings;
        let before = settings.values.clone();
        let profile = settings.profile;
        change(&mut settings.values, &mut settings.profile);
        let config_changed = before != settings.values;
        let profile_changed = profile != settings.profile;
        if !config_changed && !profile_changed {
            return;
        }
        if profile_changed {
            settings.profile.config_migrated = true;
        }
        self.update_folder_order(before.folders_first, cx);
        cx.notify();
        let settings = &mut self.settings;
        let Some(files) = &mut settings.files else {
            return;
        };
        settings.saving = None;
        let mut save = || -> Result<_, ActionError> {
            let mut replies = Vec::new();
            if config_changed {
                replies.push(
                    files
                        .config
                        .save_with(settings.values.clone(), config::encode)?,
                );
            }
            if profile_changed {
                replies.push(files.state.save(settings.profile)?);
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
