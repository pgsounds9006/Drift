//! Inline choices keep the same value and callback when a translation or
//! the available pane width changes the way they are presented.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Layout<'a> {
    pub window: &'a Window,
    pub width: Pixels,
    pub p: Palette,
    pub locale: Locale,
}

impl Layout<'_> {
    pub(super) fn inset(self, amount: Pixels) -> Self {
        Self {
            width: (self.width - amount).max(px(0.)),
            ..self
        }
    }

    pub(super) fn choice<T: Copy + Eq + 'static, const N: usize>(
        self,
        (id, title): (&'static str, Message),
        current: T,
        choices: [(T, &'static str, Message); N],
        change: impl Fn(&mut Explorer, T, &mut Window, &mut Context<Explorer>) + Clone + 'static,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        self.options(
            (id, title, None),
            current,
            choices.map(|(value, key, message)| (value, key, self.locale.text(message))),
            change,
            cx,
        )
    }

    pub(super) fn options<T: Copy + Eq + 'static>(
        self,
        (id, title, hint): (&'static str, Message, Option<SharedString>),
        current: T,
        choices: impl IntoIterator<Item = (T, impl Into<ElementId>, impl Into<SharedString>)>,
        change: impl Fn(&mut Explorer, T, &mut Window, &mut Context<Explorer>) + Clone + 'static,
        cx: &Context<Explorer>,
    ) -> AnyElement {
        let title = self.locale.text(title);
        let choices: Vec<(_, ElementId, SharedString)> = choices
            .into_iter()
            .map(|(value, key, label)| (value, key.into(), label.into()))
            .collect();
        // Small buttons use 0.875 rem text and 0.5 rem per side.
        // Allow for pixel snapping at segment edges.
        let padding = self.window.rem_size();
        let group_width = choices.iter().fold(px(0.), |sum, (_, _, label)| {
            sum + label_width(self.window, label.clone(), px(14.)).ceil() + padding + px(2.)
        });
        let control = if group_width <= self.width {
            segments(id, false, current, choices, change, cx).into_any_element()
        } else {
            let selected = choices
                .iter()
                .find(|(value, _, _)| *value == current)
                .map(|(_, _, label)| label.clone())
                .unwrap_or_default();
            let owner = cx.weak_entity();
            Button::new(id)
                .small()
                .accessibility_label(format!("{title}  {selected}"))
                .label(selected)
                .icon(IconName::ChevronDown)
                .dropdown_menu(move |mut menu, window, cx| {
                    crate::platform::redraw_on_change(&cx.entity(), window, cx);
                    for (value, _, label) in &choices {
                        let owner = owner.clone();
                        let change = change.clone();
                        let value = *value;
                        menu = menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(value == current)
                                .on_click(move |_, window, cx| {
                                    let _ = owner
                                        .update(cx, |this, cx| change(this, value, window, cx));
                                }),
                        );
                    }
                    menu
                })
                .into_any_element()
        };
        annotated_row(title.into(), hint.map(Note::Hint), control, self.p)
    }
}

pub(super) fn segments<T: Copy + Eq + 'static>(
    id: &'static str,
    compact: bool,
    current: T,
    choices: impl IntoIterator<
        Item = (T, impl Into<ElementId>, impl Into<SharedString>),
        IntoIter: ExactSizeIterator,
    >,
    change: impl Fn(&mut Explorer, T, &mut Window, &mut Context<Explorer>) + Clone + 'static,
    cx: &Context<Explorer>,
) -> ButtonGroup {
    let choices = choices.into_iter();
    ButtonGroup::new(id)
        .small()
        .children(choices.map(|(value, key, label)| {
            let change = change.clone();
            Button::new(key)
                .when(compact, |button| button.px_1())
                .label(label)
                .selected(current == value)
                .aria_selected(current == value)
                .on_click(cx.listener(move |view, _, window, cx| change(view, value, window, cx)))
        }))
}
