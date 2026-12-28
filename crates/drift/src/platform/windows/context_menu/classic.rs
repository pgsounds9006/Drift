//! Classic Shell verbs and borrowed popup handles stay on their owning STA.
use super::*;
use windows::core::PWSTR;

const FIRST: u32 = 1;
const LAST: u32 = 0x7fff;

struct NativeMenu(HMENU);
impl Drop for NativeMenu {
    fn drop(&mut self) {
        // SAFETY: the popup, including all submenus, belongs to this thread.
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

fn context(path: &Path, kind: MenuKind, owner: HWND) -> windows::core::Result<IContextMenu> {
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the parsing name is terminated and all returned interfaces stay on this STA.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
        if kind != MenuKind::Background {
            return item.BindToHandler(None, &BHID_SFUIObject);
        }
        let folder: IShellFolder = item.BindToHandler(None, &BHID_SFObject)?;
        folder.CreateViewObject(owner).or_else(|_| {
            let view: IShellView = folder.CreateViewObject(owner)?;
            view.GetItemObject(SVGIO_BACKGROUND)
        })
    }
}

fn shell_context(owner: HWND, req: &Query) -> windows::core::Result<IContextMenu> {
    if let Some(path) = req.single_path() {
        context(path, req.kind, owner)
    } else {
        // SAFETY: the complete selection and its menu live on this worker's STA.
        unsafe { req.item_array()?.BindToHandler(None, &BHID_SFUIObject) }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Scope {
    Static,
    Handler(GUID),
}

impl Scope {
    // Never narrow a live popup in place or fall back to an unrestricted menu.
    fn context(self, owner: HWND, req: &Query) -> windows::core::Result<IContextMenu> {
        let shell = shell_context(owner, req)?;
        let init = shell.cast::<IDefaultFolderMenuInitialize>()?;
        // SAFETY: configure only this fresh context before QueryContextMenu.
        unsafe {
            let current = init.GetMenuRestrictions(DEFAULT_FOLDER_MENU_RESTRICTIONS(!0))?;
            if current.contains(DFMR_USE_SPECIFIED_HANDLERS) {
                return Err(windows::Win32::Foundation::E_FAIL.into());
            }
            let mask = current
                | match self {
                    Self::Static => DFMR_STATIC_VERBS_ONLY,
                    Self::Handler(id) => {
                        init.SetHandlerClsid(&id)?;
                        DFMR_USE_SPECIFIED_HANDLERS | DFMR_NO_STATIC_VERBS | DFMR_NO_RESOURCE_VERBS
                    }
                };
            init.SetMenuRestrictions(mask)?;
            if !init.GetMenuRestrictions(mask)?.contains(mask) {
                return Err(windows::Win32::Foundation::E_FAIL.into());
            }
        }
        Ok(shell)
    }
}

// GetMenuState packs a submenu's length into its flags. Keep type and state
// separate, and copy the borrowed bitmaps before releasing the parent menu.
pub(super) fn item_info(menu: HMENU, index: u32) -> Option<MENUITEMINFOW> {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE
            | MIIM_STATE
            | MIIM_SUBMENU
            | MIIM_ID
            | MIIM_STRING
            | MIIM_BITMAP
            | MIIM_CHECKMARKS,
        ..Default::default()
    };
    // SAFETY: the session owns the popup. A null text pointer requests its length.
    unsafe { GetMenuItemInfoW(menu, index, true, &mut info).ok()? };
    Some(info)
}

pub(super) fn label(menu: HMENU, position: u32, len: u32) -> Option<String> {
    if len == 0 {
        return Some(String::new());
    }
    let mut buf = vec![0u16; len as usize + 1];
    let mut text = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_STRING,
        dwTypeData: PWSTR(buf.as_mut_ptr()),
        cch: buf.len() as u32,
        ..Default::default()
    };
    // SAFETY: the buffer lives through the call, with room for the terminator.
    unsafe { GetMenuItemInfoW(menu, position, true, &mut text) }.ok()?;
    Some(caption(&String::from_utf16_lossy(
        &buf[..(text.cch as usize).min(buf.len())],
    )))
}

// Access keys belong to the native menu. Keep literal ampersands in file names.
pub(super) fn caption(raw: &str) -> String {
    let mut text = raw.split('\t').next().unwrap_or_default().trim();
    if let Some((head, key)) = text.rsplit_once("(&")
        && key.len() == 2
        && key.ends_with(')')
        && key.as_bytes()[0].is_ascii_alphanumeric()
    {
        text = head.trim_end();
    }
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            match chars.peek() {
                Some('&') => {
                    chars.next();
                }
                Some(next) if next.is_alphanumeric() => continue,
                _ => {}
            }
        }
        out.push(c)
    }
    out.replace(['\r', '\n'], " ")
}

fn verb(context: &IContextMenu, id: u32) -> String {
    if !(FIRST..=LAST).contains(&id) {
        return String::new();
    }
    let mut buf = [0u16; 256];
    // SAFETY: GCS_VERBW uses a UTF-16 character count despite the PSTR signature.
    let result = unsafe {
        context.GetCommandString(
            (id - FIRST) as usize,
            GCS_VERBW,
            None,
            PSTR(buf.as_mut_ptr().cast()),
            buf.len() as u32,
        )
    };
    if result.is_err() {
        return String::new();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).to_ascii_lowercase()
}
pub(super) struct Classic {
    context: IContextMenu,
    menu: NativeMenu,
    multiple: bool,
    // A restricted menu must account for every contributed item, including
    // entries the regular presentation would suppress.
    scoped_end: Option<u32>,
}
impl Classic {
    pub(super) fn new(owner: HWND, req: &Query, flags: u32) -> windows::core::Result<Self> {
        Self::query(shell_context(owner, req)?, req, flags, false)
    }

    pub(super) fn scoped(owner: HWND, req: &Query, scope: Scope) -> windows::core::Result<Self> {
        let flags = if req.extended {
            CMF_EXTENDEDVERBS
        } else {
            CMF_NORMAL
        };
        Self::query(scope.context(owner, req)?, req, flags, true)
    }

    fn query(
        context: IContextMenu,
        req: &Query,
        flags: u32,
        scoped: bool,
    ) -> windows::core::Result<Self> {
        // SAFETY: a new popup is used only as a private shell data source on this STA.
        let menu = NativeMenu(unsafe { CreatePopupMenu()? });
        let status = unsafe { context.QueryContextMenu(menu.0, 0, FIRST, LAST, flags) };
        status.ok()?;
        Ok(Self {
            context,
            menu,
            multiple: req.kind == MenuKind::Selection,
            scoped_end: scoped.then_some(FIRST + (status.0 as u32 & 0xffff)),
        })
    }

    pub(super) fn verb_id(&self, name: &str) -> Result<u32, ActionError> {
        let menu = self.menu.0;
        // SAFETY: this worker owns the private menu until invocation completes.
        let count = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
        for index in 0..count {
            let Some(item) = item_info(menu, index) else {
                continue;
            };
            if item.hSubMenu.is_invalid()
                && !item.fType.contains(MFT_SEPARATOR)
                && verb(&self.context, item.wID) == name
            {
                return (item.fState.0 & MFS_DISABLED.0 == 0)
                    .then_some(item.wID)
                    .ok_or(ActionError::Disabled);
            }
        }
        Err(ActionError::Unavailable)
    }

    #[cfg(test)]
    pub(super) fn ansi_verb(&self, id: u32) -> Option<Vec<u8>> {
        let mut buf = [0u8; 512];
        // SAFETY: only live leaf IDs collected from this context are sampled.
        unsafe {
            self.context.GetCommandString(
                (id - FIRST) as usize,
                GCS_VERBA,
                None,
                PSTR(buf.as_mut_ptr()),
                buf.len() as u32,
            )
        }
        .ok()?;
        let len = buf.iter().position(|c| *c == 0)?;
        (len > 0).then(|| buf[..len].to_ascii_lowercase())
    }

    pub(super) fn roots(&self) -> Collected {
        self.collect(self.menu.0)
    }

    fn collect(&self, menu: HMENU) -> Collected {
        let mut items = Collected::default();
        let mut ids = std::collections::HashSet::new();
        let mut separator = false;
        // SAFETY: only handles from this session's live menu tree are enumerated.
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        if count < 0 {
            items.failure = Some(ActionError::Unavailable);
        }
        for index in 0..count.max(0) as u32 {
            let Some(item) = item_info(menu, index) else {
                items.failure = Some(ActionError::Unavailable);
                continue;
            };
            if item.fType.contains(MFT_SEPARATOR) {
                separator = true;
                continue;
            }
            let id = item.wID;
            let child = item.hSubMenu;
            let Some(mut text) = label(menu, index, item.cch) else {
                items.failure = Some(ActionError::Unavailable);
                continue;
            };
            let is_submenu = !child.is_invalid();
            if !is_submenu
                && let Some(end) = self.scoped_end
                && (!(FIRST..end).contains(&id) || id > LAST || !ids.insert(id))
            {
                items.failure = Some(ActionError::InvalidData);
                continue;
            }
            if !is_submenu && !(FIRST..=LAST).contains(&id) {
                continue;
            }

            let mut identity = None;
            if menu == self.menu.0 && !is_submenu {
                let key = verb(&self.context, id);
                if self.scoped_end.is_none()
                    && (matches!(key.as_str(), "copy" | "cut" | "paste" | "delete")
                        || (!self.multiple
                            && matches!(key.as_str(), "properties" | "open" | "refresh")))
                {
                    continue;
                }
                if text.is_empty() {
                    text = key.clone();
                }
                if !key.is_empty() {
                    identity = Some(Identity::Classic(key))
                }
            }
            if text.is_empty() {
                if self.scoped_end.is_some() {
                    items.failure = Some(ActionError::InvalidData);
                }
                continue;
            }
            items.slots.push(Slot {
                hint: Hint {
                    label: text,
                    icon: icons::menu_bitmap(&item),
                    identity,
                    enabled: item.fState.0 & MFS_DISABLED.0 == 0,
                    checked: item.fState.contains(MFS_CHECKED),
                    separator,
                    after: false,
                    submenu: is_submenu,
                },
                action: Action::Classic {
                    menu,
                    index,
                    id,
                    child,
                },
            });
            separator = false;
        }
        items
    }

    pub(super) fn expand(&self, index: u32, child: HMENU) -> Collected {
        // Some handlers populate children only in response to WM_INITMENUPOPUP.
        let wp = WPARAM(child.0 as usize);
        let lp = LPARAM(index as isize);
        // SAFETY: the validated child handle and its position belong to this context's live popup.
        unsafe {
            if let Ok(v3) = self.context.cast::<IContextMenu3>() {
                let mut result = LRESULT(0);
                let _ = v3.HandleMenuMsg2(WM_INITMENUPOPUP, wp, lp, Some(&mut result));
            } else if let Ok(v2) = self.context.cast::<IContextMenu2>() {
                let _ = v2.HandleMenuMsg(WM_INITMENUPOPUP, wp, lp);
            }
        }

        self.collect(child)
    }

    pub(super) fn invoke(&self, owner: HWND, at: POINT, id: u32) -> windows::core::Result<()> {
        let offset = (id - FIRST) as usize;
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: SEE_MASK_UNICODE | SEE_MASK_NOASYNC | CMIC_MASK_PTINVOKE,
            hwnd: owner,
            lpVerb: PCSTR(offset as _),
            lpVerbW: PCWSTR(offset as _),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: at,
            ..Default::default()
        };
        // SAFETY: a relative numeric verb belongs to this exact, still-live context.
        unsafe { self.context.InvokeCommand((&raw const info).cast())? };
        // Render delayed clipboard data before the owning session is dropped.
        if let Some(owner) = clipboard_win::raw::get_owner() {
            // SAFETY: query the clipboard HWND without taking ownership. Only flush this STA.
            unsafe {
                if GetWindowThreadProcessId(HWND(owner.as_ptr()), None) == GetCurrentThreadId() {
                    OleFlushClipboard()?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::{HRESULT, implement, w};

    #[implement(IContextMenu)]
    struct Recorder {
        offset: u32,
        calls: Arc<Mutex<Vec<usize>>>,
    }

    #[allow(non_snake_case)]
    impl IContextMenu_Impl for Recorder_Impl {
        fn QueryContextMenu(&self, menu: HMENU, _: u32, first: u32, _: u32, _: u32) -> HRESULT {
            // SAFETY: the test creates a private popup and passes a valid string.
            unsafe {
                AppendMenuW(
                    menu,
                    MF_STRING,
                    (first + self.offset) as usize,
                    w!("Example"),
                )
            }
            .map_or_else(|e| e.code(), |_| HRESULT(self.offset as i32 + 1))
        }

        fn InvokeCommand(&self, info: *const CMINVOKECOMMANDINFO) -> windows::core::Result<()> {
            // SAFETY: Classic::invoke supplies this live numeric verb for the call.
            let offset = unsafe { (*info).lpVerb.0 as usize };
            self.calls.lock().unwrap().push(offset);
            Ok(())
        }

        fn GetCommandString(
            &self,
            _: usize,
            _: u32,
            _: *const u32,
            _: PSTR,
            _: u32,
        ) -> windows::core::Result<()> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }
    }

    #[test]
    fn only_the_verified_session_supplies_the_offset_and_a_late_state_change_cancels() {
        let _sta = Apartment::new().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let query = Query {
            kind: MenuKind::File,
            extended: false,
            items: vec![(r"C:\test.txt".into(), MenuKind::File)],
        };
        // SAFETY: borrow an existing valid owner. The mock shows no native UI.
        let place = Invocation {
            hwnd: unsafe { GetDesktopWindow() }.0 as isize,
            at: POINT::default(),
        };
        for (offset, disable) in [(73, false), (0, false), (42, true)] {
            let handler = Recorder {
                offset,
                calls: calls.clone(),
            };
            let classic = Classic::query(handler.into(), &query, CMF_NORMAL, true).unwrap();
            let menu = classic.menu.0;
            let session = Session::from_classic(classic);
            assert!(session.hints()[0].identity.is_none());
            if disable {
                // SAFETY: the session still owns the test menu and its only item.
                unsafe {
                    assert_ne!(EnableMenuItem(menu, 0, MF_BYPOSITION | MF_GRAYED).0, -1);
                }
            }
            let (tx, rx) = async_channel::bounded(1);
            session.execute(
                place,
                session::Target::Live(0),
                session::Dispatch::Ready(tx),
            );
            assert_eq!(
                rx.recv_blocking().unwrap().failure(),
                disable.then_some(ActionError::ExpiredChoice)
            );
        }
        assert_eq!(*calls.lock().unwrap(), [73, 0]);
        for id in [FIRST + 7, FIRST + 8] {
            let handler = Recorder {
                offset: 7,
                calls: calls.clone(),
            };
            let classic = Classic::query(handler.into(), &query, CMF_NORMAL, true).unwrap();
            // SAFETY: append either a duplicate or an unallocated ID to our own menu.
            unsafe { AppendMenuW(classic.menu.0, MF_STRING, id as usize, w!("Other")).unwrap() };
            assert_eq!(classic.roots().failure, Some(ActionError::InvalidData));
        }
    }

    #[test]
    #[ignore = "reads the native Windows folder menu without invoking commands"]
    fn native_quick_access_verb() {
        let _sta = Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let query =
            Query::from_items(&[crate::filesystem::item_target(dir.path(), true)], false).unwrap();
        let menu = Classic::new(HWND::default(), &query, CMF_ITEMMENU).unwrap();
        assert!(menu.verb_id("pintohome").is_ok());
    }

    #[test]
    fn submenu_length_never_changes_item_type_or_the_next_separator() {
        let _sta = Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let query =
            Query::from_items(&[crate::filesystem::item_target(dir.path(), true)], false).unwrap();
        let classic = Classic::new(HWND::default(), &query, CMF_ITEMMENU).unwrap();
        let long = "아주 긴 명령 이름 ".repeat(70);
        let wide: Vec<_> = long.encode_utf16().chain([0]).collect();
        // SAFETY: only this test owns the root. Appending transfers each child
        // to the root. DestroyMenu releases the entire tree on this STA.
        let menu = unsafe {
            let root = NativeMenu(CreatePopupMenu().unwrap());
            for n in [7, 8, 15, 16, 23, 24, 31, 32, 40] {
                let child = CreatePopupMenu().unwrap();
                AppendMenuW(root.0, MF_POPUP, child.0 as usize, w!("하위 메뉴")).unwrap();
                for i in 0..n {
                    AppendMenuW(child, MF_STRING, i + 1, w!("항목")).unwrap();
                }
            }
            AppendMenuW(root.0, MF_SEPARATOR, 0, None).unwrap();
            AppendMenuW(
                root.0,
                MF_STRING | MF_GRAYED | MF_CHECKED,
                1,
                PCWSTR(wide.as_ptr()),
            )
            .unwrap();
            root
        };
        let rows = classic.collect(menu.0).slots;
        assert_eq!(rows.len(), 10);
        assert!(
            rows[..9]
                .iter()
                .all(|row| row.hint.submenu && !row.hint.separator)
        );
        let last = &rows[9].hint;
        assert_eq!(last.label, long.trim_end());
        assert!(last.separator && last.checked && !last.enabled && !last.submenu);
    }
}

#[cfg(test)]
#[path = "classic_trace.rs"]
mod trace;
