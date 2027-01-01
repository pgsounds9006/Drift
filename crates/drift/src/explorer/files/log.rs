//! Window-local diagnostics. Retain only operation labels, relative timings
//! and typed outcomes, never the request, paths, clipboard or shell receipts.
use super::{ActionError, ActionResult, Mode, Transfer};
use crate::filesystem::TransferTrace;
use std::{collections::VecDeque, fmt::Write, sync::Arc, time::Instant};

const LIMIT: usize = 32;

#[test]
fn file_log_evicts_old_requests_and_distinguishes_worker_acknowledgement() {
    let mut log = FileLog::default();
    log.blocked_delete(DeleteBlock::InvalidTarget);
    for _ in 0..LIMIT - 1 {
        log.blocked_delete(DeleteBlock::OtherOperation);
    }
    let control = crate::filesystem::TransferControl::default();
    let start = Submission::new(&Transfer::Drop(Default::default()));
    log.record(2, start, Ok(control.trace.clone()));
    control.request();
    let report = log.report();
    assert!(!report.contains("InvalidTarget"));
    assert_eq!(report.matches("OtherOperation").count(), LIMIT - 1);
    assert!(report.contains("cancel-request="));
    assert!(!report.contains("cancel-observed="));
    assert!(control.observe_cancel());
    log.finish(2, ActionResult::failed(ActionError::Partial));
    let report = log.report();
    assert!(report.contains("cancel-observed=") && report.contains("Partial"));
    assert!(!FileLog::default().report().contains("Partial"));
    let active = crate::filesystem::TransferControl::default();
    let start = Submission::new(&Transfer::PasteInto(Default::default()));
    log.record(3, start, Ok(active.trace.clone()));
    for _ in 0..LIMIT {
        log.blocked_delete(DeleteBlock::AlreadyDeleting);
    }
    active.request();
    assert!(active.observe_cancel());
    log.finish(3, ActionResult::cancelled());
    assert!(!log.report().contains("paste"));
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
        trace: Arc<TransferTrace>,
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

    pub(super) fn record(
        &mut self,
        id: u64,
        submission: Submission,
        outcome: Result<Arc<TransferTrace>, ActionError>,
    ) {
        let state = match outcome {
            Ok(trace) => State::Submitted {
                id,
                trace,
                finished: None,
            },
            Err(error) => State::Rejected(error),
        };
        self.push(Entry {
            at: submission.at,
            kind: submission.kind,
            state,
        });
    }
}

pub(super) struct Submission {
    at: Instant,
    kind: &'static str,
}

impl Submission {
    pub(super) fn new(request: &Transfer) -> Self {
        let kind = match request {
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
        Self {
            at: Instant::now(),
            kind,
        }
    }
}

impl FileLog {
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
                    trace,
                    finished,
                } => {
                    let _ = write!(out, " #{id}");
                    if let Some(effect) = trace.effect.get() {
                        let _ = write!(out, " {effect:?}");
                    }
                    for (label, stamp) in [
                        ("worker", &trace.worker),
                        ("shell", &trace.shell),
                        ("progress", &trace.progress),
                        ("cancel-request", &trace.cancel_requested),
                        ("cancel-observed", &trace.cancel_observed),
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
