//! Login and shell activation are one reversible opt-in. The Run value
//! belongs to the current user. Never overwrite a different registration.
use super::*;
use drift_core::v1::{ConfigureRegistration, QuickLaunch, RegistrationState as State};

pub const BACKGROUND: &str = "--background";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "Drift";
const MARKER: &str = "QuickLaunch.v1";

pub(super) fn id() -> String {
    format!("{{{:?}}}", activation::CLASS_ID)
}

fn server_class() -> String {
    format!(r"Software\Classes\CLSID\{}", id())
}

fn server_key() -> String {
    format!(r"{}\LocalServer32", server_class())
}

fn value(user: &Key, tx: &Transaction, path: &str, name: &str) -> Result<Option<Value>> {
    optional(
        user.options()
            .transaction(tx)
            .read()
            .open(path)
            .and_then(|k| k.get_value(name)),
    )
}

impl Binding<'_> {
    pub(super) fn delegate(&self, tx: &Transaction) -> Result<String> {
        let ours = value(self.user, tx, INSTALL, MARKER)?.is_some()
            && value(self.user, tx, &server_key(), "")? == Some(Value::from(self.command.as_str()));
        Ok(if ours { id() } else { String::new() })
    }
}

impl Installation {
    pub(super) fn quick(&self, user: &Key, enabled: Option<bool>) -> Result<State> {
        let Some(binding) = self.binding(user) else {
            return Ok(State::Unavailable);
        };
        let Some(path) = self.app.to_str().filter(|p| !p.contains(['"', '%'])) else {
            return Ok(State::Unavailable);
        };
        let login = format!(r#""{path}" {BACKGROUND}"#);
        let tx = Transaction::new()?;
        let startup = value(user, &tx, RUN, NAME)?;
        let owner = value(user, &tx, INSTALL, MARKER)?;
        let server = value(user, &tx, &server_key(), "")?;
        let ours = Some(Value::from(login.as_str()));
        let fallback = Some(Value::from(binding.command.as_str()));
        let before = if owner == ours {
            if startup == ours && server == fallback {
                State::On
            } else {
                State::RepairRequired
            }
        } else if owner.is_some()
            || startup.is_some()
            || optional(user.options().transaction(&tx).read().open(server_class()))?.is_some()
        {
            State::Conflict
        } else {
            State::Off
        };
        let Some(enable) = enabled else {
            return Ok(before);
        };
        if !matches!(
            (before, enable),
            (State::Off, true) | (State::On | State::RepairRequired, false)
        ) {
            return Ok(before);
        }
        let write = |path: &str| {
            user.options()
                .transaction(&tx)
                .read()
                .write()
                .create()
                .open(path)
        };
        let shortcut = binding.inspect(&tx)? == State::On;
        if enable {
            if !self.launcher.is_file() || login.encode_utf16().count() >= 260 {
                return Ok(State::Unavailable);
            }
            write(INSTALL)?.set_string(MARKER, &login)?;
            write(RUN)?.set_string(NAME, &login)?;
            write(&server_key())?.set_string("", &binding.command)?;
        } else {
            if startup == ours {
                write(RUN)?.remove_value(NAME)?;
            }
            if server == fallback {
                write(&server_key())?.remove_value("")?;
                prune(user, &tx, &server_key(), &server_class())?;
            }
            write(INSTALL)?.remove_value(MARKER)?;
        }
        if shortcut {
            write(&format!(r"{CLASS}\{VERB}"))?
                .set_string(DELEGATE, if enable { id() } else { String::new() })?;
        }
        tx.commit()?;
        notify(user);
        self.quick(user, None)
    }
}

pub fn quick_enabled() -> bool {
    configure_quick(ConfigureRegistration { enabled: None }).is_ok_and(|q| q.state() == State::On)
}

pub fn configure_quick(
    request: ConfigureRegistration,
) -> std::result::Result<QuickLaunch, ActionError> {
    if super::packaged() {
        return packaged_quick(request.enabled).map_err(|_| ActionError::Unavailable);
    }
    let state = match Installation::current() {
        Some(paths) => paths
            .quick(CURRENT_USER, request.enabled)
            .map_err(|_| ActionError::Io)?,
        None => State::Unavailable,
    };
    Ok(QuickLaunch {
        state: state.into(),
    })
}

fn packaged_quick(enabled: Option<bool>) -> Result<QuickLaunch> {
    use windows::{
        ApplicationModel::{StartupTask, StartupTaskState},
        Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
    };
    // SAFETY: the main thread may already own an STA. Balance only successful
    // initializations, after all temporary WinRT objects have been released.
    let initialized = match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        Ok(()) => true,
        Err(e) if e.code() == RPC_E_CHANGED_MODE => false,
        Err(e) => return Err(e),
    };
    let result = (|| {
        let task = StartupTask::GetAsync(&HSTRING::from("DriftQuickLaunch"))?.join()?;
        match (enabled, task.State()?) {
            (Some(true), StartupTaskState::Disabled) => {
                task.RequestEnableAsync()?.join()?;
            }
            (Some(false), StartupTaskState::Enabled) => task.Disable()?,
            _ => {}
        }
        let state = match task.State()? {
            StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy => State::On,
            StartupTaskState::Disabled => State::Off,
            _ => State::Unavailable,
        };
        Ok(QuickLaunch {
            state: state.into(),
        })
    })();
    if initialized {
        // SAFETY: matches this call's successful RoInitialize above.
        unsafe { RoUninitialize() };
    }
    result
}
