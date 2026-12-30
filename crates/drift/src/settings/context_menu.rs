//! The catalog remembers what the shell offered. Only the user's explicit
//! visibility choices belong in config.toml.
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::{
    explorer::Explorer,
    localization::{Locale, text},
    menu::{MenuActions, RowIcon},
    shortcuts,
    storage::Store,
};
use drift_core::{
    InternalPage,
    v1::{
        ActionError, MenuBitmap, MenuCatalog, MenuChoice, MenuItem, menu_catalog::Entry,
        menu_item::Icon as MenuIcon,
    },
};
use gpui_kit::{Context, Pixels, Task};

pub(crate) type EntryKey = (String, Option<String>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MenuTab {
    #[default]
    Builtins,
    Extensions,
}

pub(crate) struct Extension<'a> {
    pub(crate) key: &'a str,
    pub(crate) label: String,
    pub(crate) submenu: bool,
    pub(crate) depth: usize,
    entry: &'a Entry,
}

impl Extension<'_> {
    pub(crate) fn record_key(&self) -> EntryKey {
        entry_key(self.entry)
    }
}

struct CachedIcon {
    bitmap: Option<MenuBitmap>,
    submenu: bool,
    row: RowIcon,
}

#[derive(Default)]
pub(crate) struct ContextMenu {
    known: MenuCatalog,
    file: Option<Store<MenuCatalog>>,
    sync: Option<Task<()>>,
    pending_icons: HashSet<EntryKey>,
    icons: RefCell<HashMap<EntryKey, CachedIcon>>,
    pub(crate) column_width: Cell<Option<(Locale, f32, Pixels)>>,
    pub(crate) failed: bool,
    pub(crate) tab: MenuTab,
}

fn entry_key(entry: &Entry) -> EntryKey {
    (
        entry.key.clone(),
        entry.key.is_empty().then(|| entry.label.clone()),
    )
}

fn matches_key(entry: &Entry, key: &EntryKey) -> bool {
    entry.key == key.0 && key.1.as_ref().is_none_or(|label| entry.label == *label)
}

fn valid(catalog: &MenuCatalog) -> bool {
    let mut seen = std::collections::HashSet::new();
    catalog.entries.iter().all(|entry| {
        !entry.label.is_empty()
            && !entry.label.chars().any(char::is_control)
            && !entry.key.chars().any(char::is_control)
            && entry.icon.as_ref().is_none_or(|icon| icon.valid())
            && seen.insert((&entry.key, entry.key.is_empty().then_some(&entry.label)))
    })
}

// Keys survive a change of caption. An ambiguous title is informational only;
// it cannot enter the hidden list, even when the user clicks its label.
fn merge(catalog: &mut MenuCatalog, additions: &[Entry]) {
    for entry in additions {
        if !entry.parent_key.is_empty()
            && !catalog.entries.iter().any(|e| e.key == entry.parent_key)
        {
            continue;
        }
        if let Some(previous) = catalog
            .entries
            .iter_mut()
            .find(|old| old.key == entry.key && (!entry.key.is_empty() || entry.label == old.label))
        {
            previous.label.clone_from(&entry.label);
            previous.submenu = entry.submenu;
            previous.parent_key.clone_from(&entry.parent_key);
            if let Some(icon) = &entry.icon
                && previous.icon.as_ref() != Some(icon)
            {
                previous.icon = Some(icon.clone());
            }
        } else {
            catalog.entries.push(entry.clone());
        }
    }
}

fn forget(catalog: &mut MenuCatalog, key: Option<&EntryKey>) {
    let Some(key) = key else {
        catalog.entries.clear();
        return;
    };
    if key.0.is_empty() {
        catalog.entries.retain(|e| !matches_key(e, key));
        return;
    }
    // Descendants may precede their parent in a catalog merged from other windows.
    let mut removed = HashSet::from([key.0.clone()]);
    loop {
        let before = removed.len();
        for entry in &catalog.entries {
            if !entry.key.is_empty() && removed.contains(&entry.parent_key) {
                removed.insert(entry.key.clone());
            }
        }
        if removed.len() == before {
            break;
        }
    }
    catalog
        .entries
        .retain(|e| !removed.contains(&e.key) && !removed.contains(&e.parent_key));
}

fn confirmed_bitmap(row: &MenuItem) -> Option<MenuBitmap> {
    match row.icon.as_ref() {
        Some(MenuIcon::Bitmap(bitmap)) if bitmap.valid() => Some(bitmap.clone()),
        _ => None,
    }
}

// Resolve a provider's deferred artwork after a confirmed row arrives. The
// choice is only used for this lookup and is never retained in the catalog.
fn resolve_icons(jobs: Vec<(EntryKey, MenuChoice, Arc<dyn MenuActions>)>, cx: &Context<Explorer>) {
    cx.spawn(async move |view, cx| {
        let resolved = cx
            .background_executor()
            .spawn(async move {
                jobs.into_iter()
                    .map(|(key, choice, actions)| {
                        let bitmap = actions.icon(choice).filter(MenuBitmap::valid);
                        (key, bitmap)
                    })
                    .collect::<Vec<_>>()
            })
            .await;
        let _ = view.update(cx, |view, cx| {
            let menu = &mut view.settings.context_menu;
            let mut additions = Vec::new();
            for (key, bitmap) in resolved {
                menu.pending_icons.remove(&key);
                let Some(bitmap) = bitmap else { continue };
                let Some(entry) = menu
                    .known
                    .entries
                    .iter_mut()
                    .find(|entry| matches_key(entry, &key))
                else {
                    continue;
                };
                if entry.icon.as_ref() != Some(&bitmap) {
                    entry.icon = Some(bitmap);
                    additions.push(entry.clone());
                }
            }
            if !additions.is_empty() {
                // A late icon from another window must not recreate a forgotten row.
                menu.edit(
                    move |latest| {
                        for entry in additions {
                            let key = entry_key(&entry);
                            if let Some(old) =
                                latest.entries.iter_mut().find(|e| matches_key(e, &key))
                                && is_submenu(old) == is_submenu(&entry)
                            {
                                old.icon = entry.icon;
                            }
                        }
                    },
                    cx,
                );
                if view.page == Some(InternalPage::ContextMenu) {
                    cx.notify();
                }
            }
        });
    })
    .detach();
}

fn is_submenu(entry: &Entry) -> bool {
    entry
        .submenu
        .unwrap_or_else(|| entry.key.starts_with("classic-menu:"))
}

impl ContextMenu {
    pub(crate) fn is_empty(&self) -> bool {
        self.known.entries.is_empty()
    }

    // A disk preview may predate the background resource lookup. Reuse
    // only previously confirmed artwork, never a choice or an action.
    pub(crate) fn restore_icons(&self, rows: &mut [MenuItem]) {
        for row in rows {
            if row.icon.is_none()
                && !row.visibility_key.is_empty()
                && let Some(entry) = self
                    .known
                    .entries
                    .iter()
                    .find(|e| e.key == row.visibility_key && is_submenu(e) == row.submenu)
            {
                row.icon = entry.icon.clone().map(MenuIcon::Bitmap);
            }
        }
    }

    pub(super) fn load(base: &shortcuts::Store) -> Self {
        let mut file = base.sibling::<MenuCatalog>("menu-commands.pb");
        let known = file.read(valid);
        Self {
            failed: known.is_err(),
            known: known.unwrap_or_default(),
            file: Some(file),
            ..Default::default()
        }
    }

    pub(crate) fn observe_children(
        &mut self,
        parent: &str,
        rows: &mut [MenuItem],
        actions: Option<&Arc<dyn MenuActions>>,
        cx: &Context<Explorer>,
    ) {
        // Scope preferences to the actual parent. Never persist a selection
        // token or let a child hide an unrelated top-level command.
        for row in rows.iter_mut() {
            if parent.is_empty() || row.settings_label.is_empty() || row.visibility_key.is_empty() {
                row.visibility_key.clear();
                continue;
            }
            row.visibility_key = format!("child:{}:{parent}{}", parent.len(), row.visibility_key);
        }
        if !parent.is_empty() && self.known.entries.iter().any(|e| e.key == parent) {
            self.restore_icons(rows);
            self.observe(
                parent,
                rows.iter().filter(|row| !row.visibility_key.is_empty()),
                actions,
                cx,
            );
        }
    }

    pub(crate) fn observe<'a>(
        &mut self,
        parent: &str,
        rows: impl Iterator<Item = &'a MenuItem>,
        actions: Option<&Arc<dyn MenuActions>>,
        cx: &Context<Explorer>,
    ) {
        let mut additions = Vec::new();
        let mut pending = Vec::new();
        for row in rows {
            if row.provisional || row.settings_label.is_empty() {
                continue;
            }
            let key = (
                row.visibility_key.clone(),
                row.visibility_key
                    .is_empty()
                    .then(|| row.settings_label.clone()),
            );
            let bitmap = confirmed_bitmap(row);
            let index = self
                .known
                .entries
                .iter()
                .position(|entry| matches_key(entry, &key));
            let needs_icon = matches!(row.icon.as_ref(), Some(MenuIcon::Deferred(_)))
                && index
                    .and_then(|index| self.known.entries[index].icon.as_ref())
                    .is_none();
            let changed = match index {
                Some(index) => {
                    let entry = &mut self.known.entries[index];
                    let label_changed = entry.label != row.settings_label;
                    let role_changed = entry.submenu != Some(row.submenu);
                    entry.submenu = Some(row.submenu);
                    if label_changed {
                        entry.label.clone_from(&row.settings_label);
                    }
                    let icon_changed = bitmap
                        .as_ref()
                        .is_some_and(|bitmap| entry.icon.as_ref() != Some(bitmap));
                    if icon_changed {
                        entry.icon = bitmap;
                    }
                    (label_changed || role_changed || icon_changed).then(|| entry.clone())
                }
                None => {
                    let entry = Entry {
                        key: row.visibility_key.clone(),
                        label: row.settings_label.clone(),
                        icon: bitmap,
                        submenu: Some(row.submenu),
                        parent_key: parent.into(),
                    };
                    self.known.entries.push(entry.clone());
                    Some(entry)
                }
            };
            if let Some(entry) = changed {
                additions.push(entry);
            }
            if needs_icon
                && let (Some(choice), Some(actions)) = (row.choice, actions)
                && self.pending_icons.insert(key.clone())
            {
                pending.push((key, choice, actions.clone()));
            }
        }
        if !additions.is_empty() {
            self.edit(move |latest| merge(latest, &additions), cx);
        }
        if !pending.is_empty() {
            resolve_icons(pending, cx);
        }
    }

    // Queue only new observations. An empty edit on page entry also picks up
    // other windows' commands, without doing any disk I/O while painting.
    fn edit(
        &mut self,
        change: impl FnOnce(&mut MenuCatalog) + Send + 'static,
        cx: &Context<Explorer>,
    ) {
        let Some(file) = &mut self.file else { return };
        let reply = file.edit(move |latest| {
            if !valid(latest) {
                return Err(ActionError::InvalidData);
            }
            change(latest);
            Ok(())
        });
        #[cfg(test)]
        file.flush();
        self.sync = Some(cx.spawn(async move |view, cx| {
            let result = match reply {
                Ok(rx) => rx.recv().await.unwrap_or(Err(ActionError::Interrupted)),
                Err(error) => Err(error),
            };
            let _ = view.update(cx, |view, cx| {
                let menu = &mut view.settings.context_menu;
                menu.failed = result.is_err();
                if let Ok(known) = result {
                    if known.entries.len() > menu.known.entries.len() {
                        menu.column_width.set(None);
                    }
                    menu.known = known;
                }
                if view.page == Some(InternalPage::ContextMenu) {
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn extensions(&self, locale: Locale) -> Vec<Extension<'_>> {
        let mut entries: Vec<_> = self
            .known
            .entries
            .iter()
            .map(|entry| {
                let label = entry
                    .label
                    .replace("{filename}", locale.text(text::SETTINGS_MENU_FILENAME))
                    .replace("{folder}", locale.text(text::SETTINGS_MENU_FOLDERNAME));
                Extension {
                    key: &entry.key,
                    label,
                    submenu: is_submenu(entry),
                    depth: 0,
                    entry,
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            natord::compare_ignore_case(&a.label, &b.label).then_with(|| a.key.cmp(b.key))
        });
        // Sort siblings together, then walk only branches reachable from a
        // current submenu. Old children of a command that became a leaf stay hidden.
        let mut children: HashMap<&str, Vec<_>> = HashMap::new();
        for row in entries.into_iter().rev() {
            children.entry(&row.entry.parent_key).or_default().push(row);
        }
        let mut stack = children.remove("").unwrap_or_default();
        let mut ordered = Vec::new();
        while let Some(row) = stack.pop() {
            if row.submenu
                && let Some(mut group) = children.remove(row.key)
            {
                for child in &mut group {
                    child.depth = row.depth + 1;
                }
                stack.extend(group);
            }
            ordered.push(row);
        }
        ordered
    }

    pub(crate) fn extension_icon(&self, extension: &Extension<'_>) -> RowIcon {
        let key = entry_key(extension.entry);
        if let Some(cached) = self.icons.borrow().get(&key)
            && cached.bitmap == extension.entry.icon
            && cached.submenu == extension.submenu
        {
            return cached.row.clone();
        }
        let row = RowIcon::extension(extension.entry.icon.as_ref(), extension.submenu);
        self.icons.borrow_mut().insert(
            key,
            CachedIcon {
                bitmap: extension.entry.icon.clone(),
                submenu: extension.submenu,
                row: row.clone(),
            },
        );
        row
    }

    pub(super) fn refresh(&mut self, cx: &Context<Explorer>) {
        self.column_width.set(None);
        self.edit(|_| {}, cx);
    }

    pub(crate) fn forget(&mut self, key: Option<EntryKey>, cx: &mut Context<Explorer>) {
        forget(&mut self.known, key.as_ref());
        self.icons.get_mut().clear();
        self.edit(move |latest| forget(latest, key.as_ref()), cx);
        cx.notify();
    }
}

impl Explorer {
    pub(crate) fn set_menu_visible(&mut self, key: &str, visible: bool, cx: &mut Context<Self>) {
        if key.is_empty() {
            return;
        }
        self.change_settings(
            |prefs| {
                let hidden = &mut prefs.hidden_menu_commands;
                match hidden.binary_search_by(|id| id.as_str().cmp(key)) {
                    Ok(index) if visible => {
                        hidden.remove(index);
                    }
                    Err(index) if !visible => hidden.insert(index, key.into()),
                    _ => {}
                }
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_artwork_requires_the_same_key_and_role_and_never_replaces_live_data() {
        let mut menu = ContextMenu::default();
        let bitmap = MenuBitmap {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        menu.known.entries.push(Entry {
            key: "tools".into(),
            label: "Tools".into(),
            icon: Some(bitmap.clone()),
            submenu: Some(true),
            ..Default::default()
        });
        let row = MenuItem {
            visibility_key: "tools".into(),
            label: "Tools".into(),
            submenu: true,
            ..Default::default()
        };
        let mut rows = [
            MenuItem {
                visibility_key: "another".into(),
                ..row.clone()
            },
            MenuItem {
                submenu: false,
                ..row.clone()
            },
            MenuItem {
                icon: Some(MenuIcon::Deferred(Default::default())),
                ..row.clone()
            },
            MenuItem {
                provisional: true,
                ..row
            },
        ];
        menu.restore_icons(&mut rows);
        assert!(rows[0].icon.is_none() && rows[1].icon.is_none());
        assert!(matches!(rows[2].icon, Some(MenuIcon::Deferred(_))));
        assert_eq!(rows[3].icon, Some(MenuIcon::Bitmap(bitmap)));
    }

    #[test]
    fn legacy_submenus_are_distinct_before_any_children_are_known() {
        let mut menu = ContextMenu::default();
        for key in ["classic:openas", "classic-menu:연결 프로그램"] {
            menu.known.entries.push(Entry {
                key: key.into(),
                label: "연결 프로그램".into(),
                ..Default::default()
            });
        }
        let rows = menu.extensions(Locale::english());
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.depth == 0));
        assert!(
            rows.iter()
                .find(|row| row.key == "classic-menu:연결 프로그램")
                .unwrap()
                .submenu
        );
        assert!(
            !rows
                .iter()
                .find(|row| row.key == "classic:openas")
                .unwrap()
                .submenu
        );
    }

    #[test]
    fn catalog_keeps_copied_icons_and_rejects_malformed_ones() {
        let mut catalog = MenuCatalog::default();
        merge(
            &mut catalog,
            &[Entry {
                key: "test:tool".into(),
                label: "Tool".into(),
                icon: None,
                ..Default::default()
            }],
        );
        assert!(valid(&catalog));
        merge(
            &mut catalog,
            &[Entry {
                key: "test:tool".into(),
                label: "Renamed".into(),
                icon: Some(MenuBitmap {
                    width: 1,
                    height: 1,
                    rgba: vec![1, 2, 3, 255],
                }),
                ..Default::default()
            }],
        );
        assert_eq!(catalog.entries[0].label, "Renamed");
        assert_eq!(
            catalog.entries[0].icon.as_ref().unwrap().rgba,
            [1, 2, 3, 255]
        );
        merge(
            &mut catalog,
            &[Entry {
                key: "test:tool".into(),
                label: "Renamed".into(),
                icon: None,
                ..Default::default()
            }],
        );
        assert!(catalog.entries[0].icon.is_some());
        assert!(valid(&catalog));
        catalog.entries[0].icon = Some(MenuBitmap {
            width: 2,
            height: 2,
            rgba: vec![0; 4],
        });
        assert!(!valid(&catalog));
    }
}
