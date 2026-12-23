//! Resolve a key against the focused surface before running a command.
//! A binding may be remapped. Text editing still owns its physical keys.
use super::FileAction;
use drift_core::v1::{Keymap, control_binding::Command};
use gpui_kit::Keystroke;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Focus {
    Address,
    Query,
    Listing,
    Other,
}

pub(super) struct KeyScope {
    pub focus: Focus,
    pub has_query: bool,
    pub page: bool,
    pub menu: bool,
}

pub(super) enum Route {
    Pass,
    File(FileAction),
    Control(Command, Option<u32>),
    ListKey,
    RevertAddress,
    ClosePage,
    DismissQuery,
    Activate,
    ClearSelection,
}

impl KeyScope {
    pub(super) fn route(&self, stroke: &Keystroke, map: &Keymap) -> Route {
        let key = stroke.key.as_str();
        let mods = stroke.modifiers;
        if !mods.platform
            && !mods.function
            && let Some(binding) = map.lookup(key, mods.control, mods.alt, mods.shift)
        {
            let command = binding.command();
            if self.reserved(stroke, command) {
                return Route::Pass;
            }
            if let Some(action) = FileAction::for_command(command) {
                if self.page || self.menu || matches!(self.focus, Focus::Address | Focus::Query) {
                    return Route::Pass;
                }
                return Route::File(action);
            }
            return Route::Control(command, binding.position());
        }

        let results = matches!(self.focus, Focus::Listing | Focus::Query);
        if mods == Default::default() {
            match key {
                "escape" if self.focus == Focus::Address => return Route::RevertAddress,
                "escape" if self.page => return Route::ClosePage,
                _ if self.page => return Route::Pass,
                "escape" if self.has_query && !self.menu => return Route::DismissQuery,
                "enter" if results => return Route::Activate,
                "escape" if self.focus == Focus::Listing => return Route::ClearSelection,
                _ => {}
            }
        }

        // The listing determines which movement keys it supports. A query
        // shares only plain Up/Down with its results.
        if !self.page
            && !self.menu
            && results
            && !mods.control
            && !mods.alt
            && !mods.platform
            && (self.focus != Focus::Query || !mods.shift && matches!(key, "up" | "down"))
        {
            return Route::ListKey;
        }
        Route::Pass
    }

    fn reserved(&self, stroke: &Keystroke, command: Command) -> bool {
        let key = stroke.key.as_str();
        let mods = stroke.modifiers;
        if key == "backspace" && self.page && self.focus != Focus::Listing {
            return true;
        }
        if !matches!(self.focus, Focus::Address | Focus::Query) {
            return false;
        }
        key == "backspace"
            || matches!(command, Command::NewFolder | Command::Undo | Command::Redo)
            || !mods.alt
                && (matches!(key, "delete" | "insert" | "left" | "right" | "home" | "end")
                    || mods.control && matches!(key, "a" | "c" | "v" | "x" | "z" | "y"))
    }
}
