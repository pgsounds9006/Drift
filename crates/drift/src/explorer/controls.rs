//! Application commands. Key presses and clickable hints converge here.
use super::{Explorer, FileAction, ListInput, files::Direction};
use crate::{
    filesystem::location,
    localization::{Locale, text},
};
use drift_core::{
    InternalPage,
    v1::{Empty, Location, OpenTerminal, control_binding::Command as Key, event::Action},
};
use gpui_kit::{Context, Window};

pub(crate) fn control_name(locale: Locale, command: Key) -> &'static str {
    locale.text(match command {
        Key::NewTab => text::TABS_NEW,
        Key::NewFolder => text::MENU_NEW_FOLDER,
        Key::Search => text::SEARCH_GLOBAL,
        Key::Recent => text::SETTINGS_HISTORY,
        Key::Undo => text::FILE_UNDO,
        Key::Redo => text::FILE_REDO,
        Key::CloseTab => text::TABS_CLOSE,
        Key::ActivateTab => text::SETTINGS_SWITCH_TABS,
        Key::OpenCustomLocation => text::SETTINGS_OPEN_LOCATION,
        Key::Terminal => text::TERMINAL_OPEN,
        Key::Settings => text::SETTINGS_OPEN_SHORTCUT,
        Key::Address => text::SETTINGS_EDIT_ADDRESS,
        Key::CompletePath => text::SETTINGS_COMPLETE_PATH,
        Key::Filter => text::SEARCH_FILTER,
        Key::RevealResult => text::SETTINGS_SEARCH_LOCATION,
        Key::SelectAll => text::SELECT_ALL,
        Key::ShowShortcuts => text::SETTINGS_SHOW_SHORTCUTS,
        Key::Back => text::KEYBOARD_BACK,
        Key::Forward => text::KEYBOARD_FORWARD,
        Key::Parent => text::SETTINGS_PARENT_FOLDER,
        Key::Refresh => text::MENU_REFRESH,
        _ => {
            return FileAction::for_command(command)
                .map_or("", |action| locale.text(action.binding().0));
        }
    })
}

impl Explorer {
    pub(crate) fn new_tab_target(&self) -> Option<Location> {
        self.tabs
            .active_tab()
            .and_then(|tab| tab.new_tab_location())
            .cloned()
            .or_else(|| {
                dirs::home_dir()
                    .or_else(|| std::env::current_dir().ok())
                    .map(|p| location(&p))
            })
    }

    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(place) = self.new_tab_target() {
            self.dispatch(Action::OpenTab(place), window, cx);
        }
    }

    pub(crate) fn terminal_target(&self) -> Option<OpenTerminal> {
        let tab = self.tabs.active_tab()?;
        if self.page.is_some() {
            return None;
        }
        let folder = tab.location()?.path_value()?.into_owned();
        crate::platform::terminal_folder(&folder).then_some(OpenTerminal {
            folder: Some(folder),
        })
    }

    pub(crate) fn invoke_control(
        &mut self,
        command: Key,
        position: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.menu.is_open() || self.gesture.selecting() || cx.has_active_drag() {
            return false;
        }
        let global = self.active().is_query_tab();
        match command {
            Key::ShowShortcuts => self.show_page(Some(InternalPage::Shortcuts), window, cx),
            Key::Back if self.page.is_some() => self.show_page(None, window, cx),
            Key::Recent => self.dispatch(Action::OpenRecent(Empty {}), window, cx),
            Key::Settings => self.show_page(Some(InternalPage::Settings), window, cx),
            Key::Address if self.page.is_some() || !global => self.edit_address(window, cx),
            Key::CompletePath => return self.complete_path(window, cx),
            _ if self.page.is_some() => return false,
            Key::Undo => self.replay(Direction::Undo, window, cx),
            Key::Redo => self.replay(Direction::Redo, window, cx),
            Key::Back | Key::Parent if self.active().analysis().is_some() => {
                self.analysis_up(window, cx)
            }
            Key::RevealResult
                if self.active().analysis().is_some() && self.focus.is_focused(window) =>
            {
                self.analysis_enter(true, window, cx)
            }
            Key::Back => self.dispatch(Action::Back(Empty {}), window, cx),
            Key::Forward => self.dispatch(Action::Forward(Empty {}), window, cx),
            Key::Refresh => self.dispatch(Action::Refresh(Empty {}), window, cx),
            Key::Parent if !global => {
                let Some(parent) = self
                    .current_path()
                    .as_deref()
                    .and_then(crate::platform::parent)
                else {
                    return false;
                };
                self.dispatch(Action::Navigate(location(&parent)), window, cx)
            }
            Key::Filter if self.active().is_collection() => self.focus_query(window, cx),
            Key::Filter | Key::Address if global || self.active().is_directory() => {
                self.focus_query(window, cx)
            }
            Key::RevealResult if global || self.active().is_collection() => {
                self.invoke_selection(ListInput::Reveal, window, cx)
            }
            Key::Search => self.dispatch(Action::OpenSearch(Empty {}), window, cx),
            Key::NewFolder if !global && self.page.is_none() => {
                let Some(folder) = self.current_path() else {
                    return false;
                };
                self.create_folder(&folder, window, cx)
            }
            Key::NewTab => self.new_tab(window, cx),
            Key::CloseTab => self.dispatch(Action::CloseTab(self.tabs.active_id()), window, cx),
            Key::OpenCustomLocation => {
                self.tree.hide_location_hints = false;
                let Some(item) = position
                    .and_then(|i| self.tree.numbered_locations().nth(i as usize))
                    .cloned()
                else {
                    return false;
                };
                if let Some(group) = item.group {
                    self.tree.clear_marks();
                    if group.collapsed {
                        self.update_group(item.id, |g| g.collapsed = false, cx);
                    }
                    self.tree.number_parent = item.id;
                    self.tree.reveal_shortcut(item.id, cx);
                } else if let Some(folder) = item.folder {
                    self.tree.number_parent = 0;
                    self.dispatch(Action::Navigate(folder.into()), window, cx);
                }
            }
            Key::ActivateTab => {
                let Some(tab) = position.and_then(|i| self.tabs.ordered().get(i as usize)) else {
                    return false;
                };
                self.dispatch(Action::ActivateTab(tab.id), window, cx)
            }
            Key::Terminal => {
                let Some(request) = self.terminal_target() else {
                    return false;
                };
                self.feedback
                    .watch_action((self.host.terminal)(request), window, cx);
            }
            Key::SelectAll if self.focus.is_focused(window) || self.active().trash().is_some() => {
                let view = self.tabs.active_mut();
                self.focus.focus(window, cx);
                view.reveal = None;
                let order = view.row_order();
                let hits = order.ordinals(0..order.len());
                let input = drift_core::v1::SelectionInput {
                    request_id: view.displayed.sequence(),
                    anchor: hits.first().copied(),
                    cursor: hits.last().copied(),
                    hits,
                    ..Default::default()
                };
                if let Some(next) = view.selection.preview(input) {
                    view.cancel_restore();
                    view.commit_selection(next);
                    self.request_selected_page(cx);
                }
                cx.notify();
            }
            _ => return false,
        }
        true
    }
}
