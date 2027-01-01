//! One OLE drop target per window. GPUI handles hit testing and feedback for
//! both native paths and delayed files. Only this STA sees the data object.
use super::{action_result, items, presentation, server};
use crate::filesystem::TransferReply;
use drift_core::v1::{ActionError, ActionResult, ImportDrop, TransferResult};
use gpui_kit::{
    App, AsyncWindowContext, ExternalPaths, FileDropEvent, InputEvent, Pixels, Point, Window,
    point, px,
};
use std::{
    cell::{Cell, OnceCell},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{E_POINTER, HWND, POINT, POINTL, S_OK},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, DVASPECT_CONTENT, FORMATETC, IDataObject,
                TYMED_HGLOBAL,
            },
            DataExchange::RegisterClipboardFormatW,
            Ole::{
                CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget,
                IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
            },
            SystemServices::{MK_CONTROL, MK_LBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::Shell::{
            BHID_SFObject, CFSTR_FILEDESCRIPTORA, CFSTR_FILEDESCRIPTORW, CLSID_DragDropHelper,
            DragQueryFileW, HDROP, IDropTargetHelper, IShellFolder,
        },
    },
    core::{Ref, Result, implement},
};

#[derive(Default)]
enum Offer {
    #[default]
    Closed,
    Open,
    Accepted(PathBuf, async_channel::Sender<TransferResult>),
}

#[derive(Clone, Default)]
pub(super) struct Incoming(Rc<Cell<Offer>>);

impl Incoming {
    pub(super) fn accept(
        &self,
        request: &ImportDrop,
    ) -> std::result::Result<TransferReply, ActionError> {
        let folder = items::decode_path(request.destination.as_ref())?;
        if server(&folder).is_some() {
            return Err(ActionError::InvalidInput);
        }
        match self.0.take() {
            Offer::Open => {
                let (send, receive) = async_channel::bounded(1);
                self.0.set(Offer::Accepted(folder, send));
                Ok(TransferReply {
                    result: receive,
                    progress: None,
                    control: Default::default(),
                })
            }
            other => {
                self.0.set(other);
                Err(ActionError::Unavailable)
            }
        }
    }

    // Deliver the native object only after the GPUI update has returned. The
    // shell may pump messages or present a conflict dialog during Drop.
    fn submit(
        &self,
        dispatch: impl FnOnce(),
        copy: impl FnOnce(&Path) -> Result<DROPEFFECT>,
    ) -> DROPEFFECT {
        self.0.set(Offer::Open);
        dispatch();
        let Offer::Accepted(folder, reply) = self.0.take() else {
            return DROPEFFECT_NONE;
        };
        let result = match copy(&folder) {
            Ok(DROPEFFECT_COPY) => ActionResult::completed(),
            Ok(_) => ActionResult::cancelled(),
            Err(error) => action_result(Err(error)),
        };
        let copied = result == ActionResult::completed();
        let _ = reply.try_send(TransferResult {
            result: Some(result),
            effect: drift_core::v1::drop_items::Effect::Copy.into(),
            ..Default::default()
        });
        if copied {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        }
    }
}

pub(super) fn attach(window: &Window, cx: &App) -> Incoming {
    let incoming = Incoming::default();
    if let Some(hwnd) = presentation::handle(window) {
        let target: IDropTarget = Target {
            hwnd,
            window: window.to_async(cx),
            incoming: incoming.clone(),
            active: Cell::default(),
            helper: OnceCell::new(),
        }
        .into();
        // GPUI registers a paths-only target on creation and revokes the HWND's
        // current target at teardown. Replace it on the same OLE thread.
        unsafe {
            if let Err(error) = RevokeDragDrop(hwnd).and_then(|_| RegisterDragDrop(hwnd, &target)) {
                eprintln!("Drift drop target: {error}");
            }
        }
    }
    incoming
}

fn format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}

fn offered_files(data: &IDataObject) -> Option<ExternalPaths> {
    // Only inspect the offer on entry. Never ask for a message body on hover.
    // SAFETY: the medium is owned until ReleaseStgMedium, including on bad data.
    unsafe {
        let paths = format(CF_HDROP.0);
        if data.QueryGetData(&paths) == S_OK
            && let Ok(mut medium) = data.GetData(&paths)
        {
            let files = if medium.tymed == paths.tymed && !medium.u.hGlobal.is_invalid() {
                read_paths(HDROP(medium.u.hGlobal.0))
            } else {
                None
            };
            ReleaseStgMedium(&mut medium);
            if files.is_some() {
                return files;
            }
        }
        [CFSTR_FILEDESCRIPTORW, CFSTR_FILEDESCRIPTORA]
            .into_iter()
            .any(|name| {
                let id = RegisterClipboardFormatW(name) as u16;
                id != 0 && data.QueryGetData(&format(id)) == S_OK
            })
            .then(ExternalPaths::default)
    }
}

fn read_paths(drop: HDROP) -> Option<ExternalPaths> {
    let mut files = ExternalPaths::default();
    // SAFETY: the caller retains the drop medium. DragQueryFileW accounts for
    // the terminator in the buffer length but not in its return value.
    unsafe {
        let count = DragQueryFileW(drop, u32::MAX, None);
        for index in 0..count {
            let length = DragQueryFileW(drop, index, None);
            if length == 0 || length > 32767 {
                return None;
            }
            let mut name = vec![0; length as usize + 1];
            if DragQueryFileW(drop, index, Some(&mut name)) != length {
                return None;
            }
            name.pop();
            files.0.push(OsString::from_wide(&name).into());
        }
    }
    (!files.paths().is_empty()).then_some(files)
}

fn copy_to_folder(
    hwnd: HWND,
    folder: &Path,
    data: &IDataObject,
    position: POINTL,
) -> Result<DROPEFFECT> {
    let item = items::shell_item(folder)?;
    // SAFETY: all three interfaces stay in the destination window's apartment.
    // Let the filesystem folder consume the original descriptors and indexed
    // contents (including structured storage). Never offer move or link.
    unsafe {
        let destination: IShellFolder = item.BindToHandler(None, &BHID_SFObject)?;
        let target: IDropTarget = destination.CreateViewObject(hwnd)?;
        let mut effect = DROPEFFECT_COPY;
        target.DragEnter(data, MK_LBUTTON | MK_CONTROL, position, &mut effect)?;
        if effect & DROPEFFECT_COPY == DROPEFFECT_NONE {
            target.DragLeave()?;
            return Err(windows::Win32::Foundation::DV_E_FORMATETC.into());
        }
        effect = DROPEFFECT_COPY;
        target.Drop(data, MK_CONTROL, position, &mut effect)?;
        Ok(effect & DROPEFFECT_COPY)
    }
}

#[derive(Clone, Copy)]
enum Source {
    Paths,
    Virtual,
}

#[implement(IDropTarget)]
struct Target {
    hwnd: HWND,
    window: AsyncWindowContext,
    incoming: Incoming,
    active: Cell<Option<Source>>,
    helper: OnceCell<Option<IDropTargetHelper>>,
}

fn screen(pt: &POINTL) -> POINT {
    POINT { x: pt.x, y: pt.y }
}

impl Target {
    fn dispatch(&self, pt: &POINTL, event: impl FnOnce(Point<Pixels>) -> FileDropEvent) -> bool {
        let mut pos = screen(pt);
        // SAFETY: OLE supplies physical screen coordinates for this HWND.
        if !unsafe { ScreenToClient(self.hwnd, &mut pos) }.as_bool() {
            return false;
        }
        self.window
            .clone()
            .update(|window, cx| {
                let scale = window.scale_factor();
                let position = point(px(pos.x as f32 / scale), px(pos.y as f32 / scale));
                !window
                    .dispatch_event(event(position).to_platform_input(), cx)
                    .propagate
            })
            .unwrap_or(false)
    }

    fn helper(&self) -> Option<&IDropTargetHelper> {
        self.helper
            .get_or_init(|| {
                // SAFETY: OLE initializes the STA before registering a drop target.
                unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok()
            })
            .as_ref()
    }

    fn leave(&self) {
        if self.active.take().is_some() {
            if let Some(helper) = self.helper() {
                let _ = unsafe { helper.DragLeave() };
            }
            let _ = self.window.clone().update(|window, cx| {
                window.dispatch_event(FileDropEvent::Exited.to_platform_input(), cx);
            });
        }
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.leave();
        // SAFETY: OLE supplies a writable effect for the duration of each callback.
        let effect = unsafe { effect.as_mut() }.ok_or(E_POINTER)?;
        *effect &= DROPEFFECT_COPY;
        let data = data.ok()?;
        if *effect != DROPEFFECT_NONE
            && let Some(paths) = offered_files(data)
        {
            self.active.set(Some(if paths.paths().is_empty() {
                Source::Virtual
            } else {
                Source::Paths
            }));
            self.dispatch(pt, |position| FileDropEvent::Entered { position, paths });
            if let Some(helper) = self.helper() {
                let _ = unsafe { helper.DragEnter(self.hwnd, data, &screen(pt), *effect) };
            }
        } else {
            *effect = DROPEFFECT_NONE;
        }
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let effect = unsafe { effect.as_mut() }.ok_or(E_POINTER)?;
        if self.active.get().is_some() {
            *effect &= DROPEFFECT_COPY;
            self.dispatch(pt, |position| FileDropEvent::Pending { position });
            if let Some(helper) = self.helper() {
                let _ = unsafe { helper.DragOver(&screen(pt), *effect) };
            }
        } else {
            *effect = DROPEFFECT_NONE;
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.leave();
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let effect = unsafe { effect.as_mut() }.ok_or(E_POINTER)?;
        *effect &= DROPEFFECT_COPY;
        if *effect == DROPEFFECT_NONE || data.is_none() {
            self.leave();
            *effect = DROPEFFECT_NONE;
            return Ok(());
        }
        let data = data.ok()?;
        let Some(source) = self.active.take() else {
            *effect = DROPEFFECT_NONE;
            return Ok(());
        };
        if let Some(helper) = self.helper() {
            let _ = unsafe { helper.Drop(data, &screen(pt), *effect) };
        }
        let submit = || self.dispatch(pt, |position| FileDropEvent::Submit { position });
        *effect = match source {
            Source::Virtual => self.incoming.submit(
                || {
                    submit();
                },
                |folder| copy_to_folder(self.hwnd, folder, data, *pt),
            ),
            Source::Paths if submit() => DROPEFFECT_COPY,
            Source::Paths => DROPEFFECT_NONE,
        };
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests;
