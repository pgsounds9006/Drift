//! Window-local diagnostics. Retain only operation labels, relative timings
//! and typed outcomes, never the request, paths, clipboard or shell receipts.
use super::{ActionError, ActionResult, Mode, Transfer, TransferControl, TransferReply};
use std::{collections::VecDeque, fmt::Write, time::Instant};

const LIMIT: usize = 32;

#[test]
fn file_log_evicts_old_requests_and_distinguishes_worker_acknowledgement() {
    let mut log = FileLog::default();
    log.blocked_delete(DeleteBlock::InvalidTarget);
    for _ in 0..LIMIT - 1 {
        log.blocked_delete(DeleteBlock::OtherOperation);
    }
    let reply = log
        .submit(2, Transfer::Drop(Default::default()), &|_| {
            Ok(TransferReply {
                result: async_channel::bounded(1).1,
                progress: Some(async_channel::bounded(1).1),
                control: Default::default(),
            })
        })
        .unwrap();
    reply.control.request();
    let report = log.report();
    assert!(!report.contains("InvalidTarget"));
    assert_eq!(report.matches("OtherOperation").count(), LIMIT - 1);
    assert!(report.contains("cancel-request="));
    assert!(!report.contains("cancel-observed="));
    assert!(reply.control.observe_cancel());
    log.finish(2, ActionResult::failed(ActionError::Partial));
    let report = log.report();
    assert!(report.contains("cancel-observed=") && report.contains("Partial"));
    assert!(!FileLog::default().report().contains("Partial"));
}

#[derive(Default)]
pub(in crate::explorer) struct FileLog(VecDeque<Entry>);

struct Entry {
    at: Instant,
    kind: &'static str,
    state: State,
}

#[derive(Debug)]
pub(in crate::explorer) enum DeleteBlock {
    NoSelection,
    InvalidTarget,
    AlreadyDeleting,
    SelectingOrDragging,
    OtherOperation,
}

enum State {
    Blocked(DeleteBlock),
    Rejected(ActionError),
    Submitted {
        id: u64,
        control: TransferControl,
        finished: Option<(Instant, ActionResult)>,
    },
}

impl FileLog {
    fn push(&mut self, entry: Entry) {
        if self.0.len() == LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(entry);
    }

    pub(in crate::explorer) fn blocked_delete(&mut self, reason: DeleteBlock) {
        self.push(Entry {
            at: Instant::now(),
            kind: "delete",
            state: State::Blocked(reason),
        });
    }

    pub(super) fn submit(
        &mut self,
        id: u64,
        request: Transfer,
        submit: &dyn Fn(Transfer) -> Result<TransferReply, ActionError>,
    ) -> Result<TransferReply, ActionError> {
        let kind = match &request {
            Transfer::Delete(d) => match d.mode() {
                Mode::Permanent => "permanent-delete",
                Mode::Recycle => "recycle",
                _ => "delete",
            },
            Transfer::Drop(_) => "external-drop",
            Transfer::InternalDrop(_) => "internal-drop",
            Transfer::ImportDrop(_) => "virtual-drop",
            Transfer::PasteInto(_) => "paste",
            Transfer::Restore(_) => "restore",
            Transfer::Purge(_) => "purge",
            Transfer::Rename(_) => "rename",
            Transfer::CreateFolder(_) => "create-folder",
            Transfer::ReturnItems(_) => "return",
        };
        let at = Instant::now();
        let reply = submit(request);
        let state = match &reply {
            Ok(reply) => State::Submitted {
                id,
                control: reply.control.clone(),
                finished: None,
            },
            Err(error) => State::Rejected(*error),
        };
        self.push(Entry { at, kind, state });
        reply
    }

    pub(super) fn finish(&mut self, id: u64, result: ActionResult) {
        for entry in self.0.iter_mut().rev() {
            if let State::Submitted {
                id: job, finished, ..
            } = &mut entry.state
                && *job == id
            {
                *finished = Some((Instant::now(), result));
                break;
            }
        }
    }

    pub(in crate::explorer) fn report(&self) -> String {
        let mut out = format!(
            "Drift {} / {} / file operations (ms)\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        );
        let Some(first) = self.0.front() else {
            return out;
        };
        let ms = |time: Instant| time.duration_since(first.at).as_millis();
        for entry in &self.0 {
            let _ = write!(out, "+{} {}", ms(entry.at), entry.kind);
            match &entry.state {
                State::Blocked(reason) => {
                    let _ = write!(out, " blocked={reason:?}");
                }
                State::Rejected(error) => {
                    let _ = write!(out, " rejected={error:?}");
                }
                State::Submitted {
                    id,
                    control,
                    finished,
                } => {
                    let _ = write!(out, " #{id}");
                    if let Some(effect) = control.effect.get() {
                        let _ = write!(out, " {effect:?}");
                    }
                    for (label, stamp) in [
                        ("worker", &control.worker),
                        ("shell", &control.shell),
                        ("progress", &control.progress),
                        ("cancel-request", &control.cancel_requested),
                        ("cancel-observed", &control.cancel_observed),
                    ] {
                        if let Some(time) = stamp.get() {
                            let _ = write!(out, " {label}=+{}", ms(*time));
                        }
                    }
                    if let Some((time, result)) = finished {
                        let _ = write!(out, " end=+{} ", ms(*time));
                        if let Some(error) = result.failure() {
                            let _ = write!(out, "{error:?}");
                        } else if *result == ActionResult::cancelled() {
                            out.push_str("Cancelled");
                        } else {
                            out.push_str("Completed");
                        }
                    } else {
                        out.push_str(" Pending");
                    }
                }
            }
            out.push('\n');
        }
        let _ = writeln!(out, "snapshot=+{}", ms(Instant::now()));
        out
    }
}
