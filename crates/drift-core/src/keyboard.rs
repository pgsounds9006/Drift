use crate::v1::{ControlBinding, Keymap, TabHint, control_binding::Command};

impl ControlBinding {
    pub fn ctrl_only(&self) -> bool {
        self.control.unwrap_or(true) && !self.alt && !self.shift
    }

    pub fn chord(&self) -> String {
        let mut label = String::new();
        if self.control.unwrap_or(true) {
            label.push_str("Ctrl+");
        }
        if self.alt {
            label.push_str("Alt+");
        }
        if self.shift {
            label.push_str("Shift+");
        }
        label.push_str(&self.key);
        label
    }
}

impl Keymap {
    pub fn lookup(
        &self,
        key: &str,
        control: bool,
        alt: bool,
        shift: bool,
    ) -> Option<&ControlBinding> {
        self.bindings.iter().find(|b| {
            b.control.unwrap_or(true) == control
                && b.alt == alt
                && b.shift == shift
                && b.key.eq_ignore_ascii_case(key)
        })
    }

    pub fn primary(&self, command: Command) -> Option<&ControlBinding> {
        self.bindings.iter().find(|b| b.command() == command)
    }

    pub fn badge(&self, command: Command) -> Option<&ControlBinding> {
        self.bindings
            .iter()
            .find(|b| b.command() == command && b.ctrl_only() && b.key.len() == 1)
    }
}

impl TabHint {
    pub fn binding<'a>(&self, map: &'a Keymap) -> Option<&'a ControlBinding> {
        if self.control
            && self.active
            && self.can_open_terminal
            && let Some(terminal) = map.badge(Command::Terminal)
        {
            return Some(terminal);
        }
        if !self.control && !self.always_show_number {
            return None;
        }
        map.bindings
            .iter()
            .find(|b| b.tab_index == Some(self.index) && b.ctrl_only() && b.key.len() == 1)
    }
}
