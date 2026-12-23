//! Per-user file-manager launch association shared by Drift and its launcher.
//! Never take over an existing user class. Its original state must be absent.
pub mod activation;
pub mod handoff;
mod quick_launch;
pub use quick_launch::{BACKGROUND, configure_quick, quick_enabled};

use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

use drift_core::v1::{
    ActionError, ConfigureRegistration, LaunchShortcut, RegistrationState as State,
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE},
        System::Registry::{HKEY, RegDeleteKeyTransactedW},
        UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_FLUSHNOWAIT, SHChangeNotify},
    },
    core::{HSTRING, Result},
};
use windows_registry::{CURRENT_USER, Key, Transaction, Value};

const INSTALL: &str = r"Software\Drift\Installation";
const CLASS: &str = r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const VERB: &str = r"shell\OpenNewWindow\command";
const DELEGATE: &str = "DelegateExecute";
// Only written in the transaction that creates a previously absent class.
// The format version describes the original absence of a per-user class.
const OWNER: &str = "LaunchFromAbsent.v1";
pub const NEW_TAB: &str = "--new-tab";
pub const RESTORE: &str = "--restore-defaults";

fn optional<T>(value: Result<T>) -> Result<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(e)
            if [
                ERROR_FILE_NOT_FOUND.to_hresult(),
                ERROR_PATH_NOT_FOUND.to_hresult(),
            ]
            .contains(&e.code()) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn command(exe: &Path) -> Option<String> {
    let path = exe.to_str()?;
    (exe.is_absolute() && !path.contains(['"', '%'])).then(|| format!(r#""{path}" {NEW_TAB}"#))
}

struct Installation {
    app: PathBuf,
    launcher: PathBuf,
}

impl Installation {
    // The shell and uninstaller can run with a different environment.
    // Use the XDG directory resolved by Setup when it wrote the launcher.
    fn read(local: &Path, user: &Key) -> Option<Self> {
        let install = user.open(INSTALL).ok()?;
        let app_dir = local.join(r"Programs\Drift");
        let config = PathBuf::from(install.get_string("LauncherDirectory").ok()?);
        if Path::new(&install.get_string("Directory").ok()?) != app_dir || !config.is_absolute() {
            return None;
        }
        Some(Self {
            app: app_dir.join("DriftExplorer.exe"),
            launcher: config.join("DriftLauncher.exe"),
        })
    }

    fn current() -> Option<Self> {
        if packaged() {
            return None;
        }
        let paths = Self::read(&dirs::data_local_dir()?, CURRENT_USER)?;
        let caller = std::env::current_exe().ok()?;
        (caller == paths.app || caller == paths.launcher).then_some(paths)
    }

    fn binding<'a>(&self, user: &'a Key) -> Option<Binding<'a>> {
        Some(Binding {
            user,
            command: command(&self.launcher)?,
        })
    }

    fn try_launch(&self, user: &Key) -> bool {
        let Some(binding) = self.binding(user) else {
            return false;
        };
        if binding.change(None) != Ok(State::On) {
            return false;
        }
        if self.app.is_file() && handoff::new_tab(&self.app) {
            return true;
        }
        let mut app = Command::new(&self.app);
        app.arg(NEW_TAB);
        if let Some(home) = dirs::home_dir() {
            app.current_dir(home);
        }
        match app.spawn() {
            Ok(_) => true,
            Err(e) => {
                // A locked file or a failed launch must not reset the user's
                // preference. Only a confirmed absence warrants detaching.
                if e.kind() == io::ErrorKind::NotFound && matches!(self.app.try_exists(), Ok(false))
                {
                    let _ = binding.change(Some(false));
                    let _ = self.quick(user, Some(false));
                }
                false
            }
        }
    }
}

struct Binding<'a> {
    user: &'a Key,
    command: String,
}

impl Binding<'_> {
    fn inspect(&self, tx: &Transaction) -> Result<State> {
        let read = |path: &str| self.user.options().transaction(tx).read().open(path);
        let owner = optional(read(INSTALL)?.get_value(OWNER))?;
        let expected = Value::from(self.command.as_str());
        let Some(_) = optional(read(CLASS))? else {
            return Ok(State::Off);
        };
        let key = optional(read(&format!(r"{CLASS}\{VERB}")))?;
        let value = |name: &str| match &key {
            Some(key) => optional(key.get_value(name)),
            None => Ok(None),
        };
        let current = value("")?;
        if current.as_ref() != Some(&expected) {
            return Ok(State::Conflict);
        }
        let delegate = value(DELEGATE)?;
        if owner.as_ref() == Some(&expected)
            && (delegate == Some(Value::from(""))
                || delegate == Some(Value::from(quick_launch::id().as_str())))
        {
            return Ok(State::On);
        }
        Ok(State::RepairRequired)
    }

    fn change(&self, enabled: Option<bool>) -> Result<State> {
        let tx = Transaction::new()?;
        let before = self.inspect(&tx)?;
        if !matches!(
            (before, enabled),
            (State::Off, Some(true)) | (State::On, Some(false))
        ) {
            return Ok(before);
        }
        let install = self
            .user
            .options()
            .transaction(&tx)
            .read()
            .write()
            .open(INSTALL)?;
        let path = format!(r"{CLASS}\{VERB}");
        if before == State::Off {
            install.set_string(OWNER, &self.command)?;
            let key = self
                .user
                .options()
                .transaction(&tx)
                .read()
                .write()
                .create()
                .open(&path)?;
            key.set_string("", &self.command)?;
            key.set_string(DELEGATE, self.delegate(&tx)?)?;
        } else {
            let key = self
                .user
                .options()
                .transaction(&tx)
                .read()
                .write()
                .open(&path)?;
            key.remove_value("")?;
            key.remove_value(DELEGATE)?;
            drop(key);
            // Remove only empty keys in the exact branch we created. New
            // unrelated verbs and values belong to the user.
            prune(self.user, &tx, &path, CLASS)?;
            install.remove_value(OWNER)?;
        }
        drop(install);
        tx.commit()?;
        notify(self.user);
        self.inspect(&Transaction::new()?)
    }
}

fn prune(user: &Key, tx: &Transaction, mut path: &str, root: &str) -> Result<()> {
    loop {
        let key = user.options().transaction(tx).read().open(path)?;
        if key.keys()?.next().is_some() || key.values()?.next().is_some() {
            return Ok(());
        }
        drop(key);
        // SAFETY: handles outlive this call. Only delete empty keys we created.
        unsafe {
            RegDeleteKeyTransactedW(
                HKEY(user.as_raw()),
                &HSTRING::from(path),
                0,
                None,
                HANDLE(tx.as_raw()),
                None,
            )
            .ok()?;
        }
        if path == root {
            return Ok(());
        }
        path = path.rsplit_once('\\').unwrap().0;
    }
}

fn notify(user: &Key) {
    if user.as_raw() == CURRENT_USER.as_raw() {
        // SAFETY: association changes carry no item pointers.
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_FLUSHNOWAIT, None, None) };
        // A separate folder window or --restore-defaults can change the
        // registration while another process owns the notification icon.
        if let Some(installation) = Installation::current() {
            handoff::registration_changed(&installation.app);
        }
    }
}

pub fn packaged() -> bool {
    use windows_sys::Win32::{
        Foundation::APPMODEL_ERROR_NO_PACKAGE, Storage::Packaging::Appx::GetCurrentPackageFullName,
    };
    static PACKAGED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        // SAFETY: zero-capacity size query. Only an explicit NO_PACKAGE
        // allows us to use the standalone registry and updater.
        unsafe {
            GetCurrentPackageFullName(&mut 0, std::ptr::null_mut()) != APPMODEL_ERROR_NO_PACKAGE
        }
    });
    *PACKAGED
}

pub fn installed() -> bool {
    Installation::current().is_some()
}

pub fn launch() -> bool {
    Installation::current().is_some_and(|paths| paths.try_launch(CURRENT_USER))
}

pub fn configure(
    request: ConfigureRegistration,
) -> std::result::Result<LaunchShortcut, ActionError> {
    let state = match Installation::current() {
        Some(paths) => {
            let binding = paths
                .binding(CURRENT_USER)
                .ok_or(ActionError::InvalidInput)?;
            let available = paths.launcher.is_file();
            // Allow the app to detach a missing launcher. A read never writes.
            let enabled = request.enabled.filter(|&enable| !enable || available);
            let state = binding.change(enabled).map_err(|_| ActionError::Io)?;
            if !available && state == State::Off {
                State::Unavailable
            } else {
                state
            }
        }
        _ => State::Unavailable,
    };
    Ok(LaunchShortcut {
        label: "Win + E".into(),
        state: state.into(),
    })
}

pub fn restore_defaults() -> bool {
    let Some(paths) = Installation::current() else {
        return false;
    };
    let Some(binding) = paths.binding(CURRENT_USER) else {
        return false;
    };
    let quick = paths.quick(CURRENT_USER, Some(false));
    matches!(
        binding.change(Some(false)),
        Ok(State::Off | State::Conflict)
    ) && matches!(quick, Ok(State::Off | State::Conflict))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::GUID;

    // All paths below, including the class tree, are relative to one disposable
    // HKCU test key. Never register a real shell command during tests.
    struct Sandbox(String);
    impl Drop for Sandbox {
        fn drop(&mut self) {
            CURRENT_USER.remove_tree(&self.0).unwrap();
        }
    }

    #[test]
    fn deleting_the_app_folder_detaches_only_our_own_verb_on_the_next_launch() {
        let temp = Sandbox(format!(
            r"Software\Drift-Launch-Test-{:?}",
            GUID::new().unwrap()
        ));
        let root = CURRENT_USER.create(&temp.0).unwrap();
        let profile = tempfile::tempdir().unwrap();
        let app = profile.path().join(r"Programs\Drift");
        let config = profile.path().join(r"사용자 설정\Drift");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let install = root.create(INSTALL).unwrap();
        install
            .set_string("Directory", app.to_str().unwrap())
            .unwrap();
        install
            .set_string("LauncherDirectory", config.to_str().unwrap())
            .unwrap();
        let paths = Installation::read(profile.path(), &root).unwrap();
        std::fs::write(&paths.launcher, []).unwrap();
        let binding = paths.binding(&root).unwrap();
        assert_eq!(binding.change(Some(true)), Ok(State::On));
        assert_eq!(paths.quick(&root, Some(true)), Ok(State::On));
        std::fs::remove_dir(app).unwrap();
        assert!(paths.launcher.is_file());

        // A missing target selects the fallback on the first activation.
        assert!(!paths.try_launch(&root));
        assert_eq!(binding.change(None), Ok(State::Off));
        assert_eq!(paths.quick(&root, None), Ok(State::Off));
        assert!(optional(root.open(CLASS)).unwrap().is_none());
        assert!(optional(install.get_value(OWNER)).unwrap().is_none());

        // A replacement belongs to the other app even if our marker survived.
        binding.change(Some(true)).unwrap();
        let key = root.create(format!(r"{CLASS}\{VERB}")).unwrap();
        key.set_string("", "other").unwrap();
        assert!(!paths.try_launch(&root));
        assert_eq!(binding.change(Some(false)), Ok(State::Conflict));
        assert_eq!(key.get_string("").unwrap(), "other");
    }

    #[test]
    fn quick_launch_switches_only_our_delegate_and_preserves_foreign_startup_entries() {
        let temp = Sandbox(format!(
            r"Software\Drift-Launch-Test-{:?}",
            GUID::new().unwrap()
        ));
        let root = CURRENT_USER.create(&temp.0).unwrap();
        let profile = tempfile::tempdir().unwrap();
        let paths = Installation {
            app: profile.path().join("DriftExplorer.exe"),
            launcher: profile.path().join("DriftLauncher.exe"),
        };
        std::fs::write(&paths.launcher, []).unwrap();
        root.create(INSTALL).unwrap();
        let binding = paths.binding(&root).unwrap();
        let delegate = || {
            root.open(format!(r"{CLASS}\{VERB}"))
                .unwrap()
                .get_string(DELEGATE)
                .unwrap()
        };
        let server = format!(
            r"Software\Classes\CLSID\{}\LocalServer32",
            quick_launch::id()
        );
        let run = root
            .create(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .unwrap();

        assert_eq!(paths.quick(&root, None), Ok(State::Off));
        assert_eq!(binding.change(Some(true)), Ok(State::On));
        assert_eq!(delegate(), "");
        assert_eq!(paths.quick(&root, Some(true)), Ok(State::On));
        assert_eq!(delegate(), quick_launch::id());
        assert_eq!(
            root.open(&server).unwrap().get_string("").unwrap(),
            binding.command
        );
        assert_eq!(
            run.get_string("Drift").unwrap(),
            format!(r#""{}" --background"#, paths.app.display())
        );
        assert_eq!(paths.quick(&root, Some(false)), Ok(State::Off));
        assert_eq!(delegate(), "");
        assert!(optional(root.open(&server)).unwrap().is_none());
        assert!(optional(run.get_value("Drift")).unwrap().is_none());

        assert_eq!(binding.change(Some(false)), Ok(State::Off));
        assert_eq!(paths.quick(&root, Some(true)), Ok(State::On));
        assert_eq!(binding.change(None), Ok(State::Off));
        assert_eq!(binding.change(Some(true)), Ok(State::On));
        assert_eq!(delegate(), quick_launch::id());
        run.set_string("Drift", "other program").unwrap();
        assert_eq!(paths.quick(&root, None), Ok(State::RepairRequired));
        assert_eq!(paths.quick(&root, Some(false)), Ok(State::Conflict));
        assert_eq!(paths.quick(&root, Some(true)), Ok(State::Conflict));
        assert_eq!(run.get_string("Drift").unwrap(), "other program");
        assert_eq!(delegate(), "");
    }

    #[test]
    fn launch_association_is_atomic_reversible_and_never_takes_over_a_foreign_command() {
        let temp = Sandbox(format!(
            r"Software\Drift-Launch-Test-{:?}",
            GUID::new().unwrap()
        ));
        let root = CURRENT_USER.create(&temp.0).unwrap();
        let install = root.create(INSTALL).unwrap();
        let command = command(Path::new(r"C:\test data\Drift\DriftLauncher.exe")).unwrap();
        assert_eq!(
            command,
            r#""C:\test data\Drift\DriftLauncher.exe" --new-tab"#
        );
        let binding = Binding {
            user: &root,
            command,
        };
        assert_eq!(binding.change(None), Ok(State::Off));
        assert_eq!(binding.change(Some(true)), Ok(State::On));
        assert_eq!(binding.change(Some(true)), Ok(State::On));
        assert_eq!(binding.change(Some(false)), Ok(State::Off));
        assert!(optional(root.open(CLASS)).unwrap().is_none());
        assert!(optional(install.get_value(OWNER)).unwrap().is_none());

        assert_eq!(binding.change(Some(true)), Ok(State::On));
        let key = root.create(format!(r"{CLASS}\{VERB}")).unwrap();
        key.set_string(DELEGATE, "changed").unwrap();
        assert_eq!(binding.change(Some(false)), Ok(State::RepairRequired));
        assert_eq!(key.get_string("").unwrap(), binding.command);
        assert_eq!(key.get_string(DELEGATE).unwrap(), "changed");
        key.set_string(DELEGATE, "").unwrap();
        key.set_u32("foreign", 19).unwrap();
        drop(key);
        assert_eq!(binding.change(Some(false)), Ok(State::Conflict));
        let key = root.create(format!(r"{CLASS}\{VERB}")).unwrap();
        assert_eq!(key.get_u32("foreign").unwrap(), 19);
        assert!(optional(key.get_value("")).unwrap().is_none());
        key.set_expand_string("", "other").unwrap();
        let previous = key.get_value("").unwrap();
        assert_eq!(binding.change(Some(true)), Ok(State::Conflict));
        assert_eq!(key.get_value("").unwrap(), previous);
        assert!(optional(key.get_value(DELEGATE)).unwrap().is_none());
    }
}
