use crate::v1::{ActionError, ActionResult, Empty, MenuBitmap, MenuPage, action_result::Outcome};

impl MenuBitmap {
    pub const MAX_EDGE: u32 = 64;

    pub fn valid(&self) -> bool {
        (1..=Self::MAX_EDGE).contains(&self.width)
            && (1..=Self::MAX_EDGE).contains(&self.height)
            && self.rgba.len() == (self.width * self.height * 4) as usize
    }
}

impl MenuPage {
    pub fn failed(request_id: u64, reason: ActionError) -> Self {
        Self {
            request_id,
            items: Vec::new(),
            pending: false,
            failure: Some(reason.into()),
        }
    }
}

impl ActionResult {
    pub fn completed() -> Self {
        Self {
            outcome: Some(Outcome::Completed(Empty {})),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            outcome: Some(Outcome::Cancelled(Empty {})),
        }
    }

    pub fn failed(reason: ActionError) -> Self {
        Self {
            outcome: Some(Outcome::Failed(reason.into())),
        }
    }

    pub fn failure(&self) -> Option<ActionError> {
        match self.outcome {
            Some(Outcome::Completed(_) | Outcome::Cancelled(_)) => None,
            Some(Outcome::Failed(code)) => Some(ActionError::try_from(code).unwrap_or_default()),
            None => Some(ActionError::Interrupted),
        }
    }
}
