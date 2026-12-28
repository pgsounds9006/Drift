use super::*;
use std::{fs, mem::ManuallyDrop, os::windows::ffi::OsStrExt};
use windows::{
    Win32::{
        Foundation::{DV_E_FORMATETC, E_NOTIMPL, E_OUTOFMEMORY},
        System::{
            Com::{
                IAdviseSink, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGM_CREATE,
                STGM_READWRITE, STGM_SHARE_EXCLUSIVE, STGMEDIUM, STGMEDIUM_0, StructuredStorage::*,
                TYMED_ISTORAGE, TYMED_ISTREAM,
            },
            Memory::{GMEM_FIXED, GlobalAlloc},
        },
        UI::Shell::{
            CFSTR_FILECONTENTS, FILEDESCRIPTORW, SHCreateMemStream, SHCreateStdEnumFmtEtc,
        },
    },
    core::{BOOL, HRESULT, PCWSTR, w},
};

#[test]
fn existing_files_keep_their_native_paths_in_order() {
    let _sta = super::super::sta::Apartment::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let paths = [dir.path().join("저장된 메일.msg"), dir.path().join("a.txt")];
    for path in &paths {
        fs::write(path, b"file").unwrap();
    }
    let items = items::item_array(paths.iter().map(PathBuf::as_path)).unwrap();
    let data: IDataObject = unsafe {
        items
            .BindToHandler(None, &windows::Win32::UI::Shell::BHID_DataObject)
            .unwrap()
    };
    let files = offered_files(&data).unwrap();
    let keys = |paths: &[PathBuf]| {
        paths
            .iter()
            .map(|p| super::super::path_key(p))
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(files.paths()), keys(&paths));
}

#[test]
fn only_the_first_destination_can_claim_a_live_offer() {
    let incoming = Incoming::default();
    let request = ImportDrop {
        destination: Some(super::super::encode(r"C:\drop".as_ref())),
    };
    assert!(incoming.accept(&request).is_err());
    assert_eq!(incoming.submit(|| {}, |_| panic!()), DROPEFFECT_NONE);
    let mut reply = None;
    let effect = incoming.submit(
        || {
            reply = Some(incoming.accept(&request).unwrap());
            assert!(incoming.accept(&request).is_err());
        },
        |folder| {
            assert_eq!(folder, Path::new(r"C:\drop"));
            assert!(incoming.accept(&request).is_err());
            Ok(DROPEFFECT_NONE)
        },
    );
    assert_eq!(effect, DROPEFFECT_NONE);
    assert_eq!(
        reply.unwrap().result.try_recv().unwrap().result,
        Some(ActionResult::cancelled())
    );
    assert!(incoming.accept(&request).is_err());
}

const NAMES: [&str; 2] = ["테스트 메일.msg", "attachment.eml"];
const BODY: &[u8] = b"mail contents";
const ATTACHMENT: &[u8] = b"Subject: Test\r\n\r\nattachment";

#[implement(IDataObject)]
struct Messages {
    descriptor: u16,
    contents: u16,
    reads: Rc<Cell<usize>>,
}

#[allow(non_snake_case)]
impl IDataObject_Impl for Messages_Impl {
    fn QueryGetData(&self, request: *const FORMATETC) -> HRESULT {
        let request = unsafe { &*request };
        if request.cfFormat == self.descriptor || request.cfFormat == self.contents {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetData(&self, request: *const FORMATETC) -> Result<STGMEDIUM> {
        let request = unsafe { &*request };
        if request.cfFormat == self.descriptor {
            // FILEGROUPDESCRIPTORW is a count followed by packed records.
            unsafe {
                let mem = GlobalAlloc(GMEM_FIXED, 4 + NAMES.len() * size_of::<FILEDESCRIPTORW>())?;
                mem.0.cast::<u32>().write(NAMES.len() as u32);
                let records = mem.0.byte_add(4).cast::<FILEDESCRIPTORW>();
                for (index, name) in NAMES.iter().enumerate() {
                    let mut filename = [0; 260];
                    for (unit, ch) in filename.iter_mut().zip(name.encode_utf16()) {
                        *unit = ch;
                    }
                    records.add(index).write(FILEDESCRIPTORW {
                        cFileName: filename,
                        ..Default::default()
                    });
                }
                return Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: mem },
                    ..Default::default()
                });
            }
        }
        if request.cfFormat != self.contents {
            return Err(DV_E_FORMATETC.into());
        }
        self.reads.set(self.reads.get() + 1);
        unsafe {
            match request.lindex {
                0 if request.tymed & TYMED_ISTORAGE.0 as u32 != 0 => {
                    let bytes = CreateILockBytesOnHGlobal(None, true)?;
                    let mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
                    let storage = StgCreateDocfileOnILockBytes(&bytes, mode, 0)?;
                    let stream = storage.CreateStream(w!("Body"), mode, 0, 0)?;
                    stream
                        .Write(BODY.as_ptr().cast(), BODY.len() as u32, None)
                        .ok()?;
                    drop(stream);
                    storage.Commit(0)?;
                    Ok(STGMEDIUM {
                        tymed: TYMED_ISTORAGE.0 as u32,
                        u: STGMEDIUM_0 {
                            pstg: ManuallyDrop::new(Some(storage)),
                        },
                        ..Default::default()
                    })
                }
                1 if request.tymed & TYMED_ISTREAM.0 as u32 != 0 => {
                    let stream = SHCreateMemStream(Some(ATTACHMENT)).ok_or(E_OUTOFMEMORY)?;
                    Ok(STGMEDIUM {
                        tymed: TYMED_ISTREAM.0 as u32,
                        u: STGMEDIUM_0 {
                            pstm: ManuallyDrop::new(Some(stream)),
                        },
                        ..Default::default()
                    })
                }
                _ => Err(DV_E_FORMATETC.into()),
            }
        }
    }

    fn EnumFormatEtc(&self, _: u32) -> Result<IEnumFORMATETC> {
        unsafe {
            SHCreateStdEnumFmtEtc(&[
                format(self.descriptor),
                FORMATETC {
                    tymed: (TYMED_ISTREAM.0 | TYMED_ISTORAGE.0) as u32,
                    lindex: 0,
                    ..format(self.contents)
                },
            ])
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }
    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }
    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

// GPUI's test window has no HWND. Give its event bridge a message-only
// window so the real OLE callbacks can translate physical coordinates.
pub(crate) fn drop_messages(
    mut window: AsyncWindowContext,
    view: &gpui_kit::Entity<crate::explorer::Explorer>,
    position: Point<Pixels>,
    folder: &Path,
) {
    use windows::Win32::{
        Graphics::Gdi::ClientToScreen,
        System::Ole::DROPEFFECT_MOVE,
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
    };
    let incoming = Incoming::default();
    let receiver = incoming.clone();
    let scale = window
        .update(|window, cx| {
            view.update(cx, |view, _| {
                view.host.transfer = Box::new(move |request| {
                    let crate::filesystem::Transfer::ImportDrop(request) = request else {
                        panic!("expected a pathless drop");
                    };
                    receiver.accept(&request)
                });
            });
            window.scale_factor()
        })
        .unwrap();
    // Exercise the native source and filesystem target without a physical
    // mouse, the user's clipboard, or an Outlook account.
    unsafe {
        let _sta = super::super::sta::Apartment::new().unwrap();
        let hwnd = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Drift"),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .unwrap();
        let mut pt = POINT {
            x: (f32::from(position.x) * scale).round() as i32,
            y: (f32::from(position.y) * scale).round() as i32,
        };
        assert!(ClientToScreen(hwnd, &mut pt).as_bool());
        let pt = POINTL { x: pt.x, y: pt.y };
        let target: IDropTarget = Target {
            hwnd,
            window,
            incoming,
            active: Cell::default(),
            helper: OnceCell::from(None),
        }
        .into();
        let reads = Rc::new(Cell::new(0));
        let data: IDataObject = Messages {
            descriptor: RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) as u16,
            contents: RegisterClipboardFormatW(CFSTR_FILECONTENTS) as u16,
            reads: reads.clone(),
        }
        .into();
        let mut effect = DROPEFFECT_MOVE;
        target
            .DragEnter(&data, MK_LBUTTON, pt, &mut effect)
            .unwrap();
        assert_eq!(effect, DROPEFFECT_NONE);
        target.DragLeave().unwrap();

        effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        target
            .DragEnter(&data, MK_LBUTTON, pt, &mut effect)
            .unwrap();
        assert_eq!(effect, DROPEFFECT_COPY);
        target.DragOver(MK_LBUTTON, pt, &mut effect).unwrap();
        assert_eq!(reads.get(), 0);
        target
            .Drop(&data, MODIFIERKEYS_FLAGS::default(), pt, &mut effect)
            .unwrap();
        DestroyWindow(hwnd).unwrap();
        assert_eq!(effect, DROPEFFECT_COPY);
        assert_eq!(fs::read(folder.join(NAMES[1])).unwrap(), ATTACHMENT);
        let path: Vec<_> = folder
            .join(NAMES[0])
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let storage =
            StgOpenStorage(PCWSTR(path.as_ptr()), None, STGM_SHARE_EXCLUSIVE, None, 0).unwrap();
        let stream = storage
            .OpenStream(w!("Body"), None, STGM_SHARE_EXCLUSIVE, 0)
            .unwrap();
        let mut bytes = [0; BODY.len()];
        stream
            .Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, None)
            .ok()
            .unwrap();
        assert_eq!(bytes, BODY);
    }
}
