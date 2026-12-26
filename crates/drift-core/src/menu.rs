use crate::v1::{
    ActionError, Empty, ItemTarget, MenuBitmap, MenuItem, MenuKind, MenuPage, MenuRequest,
    PathValue, menu_page::Phase,
};
use std::collections::HashSet;

impl MenuRequest {
    pub fn checked_kind(&self) -> Result<MenuKind, ActionError> {
        let kind = self.kind();
        let valid = match kind {
            MenuKind::Unspecified => false,
            MenuKind::Selection => {
                self.path.is_none()
                    && self.items.len() >= 2
                    && self.items.iter().all(ItemTarget::valid)
            }
            _ => self.items.is_empty() && self.path.as_ref().is_some_and(PathValue::valid),
        };
        if self.request_id != 0 && valid {
            Ok(kind)
        } else {
            Err(ActionError::InvalidInput)
        }
    }
}

impl MenuBitmap {
    pub const MAX_EDGE: u32 = 64;

    pub fn valid(&self) -> bool {
        (1..=Self::MAX_EDGE).contains(&self.width)
            && (1..=Self::MAX_EDGE).contains(&self.height)
            && self.rgba.len() == (self.width * self.height * 4) as usize
    }
}

impl MenuPage {
    pub fn progress(request_id: u64, items: Vec<MenuItem>) -> Self {
        Self {
            request_id,
            items,
            phase: Some(Phase::Progress(Empty {})),
        }
    }

    pub fn finished(request_id: u64, items: Vec<MenuItem>, failure: Option<ActionError>) -> Self {
        let phase = match failure {
            Some(reason) => Phase::Failure(reason.into()),
            None => Phase::Complete(Empty {}),
        };
        Self {
            request_id,
            items,
            phase: Some(phase),
        }
    }

    pub fn failed(request_id: u64, reason: ActionError) -> Self {
        Self::finished(request_id, vec![], Some(reason))
    }

    pub fn is_pending(&self) -> bool {
        matches!(self.phase, Some(Phase::Progress(_)))
    }

    pub fn failure(&self) -> Option<ActionError> {
        match self.phase {
            Some(Phase::Failure(code)) => Some(ActionError::from_failure(code)),
            Some(_) => None,
            None => Some(ActionError::Interrupted),
        }
    }

    pub fn valid_for(&self, request_id: u64) -> bool {
        if request_id == 0 || self.request_id != request_id || self.phase.is_none() {
            return false;
        }
        let mut tokens = HashSet::with_capacity(self.items.len());
        let mut slots = HashSet::new();
        self.items.iter().all(|item| {
            let Some(choice) = item.choice else {
                return false;
            };
            if choice.request_id != request_id
                || choice.token == 0
                || !tokens.insert(choice.token)
                || (item.provisional && !self.is_pending())
            {
                return false;
            }
            match item.preview_slot {
                0 => true,
                slot if item.submenu || !slots.insert(slot) => false,
                slot if item.provisional => !item.enabled && choice.token == slot,
                slot => item.enabled && choice.token != slot,
            }
        })
    }
}
