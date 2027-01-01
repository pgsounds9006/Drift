//! Data submitted by a window is independent of the worker and its queue.
//! Revocation is a private worker event tied to a particular live instance.
use super::*;
use async_channel::{Receiver, Sender};
use drift_core::v1::{
    IndexConfigurationResult as Reply,
    index_command::Storage,
    index_configuration_result::{Error as Code, Outcome},
};
use std::path::Path;

pub fn global(action: Edit) -> Command {
    Command {
        action: Some(action),
        ..Default::default()
    }
}

pub fn location(key: Uuid, action: Edit) -> Command {
    Command {
        registration_id: Some(key.as_bytes().to_vec()),
        ..global(action)
    }
}

pub fn at(revision: u64, command: Command) -> Command {
    Command {
        expected_revision: Some(revision),
        ..command
    }
}

pub fn add(folder: &Path) -> Command {
    global(Edit::Add(encode(folder)))
}

pub fn storage(parent: Option<&Path>) -> Command {
    global(Edit::MoveStorage(Storage {
        parent: parent.map(encode),
    }))
}

#[cfg(any(feature = "onboarding", test))]
pub fn introduce(folders: Vec<PathBuf>) -> Command {
    global(Edit::Introduce(
        drift_core::v1::index_command::Introduction {
            folders: folders.iter().map(|path| encode(path)).collect(),
        },
    ))
}

pub fn rules(scope: Option<Uuid>, rules: IndexRules) -> Command {
    let action = Edit::Rules(rules);
    match scope {
        Some(id) => location(id, action),
        None => global(action),
    }
}

pub(super) fn scope(
    command: &Command,
    profile: &IndexConfiguration,
) -> Result<Option<Uuid>, Problem> {
    if command
        .expected_revision
        .is_some_and(|revision| revision != profile.revision)
    {
        return Err(Problem::StaleRevision);
    }
    let key = command
        .registration_id
        .as_deref()
        .map(Uuid::from_slice)
        .transpose()
        .map_err(|_| Problem::Invalid)?;
    let required = match command.action.as_ref().ok_or(Problem::Invalid)? {
        Edit::Rules(_) => return Ok(key),
        Edit::Add(_)
        | Edit::Introduce(_)
        | Edit::Pause(_)
        | Edit::MoveStorage(_)
        | Edit::Retry(_)
        | Edit::Clear(_) => false,
        Edit::Enable(_)
        | Edit::Refresh(_)
        | Edit::Retain(_)
        | Edit::Hide(_)
        | Edit::Show(_)
        | Edit::Exclude(_)
        | Edit::Include(_)
        | Edit::Remove(_)
        | Edit::Sync(_)
        | Edit::Rebuild(_) => true,
    };
    (key.is_some() == required)
        .then_some(key)
        .ok_or(Problem::Invalid)
}

pub(crate) enum Request {
    Submit(Command, Sender<Reply>),
    Revoke(
        Uuid,
        Weak<Mutex<LocalIndex>>,
        drift_core::v1::IndexRevision,
        Problem,
    ),
}

impl Request {
    pub(crate) fn new(command: Command) -> (Self, Receiver<Reply>) {
        let (tx, rx) = async_channel::bounded(1);
        (Self::Submit(command, tx), rx)
    }
}

fn rejected(problem: Problem) -> Outcome {
    let code = match problem {
        Problem::Folder(error) => return Outcome::FolderError(error.into()),
        Problem::Storage => Code::Storage,
        Problem::Busy => Code::Busy,
        Problem::StaleRevision => Code::StaleRevision,
        Problem::Invalid => Code::Invalid,
        Problem::Overlap => Code::Overlap,
        Problem::Changed => Code::RootChanged,
        Problem::Cancelled => Code::Cancelled,
    };
    Outcome::Error(code.into())
}

pub(super) fn respond(tx: Sender<Reply>, result: Result<u64, Problem>) {
    let outcome = match result {
        Ok(revision) => Outcome::Revision(revision),
        Err(error) => rejected(error),
    };
    let _ = tx.try_send(Reply {
        outcome: Some(outcome),
    });
}

pub(super) async fn receive(rx: Receiver<Reply>) -> Result<u64, Problem> {
    match rx.recv().await.ok().and_then(|reply| reply.outcome) {
        Some(Outcome::Revision(revision)) => Ok(revision),
        Some(Outcome::FolderError(error)) => Err(Problem::Folder(
            DirectoryError::try_from(error).unwrap_or(DirectoryError::Io),
        )),
        Some(Outcome::Error(error)) => Err(match Code::try_from(error) {
            Ok(Code::Busy) => Problem::Busy,
            Ok(Code::StaleRevision) => Problem::StaleRevision,
            Ok(Code::Invalid) => Problem::Invalid,
            Ok(Code::Overlap) => Problem::Overlap,
            Ok(Code::RootChanged) => Problem::Changed,
            Ok(Code::Cancelled) => Problem::Cancelled,
            Ok(Code::AccessDenied) => Problem::Folder(DirectoryError::AccessDenied),
            _ => Problem::Storage,
        }),
        None => Err(Problem::Storage),
    }
}
