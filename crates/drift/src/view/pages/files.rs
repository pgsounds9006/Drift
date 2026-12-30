mod preview;

use super::*;
use preferences::{COLUMNS, DRAG_AREA, EXTRA_WIDTHS, NAME_PADDING, ORDER};
use preview::Preview;

impl Explorer {
    pub(super) fn file_list_settings<P: ParentElement + FluentBuilder>(
        &self,
        content: P,
        layout: Layout<'_>,
        cx: &Context<Self>,
    ) -> P {
        let p = layout.p;
        let locale = self.locale;
        let values = &self.settings.values;
        let columns = horizontal()
            .gap(scaled(GROUP_GAP * 2.))
            .flex_wrap()
            .children(COLUMNS.map(|(setting, label)| {
                horizontal()
                    .gap(GROUP_GAP)
                    .child(locale.text(label))
                    .child(self.preference_switch(setting, cx))
            }));
        let slider = self.settings.drag_slider();
        let custom = (DRAG_AREA.read)(values).is_some();
        let distance = slider.read(cx).value().end().round() as u32;
        content
            .child(first_heading(locale.text(text::SETTINGS_FILE_COLUMNS)))
            .child(layout.choice(
                (ORDER.id, ORDER.title),
                (ORDER.read)(values),
                [
                    (false, "files-first", text::SETTINGS_FILES_FIRST),
                    (true, "folders-first", text::SETTINGS_FOLDERS_FIRST),
                ],
                |this, first, _, cx| this.change_settings(|p| (ORDER.write)(p, first), cx),
                cx,
            ))
            .child(row(locale.text(text::SETTINGS_VISIBLE_COLUMNS), columns, p))
            .child(layout.options(
                (
                    NAME_PADDING.id,
                    NAME_PADDING.title,
                    Some(locale.text(text::SETTINGS_NAME_WIDTH_HINT).into()),
                ),
                (NAME_PADDING.read)(values),
                EXTRA_WIDTHS.map(|value| {
                    (
                        value,
                        (NAME_PADDING.id, value),
                        text::settings_pixels(locale, value.to_string()),
                    )
                }),
                |view, value, _, cx| view.change_settings(|p| (NAME_PADDING.write)(p, value), cx),
                cx,
            ))
            .child(
                horizontal()
                    .mt(scaled(SECTION_TOP))
                    .mb(INSET)
                    .justify_between()
                    .flex_wrap()
                    .gap(INSET)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(locale.text(text::SETTINGS_DRAG_SELECTION)),
                    )
                    .child(
                        reset_button("reset-drag", locale.text(text::SETTINGS_RESET_DRAG))
                            .disabled(!custom)
                            .on_click(cx.listener(|view, _, _, cx| view.reset_drag_area(cx))),
                    ),
            )
            .child(layout.choice(
                (DRAG_AREA.id, DRAG_AREA.title),
                custom,
                [
                    (false, "drag-columns", text::SETTINGS_DRAG_COLUMNS),
                    (true, "drag-custom", text::SETTINGS_DRAG_CUSTOM),
                ],
                move |this, custom, _, cx| {
                    this.change_settings(
                        |prefs| (DRAG_AREA.write)(prefs, custom.then_some(distance)),
                        cx,
                    );
                },
                cx,
            ))
            .when(custom, |content| {
                content.child(slider_row(
                    "drag-extra-width",
                    locale.text(text::SETTINGS_DRAG_EXTRA),
                    None,
                    slider,
                    text::settings_pixels(locale, distance.to_string()),
                    true,
                    p,
                ))
            })
            .child(Preview {
                p,
                locale,
                width: layout.width,
                columns: values.file_columns.unwrap_or_default(),
                folders_first: (ORDER.read)(values),
                distance: custom.then_some(distance),
            })
    }
}
