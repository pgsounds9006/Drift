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

pub(super) fn toolbar_button(
    id: &'static str,
    command: Control,
    image: IconName,
    view: &Explorer,
    hint: Option<Palette>,
    disabled: Option<&'static str>,
    cx: &Context<Explorer>,
) -> Button {
    let shortcut = view.settings.keyboard.map.badge(command);
    let title = title(view, command);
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
    if let Some(reason) = disabled {
        return button
            .accessibility_label(if reason.is_empty() {
                title
            } else {
                format!("{title}  {reason}")
            })
            .disabled(true);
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
