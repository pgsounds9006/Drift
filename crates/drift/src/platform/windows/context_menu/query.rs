//! Decode the original selection once and build Shell objects only on an STA.
use super::*;
use crate::platform::items::decode_path;

pub(super) struct Query {
    pub(super) kind: MenuKind,
    pub(super) extended: bool,
    pub(super) items: Vec<(PathBuf, MenuKind)>,
}

impl Query {
    pub(super) fn from_request(request: &MenuRequest) -> Result<Self, ActionError> {
        let kind = request.kind();
        if request.request_id == 0 || kind == MenuKind::Unspecified {
            return Err(ActionError::InvalidInput);
        }
        if kind == MenuKind::Selection {
            if request.path.is_some() || request.items.len() < 2 {
                return Err(ActionError::InvalidInput);
            }
            return Self::from_items(&request.items, request.extended);
        }
        if !request.items.is_empty() {
            return Err(ActionError::InvalidInput);
        }
        Ok(Self {
            kind,
            extended: request.extended,
            items: vec![(decode_path(request.path.as_ref())?, kind)],
        })
    }

    pub(super) fn from_items(targets: &[ItemTarget], extended: bool) -> Result<Self, ActionError> {
        let mut items = Vec::with_capacity(targets.len());
        for item in targets {
            let kind = match item.kind() {
                ItemKind::File => MenuKind::File,
                ItemKind::Folder => MenuKind::Folder,
                ItemKind::Unspecified => return Err(ActionError::InvalidInput),
            };
            items.push((decode_path(item.path.as_ref())?, kind));
        }
        let kind = match items.as_slice() {
            [] => return Err(ActionError::InvalidInput),
            [(_, kind)] => *kind,
            _ => MenuKind::Selection,
        };
        Ok(Self {
            kind,
            extended,
            items,
        })
    }

    pub(super) fn single_path(&self) -> Option<&Path> {
        match self.items.as_slice() {
            [(path, _)] => Some(path),
            _ => None,
        }
    }

    pub(super) fn spans_folders(&self) -> bool {
        if self.items.len() < 2 {
            return false;
        }
        let parent = self.items[0].0.parent();
        parent.is_none()
            || self.items[1..]
                .iter()
                .any(|(path, _)| path.parent() != parent)
    }

    pub(super) fn item_array(&self) -> windows::core::Result<IShellItemArray> {
        crate::platform::items::item_array(self.items.iter().map(|(path, _)| path.as_path()))
    }
}
