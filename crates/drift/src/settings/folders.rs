//! Save only explicit changes. Do not record every visited path here.
use super::Settings;
use crate::{
    listing::{Column, Sort},
    shortcuts,
    storage::Store,
};
use drift_core::v1::{
    ActionError, FolderViews,
    folder_views::{View, view},
    preferences::FileColumns,
};

const LIMIT: usize = 512;

#[derive(Default)]
pub(crate) struct Folders {
    values: FolderViews,
    file: Option<Store<FolderViews>>,
}

impl Folders {
    pub(super) fn load(base: &shortcuts::Store) -> Result<Self, ActionError> {
        let mut file = base.sibling::<FolderViews>("folder-views.pb");
        let values = file.read(|v| {
            v.entries.len() <= LIMIT
                && v.entries
                    .iter()
                    .all(|e| !e.path_key.is_empty() && view::Column::try_from(e.sort_by).is_ok())
        })?;
        Ok(Self {
            values,
            file: Some(file),
        })
    }

    fn get(&self, key: &[u8]) -> Option<&View> {
        self.values.entries.iter().rev().find(|v| v.path_key == key)
    }

    fn update(&mut self, key: &[u8], change: impl Fn(&mut View) + Send + 'static) {
        if key.is_empty() {
            return;
        }
        let key = key.to_vec();
        let apply = move |list: &mut FolderViews| {
            let mut view = list
                .entries
                .iter()
                .position(|entry| entry.path_key == key)
                .map(|i| list.entries.remove(i))
                .unwrap_or_else(|| View {
                    path_key: key.clone(),
                    ..Default::default()
                });
            change(&mut view);
            if view.descending || view.sort_by != 0 || view.widths.is_some() {
                list.entries.push(view);
                list.entries
                    .drain(..list.entries.len().saturating_sub(LIMIT));
            }
        };
        apply(&mut self.values);
        if let Some(file) = self.file.as_mut() {
            // Merge the changed fields with writes from other windows.
            let _ = file.edit(move |latest| {
                apply(latest);
                Ok(())
            });
        }
    }

    pub(crate) fn set_sort(&mut self, key: &[u8], sort: Sort) {
        self.update(key, move |v| {
            v.sort_by = match sort.column {
                Column::Name => view::Column::Name,
                Column::Modified => view::Column::Modified,
                Column::Size => view::Column::Size,
            }
            .into();
            v.descending = sort.descending;
        });
    }

    pub(crate) fn set_widths(&mut self, key: &[u8], widths: FileColumns) {
        self.update(key, move |v| {
            v.widths = Some(FileColumns {
                name_width: widths.name_width,
                modified_width: widths.modified_width,
                size_width: widths.size_width,
                ..Default::default()
            });
        });
    }
}

impl Settings {
    pub(crate) fn sort_for(&self, key: &[u8]) -> Sort {
        let entry = self.folders.get(key);
        Sort {
            column: match entry.map(View::sort_by).unwrap_or_default() {
                view::Column::Name => Column::Name,
                view::Column::Modified => Column::Modified,
                view::Column::Size => Column::Size,
            },
            descending: entry.is_some_and(|v| v.descending),
            folders_first: self.values.folders_first,
        }
    }

    pub(crate) fn columns_for(&self, key: &[u8]) -> FileColumns {
        let mut global = self.values.file_columns.unwrap_or_default();
        if let Some(widths) = self.folders.get(key).and_then(|v| v.widths) {
            global.name_width = widths.name_width;
            global.modified_width = widths.modified_width;
            global.size_width = widths.size_width;
        }
        global
    }
}
