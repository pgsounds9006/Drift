//! A live Drift handles shell activation in its own STA. When it isn't running,
//! Windows can start the recovery launcher as a one-shot local server instead.
use std::{ffi::c_void, sync::Arc, time::Duration};
use windows::{
    Win32::{
        Foundation::{CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, POINT},
        System::Com::*,
        UI::Shell::{IExecuteCommand, IExecuteCommand_Impl},
    },
    core::{BOOL, GUID, IUnknown, Interface, PCWSTR, Ref, Result, implement},
};

pub(super) const CLASS_ID: GUID = GUID::from_u128(0x7fed6631_49f5_4187_8996_8dc28f70ff77);
type Handler = Arc<dyn Fn() -> bool + Send + Sync>;

#[implement(IClassFactory)]
struct Factory(Handler);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if out.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: COM passes an initialized IID and writable interface slot.
        unsafe { *out = std::ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let command: IExecuteCommand = Command(self.0.clone()).into();
        // SAFETY: QueryInterface retains its own reference on success.
        unsafe { command.query(iid, out).ok() }
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

// Only the fixed new-tab intent crosses this boundary. No shell-supplied
// parameters, paths or working directories are executed.
#[implement(IExecuteCommand)]
struct Command(Handler);

impl IExecuteCommand_Impl for Command_Impl {
    fn SetKeyState(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn SetParameters(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn SetPosition(&self, _: &POINT) -> Result<()> {
        Ok(())
    }
    fn SetShowWindow(&self, _: i32) -> Result<()> {
        Ok(())
    }
    fn SetNoShowUI(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn SetDirectory(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn Execute(&self) -> Result<()> {
        if (self.0)() {
            Ok(())
        } else {
            Err(E_FAIL.into())
        }
    }
}

pub struct Server {
    cookie: u32,
    // Revoke on the apartment which registered the factory.
    _apartment: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Server {
    fn register(id: GUID, mode: REGCLS, handler: Handler) -> Result<Self> {
        let factory: IClassFactory = Factory(handler).into();
        // SAFETY: COM holds its own reference until the registration is revoked.
        let cookie = unsafe { CoRegisterClassObject(&id, &factory, CLSCTX_LOCAL_SERVER, mode)? };
        Ok(Self {
            cookie,
            _apartment: std::marker::PhantomData,
        })
    }

    pub fn listen(handler: impl Fn() -> bool + Send + Sync + 'static) -> Result<Self> {
        Self::register(CLASS_ID, REGCLS_MULTIPLEUSE, Arc::new(handler))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // SAFETY: cookie belongs to this apartment.
        let _ = unsafe { CoRevokeClassObject(self.cookie) };
    }
}

pub fn serve_once(launch: fn() -> bool) -> bool {
    // SAFETY: this is the launcher's main thread. RPC runs on COM's MTA.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return false;
    }
    let (done, wait) = std::sync::mpsc::channel();
    let server = Server::register(
        CLASS_ID,
        REGCLS_SINGLEUSE,
        Arc::new(move || {
            let ok = launch();
            let _ = done.send(ok);
            ok
        }),
    );
    let result = server
        .is_ok()
        .then(|| wait.recv_timeout(Duration::from_secs(20)).ok())
        .flatten();
    drop(server);
    if result.is_some() {
        // The last command holds the last sender. Let COM return Execute's
        // HRESULT to the shell before tearing down the apartment.
        let _ = wait.recv_timeout(Duration::from_secs(2));
    }
    // SAFETY: balances our successful initialization above.
    unsafe { CoUninitialize() };
    result.unwrap_or(false)
}
