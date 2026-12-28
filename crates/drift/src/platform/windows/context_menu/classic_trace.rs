//! Test-only attribution of Classic rows. Never invoke a Shell command.
use super::*;
use windows::Win32::{Foundation::HMODULE, System::LibraryLoader::*};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IDataObject,
};

fn entry(context: &IContextMenu) -> windows::core::Result<String> {
    let address = context.vtable().InvokeCommand as usize;
    let mut module = HMODULE::default();
    let mut path = [0u16; 1024];
    // SAFETY: the interface holds its module alive while we look up the
    // owning image. FROM_ADDRESS does not interpret the address as text.
    let len = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address as *const u16),
            &mut module,
        )?;
        GetModuleFileNameW(Some(module), &mut path)
    };
    if len == 0 || len as usize >= path.len() {
        return Err(windows::core::Error::from_thread());
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    Ok(format!(
        "{}+{:x}",
        path.rsplit('\\').next().unwrap(),
        address - module.0 as usize
    ))
}

fn extension(req: &Query, clsid: GUID) -> windows::core::Result<IContextMenu> {
    // SAFETY: use a fresh local handler on this STA. The PIDL is freed
    // after Initialize, and selection data stays alive through that call.
    unsafe {
        let init: IShellExtInit = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER)?;
        if req.kind == MenuKind::Background {
            let item = crate::platform::items::shell_item(req.single_path().unwrap())?;
            let pidl = SHGetIDListFromObject(&item)?;
            let result = init.Initialize(Some(pidl), None, None);
            CoTaskMemFree(Some(pidl.cast()));
            result?;
        } else {
            let data: IDataObject = req.item_array()?.BindToHandler(None, &BHID_DataObject)?;
            init.Initialize(None, &data, None)?;
        }
        init.cast()
    }
}

fn sample(context: IContextMenu, first: u32, flags: u32) -> windows::core::Result<Rows> {
    // SAFETY: query only the private popup with a bounded command range.
    let menu = NativeMenu(unsafe { CreatePopupMenu()? });
    unsafe { context.QueryContextMenu(menu.0, 0, first, LAST, flags) }.ok()?;
    let mut result = Vec::new();
    let count = unsafe { GetMenuItemCount(Some(menu.0)) };
    if count < 0 {
        return Err(windows::core::Error::from_thread());
    }
    for i in 0..count as u32 {
        let info = item_info(menu.0, i).ok_or_else(windows::core::Error::from_thread)?;
        if info.fType.contains(MFT_SEPARATOR)
            || !info.hSubMenu.is_invalid()
            || !(first..=LAST).contains(&info.wID)
        {
            continue;
        }
        let label = label(menu.0, i, info.cch).ok_or_else(windows::core::Error::from_thread)?;
        let offset = info.wID - first;
        let key = verb(&context, offset + FIRST);
        let hint = Hint {
            label,
            icon: icons::menu_bitmap(&info),
            identity: (!key.is_empty()).then_some(Identity::Classic(key)),
            enabled: info.fState.0 & MFS_DISABLED.0 == 0,
            checked: info.fState.contains(MFS_CHECKED),
            ..Default::default()
        };
        result.push((offset, hint));
    }
    Ok(result)
}

// Local candidates only. Registration is not evidence of row ownership.
// Keep negative controls and failures visible on other installations.
const HANDLERS: [(&str, GUID); 4] = [
    (
        "locksmith",
        GUID::from_u128(0x84D68575_E186_46AD_B0CB_BAEB45EE29C0),
    ),
    (
        "rename",
        GUID::from_u128(0x0440049F_D1DC_4E46_B27B_98393D79486B),
    ),
    (
        "drive",
        GUID::from_u128(0xEE15C2BD_CECB_49F8_A113_CA1BFC528F5B),
    ),
    (
        "sync",
        GUID::from_u128(0xCB3D0F55_BC2C_4C1A_85ED_23ED75B5106B),
    ),
];

#[test]
#[ignore = "observes installed Windows Shell extensions on disposable samples"]
fn native_menu_trace() -> windows::core::Result<()> {
    let _sta = Apartment::new()?;
    // Alternative package registrations advertised in the merged menu.
    for id in [
        0xaaf1e27d_4976_49c2_8895_aafa743c0a7e,
        0x1861e28b_a1f0_4ef4_a1fe_4c8ca88e2174,
    ] {
        let clsid = GUID::from_u128(id);
        // SAFETY: query metadata only on this STA, with no execution request.
        let canonical = unsafe {
            CoCreateInstance::<_, IExplorerCommand>(
                &clsid,
                None,
                windows::Win32::System::Com::CLSCTX_LOCAL_SERVER,
            )
            .and_then(|command| command.GetCanonicalName())
        };
        println!(
            "package {clsid:?} canonical={:?}",
            canonical.map_err(|e| e.code())
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.txt");
    std::fs::write(&file, b"test").unwrap();
    let other = dir.path().join("second.txt");
    std::fs::write(&other, b"test").unwrap();
    use MenuKind::{Background, File, Folder, Selection};
    for (kind, paths) in [
        (File, vec![file.as_path()]),
        (Folder, vec![dir.path()]),
        (Background, vec![dir.path()]),
        (Selection, vec![file.as_path(), other.as_path()]),
        (Selection, vec![other.as_path(), file.as_path()]),
    ] {
        for flags in [CMF_NORMAL, CMF_EXTENDEDVERBS] {
            for first in [1, 4097] {
                let req = Query {
                    kind,
                    extended: flags == CMF_EXTENDEDVERBS,
                    items: paths
                        .iter()
                        .map(|path| {
                            (
                                path.to_path_buf(),
                                if kind == Selection { File } else { kind },
                            )
                        })
                        .collect(),
                };
                let shell = shell_context(HWND::default(), &req)?;
                println!("{kind:?} {first} flags={flags} {}", entry(&shell)?);
                let rows = sample(shell, first, flags)?;
                let verbs = rows
                    .iter()
                    .filter_map(|(_, h)| h.identity.as_ref())
                    .collect::<std::collections::HashSet<_>>();
                println!("distinct={}", verbs.len());
                for (offset, h) in &rows {
                    if h.identity.is_none() {
                        println!("merged {offset}");
                    }
                }
                compare_handlers(&req, first, flags, &rows)?;
                compare_restricted(&req, first, flags, &rows)?;
            }
        }
    }
    Ok(())
}

fn compare_handlers(
    req: &Query,
    first: u32,
    flags: u32,
    rows: &[(u32, Hint)],
) -> windows::core::Result<()> {
    for (name, clsid) in HANDLERS {
        let handler = match extension(req, clsid) {
            Ok(h) => h,
            Err(err) => {
                println!("{name} init {:?}", err.code());
                continue;
            }
        };
        let image = entry(&handler)?;
        // SAFETY: read the command GUID without invoking it.
        let canonical = handler
            .cast::<IExplorerCommand>()
            .and_then(|cmd| unsafe { cmd.GetCanonicalName() })
            .map_err(|e| e.code());
        match sample(handler, first, flags) {
            Ok(items) => {
                println!(
                    "{name} {image} canonical={canonical:?} entries={}",
                    items.len()
                );
                for (offset, h) in items {
                    let matches = rows
                        .iter()
                        .filter(|(_, old)| h.same_row(old))
                        .map(|(n, _)| *n)
                        .collect::<Vec<_>>();
                    println!(
                        "  {name} local={offset} matches={matches:?} verb={}",
                        h.identity.is_some()
                    );
                }
            }
            Err(e) => println!("{name} query {:?}", e.code()),
        }
    }
    Ok(())
}

fn restricted(req: &Query, clsid: GUID, first: u32, flags: u32) -> windows::core::Result<Rows> {
    let shell = Scope::Handler(clsid).context(HWND::default(), req)?;
    sample(shell, first, flags)
}

// Only an observation, never a command binding. Even a context restricted
// to an unregistered CLSID may contain built-in items on a folder background.
const CONTROL: GUID = GUID::from_u128(0x7cc014d9_13d9_4323_b630_64b5bec2e913);
type Rows = Vec<(u32, Hint)>;

fn compare_restricted(
    req: &Query,
    first: u32,
    flags: u32,
    merged: &[(u32, Hint)],
) -> windows::core::Result<()> {
    let baseline = restricted(req, CONTROL, first, flags)?;
    let mut probes = Vec::new();
    for (name, clsid) in HANDLERS {
        let rows = restricted(req, clsid, first, flags)?;
        probes.push((name, rows));
    }
    println!("control rows={}", baseline.len());
    for (offset, hint) in merged {
        if hint.identity.is_some() {
            continue;
        }
        let result = attribute(hint, merged, &baseline, &probes);
        println!("restricted merged={offset} provider={result:?}");
    }
    Ok(())
}

fn attribute(
    hint: &Hint,
    merged: &[(u32, Hint)],
    baseline: &[(u32, Hint)],
    probes: &[(&'static str, Rows)],
) -> Option<&'static str> {
    let count = |rows: &[(u32, Hint)]| {
        rows.iter()
            .filter(|(_, other)| hint.same_row(other))
            .count()
    };
    if hint.icon.is_none() || count(merged) != 1 || count(baseline) != 0 {
        return None;
    }
    let mut owner = None;
    for (name, rows) in probes {
        match count(rows) {
            0 => (),
            1 if owner.is_none() => owner = Some(*name),
            _ => return None,
        }
    }
    owner
}

#[test]
fn attribution_rejects_background_rows_and_ambiguous_matches() {
    let row = Hint {
        label: "Example".into(),
        enabled: true,
        icon: Some(Arc::new(icons::Artwork::Bitmap(MenuBitmap {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
        }))),
        ..Default::default()
    };
    let merged = vec![(81, row.clone())];
    let isolated = vec![(5, row.clone())];
    let probes = [("first", isolated.clone())];
    let duplicate = vec![(5, row.clone()), (6, row.clone())];
    assert_eq!(attribute(&row, &merged, &[], &probes), Some("first"));
    assert_eq!(attribute(&row, &merged, &isolated, &probes), None);
    assert_eq!(attribute(&row, &duplicate, &[], &probes), None);
    assert_eq!(attribute(&row, &merged, &[], &[("first", duplicate)]), None);
    assert_eq!(
        attribute(
            &row,
            &merged,
            &[],
            &[("first", isolated.clone()), ("second", isolated)]
        ),
        None
    );
    assert_eq!(attribute(&row, &merged, &[], &[]), None);
}
