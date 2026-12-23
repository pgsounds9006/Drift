use crate::v1::{
    ControlBinding, Keymap, TabHint,
    control_binding::{Command, Target},
};

impl ControlBinding {
    pub fn position(&self) -> Option<u32> {
        match (self.command(), self.target) {
            (Command::ActivateTab, Some(Target::TabIndex(index)))
            | (Command::OpenCustomLocation, Some(Target::LocationIndex(index))) => Some(index),
            _ => None,
        }
    }

    fn has_valid_target(&self) -> bool {
        match self.command() {
            Command::Unspecified => false,
            Command::ActivateTab | Command::OpenCustomLocation => self.position().is_some(),
            _ => self.target.is_none(),
        }
    }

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
    fn valid_bindings(&self) -> impl Iterator<Item = &ControlBinding> {
        self.bindings.iter().filter(|b| b.has_valid_target())
    }

    pub fn lookup(
        &self,
        key: &str,
        control: bool,
        alt: bool,
        shift: bool,
    ) -> Option<&ControlBinding> {
        self.valid_bindings().find(|b| {
            b.control.unwrap_or(true) == control
                && b.alt == alt
                && b.shift == shift
                && b.key.eq_ignore_ascii_case(key)
        })
    }

    pub fn primary(&self, command: Command) -> Option<&ControlBinding> {
        self.valid_bindings().find(|b| b.command() == command)
    }

    pub fn position_badge(
        &self,
        command: Command,
        index: u32,
        control: bool,
        alt: bool,
    ) -> Option<&ControlBinding> {
        if !control && !alt {
            return None;
        }
        self.valid_bindings().find(|b| {
            b.command() == command
                && b.position() == Some(index)
                && b.control.unwrap_or(true) == control
                && b.alt == alt
                && !b.shift
                && b.key.len() == 1
        })
    }

    pub fn badge(&self, command: Command) -> Option<&ControlBinding> {
        self.valid_bindings()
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
        if let Some(binding) =
            map.position_badge(Command::ActivateTab, self.index, self.control, self.alt)
        {
            return Some(binding);
        }
        if !self.always_show_number {
            return None;
        }
        map.valid_bindings().find(|b| {
            b.target == Some(Target::TabIndex(self.index))
                && b.key.len() == 1
                && !b.shift
                && (b.control.unwrap_or(true) != b.alt)
        })
    }
}
