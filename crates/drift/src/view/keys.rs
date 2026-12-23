use super::*;
use gpui_kit::component::Disableable;

pub(super) fn show_hints(modifiers: Modifiers) -> bool {
    modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.platform
        && !modifiers.function
}

pub(super) fn show_alt_hints(modifiers: Modifiers) -> bool {
    modifiers.alt
        && !modifiers.control
        && !modifiers.shift
        && !modifiers.platform
        && !modifiers.function
}

pub(super) fn title(view: &Explorer, command: Control) -> String {
    format!(
        "{}  {}",
        control_name(view.locale, command),
        view.settings.keyboard.chord(command)
    )
}

pub(super) const SLOT: Pixels = px(20.);

pub(super) fn badge(
    id: impl Into<ElementId>,
    binding: &ControlBinding,
    active: bool,
    p: Palette,
) -> AnyElement {
    let label = SharedString::from(binding.key.clone());
    horizontal()
        .size(SLOT * p.zoom)
        .justify_center()
        .flex_shrink_0()
        .id(id)
        .aria_label(label.clone())
        .rounded(ROW_RADIUS)
        .bg(if active { p.selected } else { p.paper })
        .secondary_text()
        .child(label)
        .test_support()
        .into_any_element()
}

// Identity, artwork, command and availability always refer to the same tool.
#[derive(Clone, Copy)]
pub(super) enum Tool {
    NewTab,
    Search,
    Back,
    Forward,
}

impl Explorer {
    pub(super) fn toolbar_button(
        &self,
        tool: Tool,
        hint: Option<Palette>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let navigation = || self.tabs.active_tab().and_then(|tab| tab.navigation());
        let reason = match tool {
            Tool::Search => self.search_hint(),
            _ => None,
        };
        let (id, command, image, enabled) = match tool {
            Tool::NewTab => ("new", Control::NewTab, IconName::Plus, true),
            Tool::Search => (
                "new-search",
                Control::Search,
                IconName::Search,
                reason.is_none(),
            ),
            Tool::Back => (
                "history-back",
                Control::Back,
                IconName::ArrowLeft,
                navigation().is_some_and(|n| n.cursor > 0)
                    || self
                        .active()
                        .analysis()
                        .and_then(|a| a.tree())
                        .is_some_and(|tree| tree.can_go_up()),
            ),
            Tool::Forward => (
                "history-forward",
                Control::Forward,
                IconName::ArrowRight,
                navigation().is_some_and(|n| n.cursor as usize + 1 < n.history.len()),
            ),
        };
        let shortcut = self.settings.keyboard.map.badge(command);
        let title = title(self, command);
        let button = Button::new(id).ghost().small().map(|button| {
            if let (Some(p), Some(shortcut)) = (hint, shortcut) {
                button
                    .size_6()
                    .p_0()
                    .child(badge(format!("{id}-key"), shortcut, false, p))
            } else {
                button.icon(image)
            }
        });
        if !enabled {
            let label = match reason {
                Some(reason) => format!("{title}  {reason}"),
                None => title,
            };
            return button.accessibility_label(label).disabled(true);
        }
        button
            .when(command != Control::NewTab, |button| {
                button.tooltip(title.clone())
            })
            .accessibility_label(title)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.invoke_control(command, None, window, cx);
            }))
    }
}
