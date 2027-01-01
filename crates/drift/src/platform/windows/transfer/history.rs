//! Build inverse operations from observed destinations, not the requested
//! names. Never replace an entry to replay an operation.
use super::*;
use drift_core::v1::{FilePlacement, ReturnItems};
use std::io::ErrorKind;
use windows::core::HSTRING;

pub(crate) fn placement(path: &Path, previous: Option<&Path>) -> Option<FilePlacement> {
    let parent = identity::parent_id(path.parent()?)?;
    let entry = identity::changed(path, Some(&parent)).ok()?;
    let mut current = crate::filesystem::item_target(path, entry.directory);
    current.expected_identity = Some(Box::new(entry.identity?));
    Some(FilePlacement {
        current: Some(current),
        previous: previous.map(|p| encode(p.as_os_str())),
    })
}

pub(super) fn return_items(
    request: ReturnItems,
    owner: Option<HWND>,
) -> Result<TransferResult, ActionError> {
    let invalid = ActionError::InvalidInput;
    if request.items.is_empty() {
        return Err(invalid);
    }
    let mut verification = identity::Verification::default();
    let mut paths = Vec::new();
    let mut parents = HashSet::new();
    let mut names = HashSet::new();
    for record in request.items {
        let current = record.current.ok_or(invalid)?;
        current.expected_identity.as_ref().ok_or(invalid)?;
        let from = checked_path(&current, &mut verification)?;
        let to = mutable_path(&ItemTarget {
            path: record.previous,
            kind: current.kind,
            ..Default::default()
        })
        .ok_or(invalid)?;
        if !names.insert(path_key(&to)) {
            return Err(invalid);
        }
        if path_key(&from) != path_key(&to)
            && !std::fs::symlink_metadata(&to).is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            return Err(ActionError::Conflict);
        }
        for path in [&from, &to] {
            let parent = path.parent().ok_or(invalid)?;
            if !parent.is_dir() {
                return Err(ActionError::NotFound);
            }
            parents.insert(parent.to_path_buf());
        }
        paths.push((from, to));
    }
    let mut placed = Vec::new();
    let mut result = ActionResult::completed();
    for (from, to) in &paths {
        if let Err(error) = move_without_replacement(from, to) {
            // A cross-volume move needs the copy engine. The collision flag also
            // protects against a target appearing while the operation is queued.
            if from.ancestors().last() == to.ancestors().last() {
                result = ActionResult::failed(error);
                break;
            }
            let folder = to.parent().ok_or(invalid)?;
            let sources = std::slice::from_ref(from);
            let report = progress::Report::for_placement(sources, folder, None);
            let name = HSTRING::from(to.file_name().ok_or(invalid)?);
            result = run_operation(
                &report,
                owner,
                FOF_NO_CONNECTED_ELEMENTS | FOF_RENAMEONCOLLISION,
                |op| {
                    let src = items::shell_item(from)?;
                    let dest = items::shell_item(folder)?;
                    // SAFETY: these shell objects and the name outlive this call.
                    unsafe { op.MoveItem(&src, &dest, &name, None) }
                },
            );
            if result != ActionResult::completed() {
                break;
            }
            placed.extend(report.placements(sources, true, &result));
        } else {
            placed.extend(placement(to, Some(from)));
        }
    }
    if placed.len() != paths.len() {
        if !placed.is_empty() {
            result = ActionResult::failed(ActionError::Partial);
        }
        placed.clear();
    }
    Ok(TransferResult {
        result: Some(result),
        source_folders: parents.into_iter().map(|p| encode(p.as_os_str())).collect(),
        receipt: Receipt::placements(placed),
        ..Default::default()
    })
}
