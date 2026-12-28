//! Windows 11 packaged Explorer commands. Discover the declared item types
//! and handlers rather than guessing an executable or synthesizing arguments.
use super::{Action, ActionError, Hint, Identity, MenuKind, Query, Slot};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::*,
    },
    core::GUID,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetPackagePathByFullName;

fn manifest(name: &str) -> Option<Entries> {
    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INSTALL_PACKAGE_NOT_FOUND, ERROR_NOT_FOUND,
        ERROR_PATH_NOT_FOUND,
    };
    let full: Vec<_> = name.encode_utf16().chain([0]).collect();
    let mut path = vec![0u16; 32768];
    let mut count = path.len() as u32;
    // SAFETY: both buffers are live for the call. The count includes the terminator.
    match unsafe { GetPackagePathByFullName(full.as_ptr(), &mut count, path.as_mut_ptr()) } {
        0 if count >= 2 => {}
        // The registry retains past versions after the package is removed.
        ERROR_NOT_FOUND
        | ERROR_INSTALL_PACKAGE_NOT_FOUND
        | ERROR_FILE_NOT_FOUND
        | ERROR_PATH_NOT_FOUND => return Some(Arc::default()),
        _ => return None,
    }
    let dir = PathBuf::from(OsString::from_wide(&path[..count as usize - 1]));
    match std::fs::read_to_string(dir.join("AppxManifest.xml")) {
        Ok(xml) => registrations(&xml),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && !dir.try_exists().unwrap_or(true) =>
        {
            Some(Arc::default())
        }
        Err(_) => None,
    }
}

fn registrations(xml: &str) -> Option<Entries> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let mut result = Vec::new();
    for ty in doc.descendants().filter(|node| {
        node.has_tag_name("ItemType")
            && node
                .parent()
                .is_some_and(|p| p.has_tag_name("FileExplorerContextMenus"))
    }) {
        let Some(item) = ty.attribute("Type") else {
            continue;
        };
        for verb in ty.children().filter(|n| n.has_tag_name("Verb")) {
            if let Some(id) = verb
                .attribute("Clsid")
                .and_then(|s| GUID::try_from(s.trim_matches(['{', '}'])).ok())
            {
                result.push((item.to_owned(), id));
            }
        }
    }
    Some(result.into())
}

fn applies(item: &str, kind: MenuKind, extension: Option<&str>) -> bool {
    match kind {
        MenuKind::Unspecified | MenuKind::Selection => false,
        MenuKind::Background => item.eq_ignore_ascii_case(r"Directory\Background"),
        MenuKind::Folder => item.eq_ignore_ascii_case("Directory"),
        MenuKind::File => {
            item == "*"
                || extension.is_some_and(|ext| {
                    item.strip_prefix('.')
                        .is_some_and(|suffix| ext.eq_ignore_ascii_case(suffix))
                })
        }
    }
}

// The package full name includes its version. Re-enumerate names each time,
// and only read the manifest for a new or upgraded package. Worker threads only.
#[derive(Default)]
pub(super) struct Catalog(Mutex<HashMap<String, Registration>>);

#[derive(Default)]
pub(super) struct Handlers {
    pub ids: Vec<GUID>,
    pub incomplete: bool,
}

type Entries = Arc<[(String, GUID)]>;
enum Registration {
    Ready(Entries),
    Failed(Instant),
}
const RETRY: Duration = Duration::from_secs(30);

impl Catalog {
    fn registrations(
        &self,
        name: &str,
        now: Instant,
        read: impl FnOnce(&str) -> Option<Entries>,
    ) -> Option<Entries> {
        match self.0.lock().unwrap().get(name) {
            Some(Registration::Ready(entries)) => return Some(entries.clone()),
            Some(Registration::Failed(at)) if now.duration_since(*at) < RETRY => {
                return None;
            }
            _ => {}
        }
        // Never serialize the other queries behind manifest I/O.
        let parsed = read(name);
        let mut cache = self.0.lock().unwrap();
        if let Some(Registration::Ready(entries)) = cache.get(name) {
            return Some(entries.clone());
        }
        let entry = parsed
            .clone()
            .map_or(Registration::Failed(now), Registration::Ready);
        cache.insert(name.into(), entry);
        parsed
    }

    pub(super) fn handlers(&self, request: &Query) -> Result<Handlers, ActionError> {
        self.lookup(request, None)
    }

    pub(super) fn selected(&self, id: GUID, request: &Arc<Query>) -> Result<Slot, ActionError> {
        // Never activate a class solely on the strength of a persisted GUID.
        if !self.lookup(request, Some(id))?.ids.contains(&id) {
            return Err(ActionError::ExpiredChoice);
        }
        load_for(id, request, Purpose::Verify)?.ok_or(ActionError::ExpiredChoice)
    }

    fn lookup(&self, request: &Query, wanted: Option<GUID>) -> Result<Handlers, ActionError> {
        let packages = windows_registry::CLASSES_ROOT
            .open(r"PackagedCom\Package")
            .map_err(|_| ActionError::Unavailable)?;
        let keys = packages.keys().map_err(|_| ActionError::Unavailable)?;
        // Skip metadata keys such as MaxInstallOrder.
        let mut names: Vec<_> = keys.filter(|name| name.contains('_')).collect();
        let types: HashSet<_> = request
            .items
            .iter()
            .map(|(path, kind)| (*kind, path.extension().and_then(|e| e.to_str())))
            .collect();
        let mut seen = HashSet::new();
        let mut handlers = Handlers::default();
        {
            let installed: HashSet<_> = names.iter().collect();
            let mut cache = self.0.lock().unwrap();
            cache.retain(|name, _| installed.contains(name));
            if wanted.is_some() {
                // Prefer already known registrations before doing unrelated disk I/O.
                names.sort_by_key(|name| !matches!(cache.get(name), Some(Registration::Ready(_))));
            }
        }
        let now = Instant::now();
        for name in names {
            let Some(entries) = self.registrations(&name, now, manifest) else {
                handlers.incomplete = true;
                continue;
            };
            for (_, id) in entries.iter() {
                if wanted.is_some_and(|key| key != *id) {
                    continue;
                }
                let matches = types.iter().all(|(kind, ext)| {
                    entries
                        .iter()
                        .any(|(item, other)| id == other && applies(item, *kind, *ext))
                });
                if matches && seen.insert(*id) {
                    handlers.ids.push(*id);
                    if wanted.is_some() {
                        return Ok(handlers);
                    }
                }
            }
        }
        Ok(handlers)
    }
}

// A query may have many registered handlers. Reuse its selection on each
// worker, without keeping it alive after the last command is released.
#[derive(Default)]
struct Selection {
    query: std::sync::Weak<Query>,
    items: std::rc::Weak<IShellItemArray>,
}
thread_local! {
    static SELECTION: RefCell<Selection> = RefCell::default();
}

fn selection(query: &Arc<Query>) -> windows::core::Result<Rc<IShellItemArray>> {
    let key = Arc::downgrade(query);
    if let Some(items) =
        SELECTION.with_borrow(|s| s.query.ptr_eq(&key).then(|| s.items.upgrade()).flatten())
    {
        return Ok(items);
    }
    let items = Rc::new(query.item_array()?);
    SELECTION.replace(Selection {
        query: key,
        items: Rc::downgrade(&items),
    });
    Ok(items)
}

pub(super) fn load(id: GUID, query: &Arc<Query>) -> Result<Option<Slot>, ActionError> {
    load_for(id, query, Purpose::Display)
}

enum Purpose {
    Display,
    Verify,
}

fn load_for(id: GUID, query: &Arc<Query>, purpose: Purpose) -> Result<Option<Slot>, ActionError> {
    let items = selection(query).map_err(|_| ActionError::Unavailable)?;
    // SAFETY: the handler, its selection, and every command stay on this STA.
    let command: IExplorerCommand = unsafe { CoCreateInstance(&id, None, CLSCTX_LOCAL_SERVER) }
        .map_err(|_| ActionError::Unavailable)?;
    let flags = flags(&command);
    Command::slot(
        command,
        &items,
        Some(Identity::Packaged(id)),
        flags,
        purpose,
    )
}

fn flags(command: &IExplorerCommand) -> u32 {
    // SAFETY: the caller owns a live interface in this apartment.
    unsafe { command.GetFlags() }.unwrap_or_default()
}

pub(super) struct Command {
    command: IExplorerCommand,
    items: Rc<IShellItemArray>,
}

impl Command {
    fn slot(
        command: IExplorerCommand,
        items: &Rc<IShellItemArray>,
        identity: Option<Identity>,
        flags: u32,
        purpose: Purpose,
    ) -> Result<Option<Slot>, ActionError> {
        if flags & ECF_ISSEPARATOR.0 as u32 != 0 {
            return Ok(None);
        }
        // SAFETY: the handler allocates the title with the COM task allocator.
        unsafe {
            let state = command
                .GetState(items.as_ref(), true)
                .map_err(|_| ActionError::Unavailable)?;
            if state & ECS_HIDDEN.0 as u32 != 0 {
                return Ok(None);
            }
            let title = command
                .GetTitle(items.as_ref())
                .map_err(|_| ActionError::Unavailable)?;
            if title.is_null() {
                return Err(ActionError::InvalidData);
            }
            let text = title.to_string();
            CoTaskMemFree(Some(title.0.cast()));
            let label = super::caption(&text.map_err(|_| ActionError::InvalidData)?);
            if label.is_empty() {
                return Ok(None);
            }
            Ok(Some(Slot {
                hint: Hint {
                    label,
                    icon: match purpose {
                        Purpose::Display => super::icons::command_icon(&command, items),
                        Purpose::Verify => None,
                    },
                    identity,
                    enabled: state & ECS_DISABLED.0 as u32 == 0,
                    checked: state & ECS_CHECKED.0 as u32 != 0,
                    after: flags & ECF_SEPARATORAFTER.0 as u32 != 0,
                    separator: flags & ECF_SEPARATORBEFORE.0 as u32 != 0,
                    submenu: flags & ECF_HASSUBCOMMANDS.0 as u32 != 0,
                },
                action: Action::Packaged(Self {
                    command,
                    items: items.clone(),
                }),
            }))
        }
    }

    pub(super) fn children(&self) -> super::Collected {
        let mut result = super::Collected::default();
        // SAFETY: this enumeration and all returned interfaces stay on the parent STA.
        let Ok(enumerator) = (unsafe { self.command.EnumSubCommands() }) else {
            result.failure = Some(ActionError::Unavailable);
            return result;
        };
        let mut separator = false;
        loop {
            let mut next = [None];
            // SAFETY: one initialized slot; Next may return S_FALSE and no item.
            if unsafe { enumerator.Next(&mut next, None) }.is_err() {
                result.failure = Some(ActionError::Unavailable);
                break;
            }
            let Some(command) = next[0].take() else { break };
            let flags = flags(&command);
            if flags & ECF_ISSEPARATOR.0 as u32 != 0 {
                separator = true;
                continue;
            }
            match Self::slot(command, &self.items, None, flags, Purpose::Display) {
                Ok(Some(mut slot)) => {
                    slot.hint.separator |= separator;
                    separator = false;
                    result.slots.push(slot);
                }
                Ok(None) => {}
                Err(error) => result.failure = Some(error),
            }
        }
        result
    }

    pub(super) fn verify(&self, checked: bool) -> Result<(), ActionError> {
        // SAFETY: recheck the original selection and handler on their owning STA.
        let state = unsafe { self.command.GetState(self.items.as_ref(), true) }
            .map_err(|_| ActionError::Unavailable)?;
        if state & (ECS_HIDDEN.0 | ECS_DISABLED.0) as u32 != 0
            || (state & ECS_CHECKED.0 as u32 != 0) != checked
        {
            return Err(ActionError::ExpiredChoice);
        }
        Ok(())
    }

    pub(super) fn invoke(&self) -> windows::core::Result<()> {
        // SAFETY: the verified command and original selection are still on this STA.
        unsafe { self.command.Invoke(self.items.as_ref(), None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_manifest_retries_without_poisoning_new_versions() {
        let catalog = Catalog::default();
        let now = Instant::now();
        catalog.registrations("v1", now, |_| None);
        catalog.registrations("v1", now, |_| panic!("retried before deadline"));
        let xml = r#"<FileExplorerContextMenus><ItemType Type="*"><Verb Clsid="11111111-2222-3333-4444-555555555555"/></ItemType></FileExplorerContextMenus>"#;
        assert_eq!(
            catalog
                .registrations("v2", now, |_| registrations(xml))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            catalog
                .registrations("v1", now + RETRY, |_| registrations(xml))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn registrations_respect_explorer_item_types() {
        let xml = r#"<Package xmlns:m="urn:example">
            <m:FileExplorerContextMenus>
            <m:ItemType Type="Directory\Background"><m:Verb Clsid="11111111-2222-3333-4444-555555555555"/></m:ItemType>
            <m:ItemType Type=".Txt"><m:Verb Clsid="11111111-2222-3333-4444-555555555556"/></m:ItemType>
            <m:ItemType Type="*"><m:Verb Clsid="invalid"/></m:ItemType>
            </m:FileExplorerContextMenus>
            </Package>"#;
        let list = registrations(xml).unwrap();
        assert_eq!(list.len(), 2);
        assert!(applies(&list[0].0, MenuKind::Background, None));
        assert!(!applies(&list[0].0, MenuKind::Folder, None));
        assert!(applies(&list[1].0, MenuKind::File, Some("TXT")));
        assert!(!applies(&list[1].0, MenuKind::File, Some("png")));
    }
}
