//! Application preferences with a single meaning across settings and menus.
//! Each caller chooses how to present the value; writes go through change_settings.
use super::{Message, Preferences, text};
use drift_core::v1::preferences::FileColumns;

#[derive(Clone, Copy)]
pub(crate) struct Preference<T> {
    pub id: &'static str,
    pub title: Message,
    pub read: fn(&Preferences) -> T,
    pub write: fn(&mut Preferences, T),
}

impl<T> Preference<T> {
    fn restore(&self, values: &mut Preferences, defaults: &Preferences) {
        (self.write)(values, (self.read)(defaults));
    }
}

pub(crate) const ORDER: Preference<bool> = Preference {
    id: "folder-order",
    title: text::SETTINGS_FOLDER_ORDER,
    read: |p| p.folders_first,
    write: |p, value| p.folders_first = value,
};

pub(crate) const COLUMNS: [(Preference<bool>, Message); 2] = [
    (
        Preference {
            id: "show-file-modified",
            title: text::SETTINGS_SHOW_MODIFIED,
            read: |p| !p.file_columns.unwrap_or_default().hide_modified,
            write: |p, show| p.file_columns.get_or_insert_default().hide_modified = !show,
        },
        text::COLUMN_MODIFIED,
    ),
    (
        Preference {
            id: "show-file-size",
            title: text::SETTINGS_SHOW_SIZE,
            read: |p| !p.file_columns.unwrap_or_default().hide_size,
            write: |p, show| p.file_columns.get_or_insert_default().hide_size = !show,
        },
        text::COLUMN_SIZE,
    ),
];

const DEFAULT_EXTRA: u32 = 8;
pub(crate) const EXTRA_WIDTHS: [u32; 6] = [DEFAULT_EXTRA, 16, 24, 32, 48, 64];

pub(crate) fn name_extra_width(columns: FileColumns) -> u32 {
    columns
        .auto_name_extra_width
        .filter(|value| EXTRA_WIDTHS.contains(value))
        .unwrap_or(DEFAULT_EXTRA)
}

pub(crate) const NAME_PADDING: Preference<u32> = Preference {
    id: "file-name-extra-width",
    title: text::SETTINGS_FILE_NAME_EXTRA_WIDTH,
    read: |p| name_extra_width(p.file_columns.unwrap_or_default()),
    write: |p, value| {
        p.file_columns.get_or_insert_default().auto_name_extra_width =
            (value != DEFAULT_EXTRA && EXTRA_WIDTHS.contains(&value)).then_some(value);
    },
};

pub(crate) const CUSTOM_DISTANCE: u32 = 32;
pub(crate) const DISTANCE_STEP: u32 = 4;
pub(crate) const DRAG_AREA: Preference<Option<u32>> = Preference {
    id: "file-drag-area",
    title: text::SETTINGS_FILE_DRAG,
    read: |p| p.drag_extra_width,
    write: |p, distance| p.drag_extra_width = distance.map(|n| n.min(super::MAX_DRAG_EXTRA_WIDTH)),
};

pub(crate) fn reset_file_list(prefs: &mut Preferences) {
    let defaults = super::config::defaults();
    ORDER.restore(prefs, &defaults);
    for (column, _) in COLUMNS {
        column.restore(prefs, &defaults);
    }
    NAME_PADDING.restore(prefs, &defaults);
    DRAG_AREA.restore(prefs, &defaults);
    // Older profiles can still have explicit global widths. Keep those.
    if prefs.file_columns == Some(FileColumns::default()) {
        prefs.file_columns = None;
    }
}

pub(crate) const TABS: [(Preference<bool>, Message); 2] = [
    (
        Preference {
            id: "tab-numbers",
            title: text::SETTINGS_TAB_NUMBERS_TOGGLE,
            read: |p| p.always_show_tab_numbers,
            write: |p, show| p.always_show_tab_numbers = show,
        },
        text::SETTINGS_TAB_NUMBERS,
    ),
    (
        Preference {
            id: "close-buttons",
            title: text::SETTINGS_CLOSE_BUTTONS,
            read: |p| p.always_show_close_buttons,
            write: |p, show| p.always_show_close_buttons = show,
        },
        text::SETTINGS_CLOSE_BUTTONS,
    ),
];

pub(crate) const NAVIGATION: [Preference<bool>; 2] = [
    Preference {
        id: "navigation-buttons",
        title: text::SETTINGS_NAVIGATION_BUTTONS,
        read: |p| p.show_navigation_buttons,
        write: |p, show| p.show_navigation_buttons = show,
    },
    Preference {
        id: "tree-paths",
        title: text::SETTINGS_TREE_PATHS,
        read: |p| !p.hide_tree_paths,
        write: |p, show| p.hide_tree_paths = !show,
    },
];

pub(super) fn reset_navigation(prefs: &mut Preferences) {
    let defaults = super::config::defaults();
    for option in TABS.iter().map(|(option, _)| option).chain(&NAVIGATION) {
        option.restore(prefs, &defaults);
    }
}
