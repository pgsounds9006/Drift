//! Project commands onto Drift's menu without ever running a native popup loop.
//! COM, native handles and offsets never leave this worker's apartment.
use std::{
    ffi::OsString,
    num::NonZeroUsize,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{Ole::OleFlushClipboard, Threading::GetCurrentThreadId},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{GUID, Interface, PCSTR, PCWSTR, PSTR},
};

use super::{ShellAction, action_result, run_shell};
use crate::{
    filesystem::OpenReply,
    localization::{Locale, text},
    menu::{MenuActions, MenuContent, Section},
};
use drift_core::v1::{
    ActionError, ActionResult, ItemKind, ItemTarget, MenuBitmap, MenuChoice, MenuItem, MenuKind,
    MenuPage, MenuRequest, MenuSymbol, menu_item,
};

mod cache;
mod classic;
mod icons;
mod packaged;
mod provider;
mod query;
mod session;
use super::sta;

use cache::{Cache, Source};
use classic::{Classic, caption};
use provider::Provider;
use query::Query;
use session::{Action, Commands, Hint, Identity, Session, Slot};
#[cfg(test)]
use sta::Apartment;

#[derive(Default)]
struct Collected {
    slots: Vec<Slot>,
    failure: Option<ActionError>,
}

// Only an enabled pin verb on this exact folder is eligible. Never invoke a
// toggle, unpin, translated label or default action as a fallback.
pub(super) fn pin_folder(path: &Path) -> Result<(), ActionError> {
    let query = Query::from_items(&[crate::filesystem::item_target(path, true)], false)?;
    let owner = HWND::default();
    let menu = Classic::new(owner, &query, CMF_ITEMMENU).map_err(|_| ActionError::Unavailable)?;
    let id = menu.verb_id("pintohome")?;
    menu.invoke(owner, POINT::default(), id)
        .map_err(|_| ActionError::Failed)
}

#[derive(Clone, Copy)]
struct Invocation {
    hwnd: isize,
    at: POINT,
}

impl Invocation {
    fn owner(self) -> HWND {
        HWND(self.hwnd as _)
    }
}

pub fn menu_provider(
    window: &gpui_kit::Window,
) -> impl Fn(MenuRequest, Locale) -> Result<MenuContent, ActionError> + use<> {
    let hwnd = super::presentation::handle(window).map(|handle| handle.0 as isize);
    provider(hwnd, Cache::system())
}

#[cfg(test)]
pub(crate) fn isolated_menu_provider()
-> impl Fn(MenuRequest, Locale) -> Result<MenuContent, ActionError> {
    provider(Some(0), Cache::new(None))
}

fn provider(
    hwnd: Option<isize>,
    cache: Arc<Cache>,
) -> impl Fn(MenuRequest, Locale) -> Result<MenuContent, ActionError> {
    let modern = Provider::packaged(cache.clone());
    let classic = Provider::classic(cache);
    move |request, locale| {
        let query = Arc::new(Query::from_request(&request)?);
        let kind = query.kind;
        let actions = Arc::new(Commands::new(
            request.request_id,
            query.single_path().map(Path::to_owned),
        ));
        let mut immediate = MenuPage::finished(actions.id, vec![], None);
        if kind == MenuKind::File {
            immediate
                .items
                .push(actions.local(locale.text(text::MENU_OPEN_WITH), ShellAction::OpenWith));
        }
        if kind != MenuKind::Selection {
            immediate
                .items
                .push(actions.local(locale.text(text::MENU_PROPERTIES), ShellAction::Properties));
        }
        let mut at = POINT::default();
        // SAFETY: at is writable for this call. Failure leaves the default position.
        let _ = unsafe { GetCursorPos(&mut at) };
        // Classic needs a common parent. Cross-folder clipboard commands
        // are already in the immediate group and use the same item port.
        let key = cache::Category::new(&query, locale);
        let sections = std::iter::once(&modern)
            .chain((!query.spans_folders()).then_some(&classic))
            .map(|provider| {
                provider.load(
                    hwnd.map(|hwnd| Invocation { hwnd, at }),
                    query.clone(),
                    &key,
                    &actions,
                )
            })
            .collect();
        Ok(MenuContent {
            immediate,
            sections,
            actions,
        })
    }
}
