//! Launch an external terminal without interpolating a path into shell syntax.
use super::{decode, server};
use crate::filesystem::OpenReply;
use drift_core::v1::{ActionError, ActionResult, OpenTerminal, PathValue};
use std::{
    io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
};
use windows::Win32::System::Threading::CREATE_NEW_CONSOLE;

fn folder(value: &PathValue) -> Option<PathBuf> {
    let path = PathBuf::from(decode(value)?);
    (path.is_absolute() && server(&path).is_none()).then_some(path)
}

pub fn terminal_folder(value: &PathValue) -> bool {
    folder(value).is_some()
}

pub fn open_terminal(request: OpenTerminal) -> Result<OpenReply, ActionError> {
    let path = request
        .folder
        .as_ref()
        .and_then(folder)
        .ok_or(ActionError::InvalidInput)?;
    let (tx, rx) = async_channel::bounded(1);
    thread::Builder::new()
        .name("drift-terminal".into())
        .spawn(move || {
            let result = match launch(&path) {
                Ok(()) => ActionResult::completed(),
                Err(error) => ActionResult::failed(match error.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => ActionError::NotFound,
                    io::ErrorKind::PermissionDenied => ActionError::AccessDenied,
                    _ => ActionError::Unavailable,
                }),
            };
            let _ = tx.try_send(result);
        })
        .map_err(|_| ActionError::Unavailable)?;
    Ok(rx)
}

fn windows_terminal(exe: &Path, folder: &Path) -> Command {
    // Even a semicolon in a directory name could separate WT subcommands.
    // Keep the argument list constant, including for UNC paths.
    let mut command = Command::new(exe);
    command.current_dir(folder).args(["-d", "."]);
    command
}

fn launch(folder: &Path) -> io::Result<()> {
    if let Some(local) = dirs::data_local_dir() {
        let exe = local.join(r"Microsoft\WindowsApps\wt.exe");
        match windows_terminal(&exe, folder).spawn() {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    // Use the system shell by absolute path, never a binary in the browsed directory.
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(io::ErrorKind::NotFound)?;
    let shell = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    Command::new(shell)
        .current_dir(folder)
        .creation_flags(CREATE_NEW_CONSOLE.0)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
#[test]
fn paths_are_working_directories_and_cannot_become_terminal_commands() {
    for path in [r"C:\", r"\\server\share\[한글] ; new-tab & test"] {
        let dir = folder(&super::encode(path.as_ref())).unwrap();
        let cmd = windows_terminal(Path::new(r"C:\alias\wt.exe"), &dir);
        assert_eq!(cmd.get_current_dir(), Some(Path::new(path)));
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["-d", "."]);
    }
    for path in [r"\\server\", "relative"] {
        assert!(!terminal_folder(&super::encode(path.as_ref())));
    }
}
