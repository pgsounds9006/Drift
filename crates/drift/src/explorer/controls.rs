//! Application commands. Key presses and clickable hints converge here.
use super::*;
use drift_core::v1::{OpenTerminal, control_binding::Command as Key};

pub(crate) fn control_name(locale: Locale, command: Key) -> &'static str {
    locale.text(match command {
        Key::NewTab => text::TABS_NEW,
        Key::Search => text::SEARCH_GLOBAL,
        Key::Recent => text::SETTINGS_HISTORY,
        Key::CloseTab => text::TABS_CLOSE,
        Key::ActivateTab => text::SETTINGS_SWITCH_TABS,
        Key::Terminal => text::TERMINAL_OPEN,
        Key::Settings => text::SETTINGS_OPEN_SHORTCUT,
        Key::Address => text::SETTINGS_EDIT_ADDRESS,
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
    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(Action::OpenTab(location(&self.path())), window, cx);
    }

    pub(crate) fn terminal_target(&self) -> Option<OpenTerminal> {
        let tab = self.session.active_tab()?;
        if self.page.is_some() || tab.is_virtual() {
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
        tab_index: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.menu_session.is_some() || self.area.is_some() || cx.has_active_drag() {
            return false;
        }
        let global = self.active().search.is_some();
        match command {
            Key::ShowShortcuts => self.show_page(Some(InternalUri::Shortcuts), window, cx),
            Key::Back if self.page.is_some() => self.show_page(None, window, cx),
            Key::Recent => self.dispatch(Action::OpenRecent(Empty {}), window, cx),
            Key::Settings => self.show_page(Some(InternalUri::Settings), window, cx),
            Key::Address if self.page.is_some() || !global => self.edit_address(window, cx),
            _ if self.page.is_some() => return false,
            Key::Back => self.dispatch(Action::Back(Empty {}), window, cx),
            Key::Forward => self.dispatch(Action::Forward(Empty {}), window, cx),
            Key::Refresh => self.dispatch(Action::Refresh(Empty {}), window, cx),
            Key::Parent if !global => {
                let Some(parent) = crate::platform::parent(&self.path()) else {
                    return false;
                };
                self.dispatch(Action::Navigate(location(&parent)), window, cx)
            }
            Key::Filter | Key::Address => self.focus_query(window, cx),
            Key::RevealResult if global => self.open_result(true, window, cx),
            Key::Search => self.dispatch(Action::OpenSearch(Empty {}), window, cx),
            Key::NewTab => self.new_tab(window, cx),
            Key::CloseTab => {
                self.dispatch(Action::CloseTab(self.session.active_tab_id), window, cx)
            }
            Key::ActivateTab => {
                let Some(tab) = tab_index.and_then(|i| self.session.tabs.get(i as usize)) else {
                    return false;
                };
                self.dispatch(Action::ActivateTab(tab.id), window, cx)
            }
            Key::Terminal => {
                let Some(request) = self.terminal_target() else {
                    return false;
                };
                self.watch_action((self.host.terminal)(request), window, cx);
            }
            Key::SelectAll if !global && self.focus.is_focused(window) => {
                let view = self.listings.get_mut(&self.session.active_tab_id).unwrap();
                view.reveal = None;
                let input = drift_core::v1::SelectionInput {
                    request_id: view.displayed_request,
                    hits: view.rows.iter().map(|row| row.ordinal).collect(),
                    anchor: view.rows.first().map(|row| row.ordinal),
                    cursor: view.rows.last().map(|row| row.ordinal),
                    ..Default::default()
                };
                if let Some(next) = view.selection.preview(input) {
                    view.cancel_restore();
                    view.commit_selection(next);
                }
                cx.notify();
            }
            _ => return false,
        }
        true
    }
}
