//! Resolve gestures against the current listing. Virtual locations accept only
//! their own commands, so an unsupported shortcut cannot affect a backing file.
use super::{Explorer, FileAction};
use crate::{
    filesystem::{ClipboardText, location},
    listing::ListingSource,
    platform,
    search::Hit,
};
use drift_core::v1::{CopyPaths, event::Action};
use gpui_kit::{Context, Window};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListInput {
    Activate,
    Reveal,
    File(FileAction),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalAction {
    Visit,
    Reveal,
    Copy,
    CopyPath,
    Forget,
    Restore,
    OriginalPath,
    Purge,
}

impl LocalAction {
    fn input(self) -> ListInput {
        match self {
            Self::Visit | Self::Restore => ListInput::Activate,
            Self::Reveal => ListInput::Reveal,
            Self::Copy => ListInput::File(FileAction::Copy),
            Self::CopyPath | Self::OriginalPath => ListInput::File(FileAction::CopyPath),
            Self::Forget | Self::Purge => ListInput::File(FileAction::Delete),
        }
    }

    fn accepts(self, input: ListInput) -> bool {
        self.input() == input
            || (self == Self::Purge && input == ListInput::File(FileAction::DeletePermanently))
    }
}

impl ListingSource {
    pub(crate) fn local_actions(&self) -> Option<&'static [LocalAction]> {
        use LocalAction::*;
        match self {
            Self::History => Some(&[Visit, Reveal, Copy, CopyPath, Forget]),
            Self::Trash(_) => Some(&[Restore, OriginalPath, Purge]),
            Self::Analysis(_) => Some(&[]),
            Self::Collection { .. } | Self::Directory { .. } | Self::Search(_) => None,
        }
    }
}

impl crate::listing::Listing {
    pub(crate) fn result_hit(&self, ordinal: u64) -> Option<Hit> {
        if self.is_collection() {
            let row = self.rows.iter().find(|row| row.ordinal == ordinal)?;
            return Some(Hit {
                path: self.details.entries.get(ordinal as usize)?.path.clone(),
                directory: row.directory,
            });
        }
        self.search()?
            .hit(ordinal as usize)
            .map(|hit| hit.item.clone())
    }
}

impl Explorer {
    fn selected_visit(&self) -> Option<Hit> {
        let list = self.active();
        let ordinal = list.selection.single()?;
        let visit = list.details.entries.get(ordinal as usize)?;
        Some(Hit {
            path: visit.path.clone(),
            directory: true,
        })
    }

    // An explicit command from a button must never become the default action
    // of a different listing if navigation has already replaced the view.
    pub(crate) fn invoke_local(
        &mut self,
        action: LocalAction,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = self.active();
        if !list
            .source
            .local_actions()
            .is_some_and(|actions| actions.contains(&action))
        {
            return;
        }
        match action {
            LocalAction::Visit => {
                if let Some(hit) = self.selected_visit() {
                    self.open_recent_folder(hit.path, w, cx);
                }
            }
            LocalAction::Reveal => {
                if let Some(hit) = self.selected_visit() {
                    self.reveal_hit(hit, w, cx);
                }
            }
            LocalAction::Copy => self.run_file_selection(FileAction::Copy, w, cx),
            LocalAction::CopyPath => self.run_file_selection(FileAction::CopyPath, w, cx),
            LocalAction::Forget => self.remove_recents(cx),
            LocalAction::Restore => self.restore_selected(w, cx),
            LocalAction::Purge => self.purge_selected(w, cx),
            LocalAction::OriginalPath => {
                let paths: Vec<_> = list
                    .selected_details()
                    .map(|d| platform::encode(d.path.as_os_str()))
                    .collect();
                if !paths.is_empty() {
                    self.copy_text(ClipboardText::Paths(&CopyPaths { paths }), cx);
                }
            }
        }
    }

    pub(crate) fn invoke_selection(
        &mut self,
        input: ListInput,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = self.active();
        if let Some(actions) = list.source.local_actions() {
            if let Some(action) = actions.iter().copied().find(|a| a.accepts(input)) {
                self.invoke_local(action, w, cx);
            }
            return;
        }
        match input {
            ListInput::Activate if list.is_directory() => {
                if let Some(id) = list.selection.single()
                    && let Some(row) = list.rows.iter().find(|r| r.ordinal == id)
                    && let Some(folder) = self.current_path()
                {
                    if let Some(child) = row.resolve_location(&folder) {
                        self.dispatch(Action::Navigate(location(&child)), w, cx);
                    } else {
                        self.open_item(row.native_path(&folder), false, w, cx);
                    }
                }
            }
            ListInput::Activate | ListInput::Reveal => {
                let Some(hit) = list
                    .search()
                    .and_then(|search| search.single_hit())
                    .cloned()
                    .or_else(|| {
                        if list.is_collection() {
                            list.result_hit(list.selection.single()?)
                        } else {
                            None
                        }
                    })
                else {
                    return;
                };
                if input == ListInput::Reveal {
                    self.reveal_hit(hit, w, cx);
                } else {
                    self.open_item(hit.path, hit.directory, w, cx);
                }
            }
            ListInput::File(command) => self.run_file_selection(command, w, cx),
        }
    }
}
