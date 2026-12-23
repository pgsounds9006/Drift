use std::borrow::Cow;

use crate::v1::{Location, PathValue, location::Kind, path_value::Representation};

impl From<PathValue> for Location {
    fn from(value: PathValue) -> Self {
        Self {
            kind: Some(Kind::Path(value)),
        }
    }
}

impl Location {
    pub fn trash() -> Self {
        Self {
            kind: Some(Kind::Trash(crate::v1::Empty {})),
        }
    }

    pub fn is_trash(&self) -> bool {
        matches!(self.kind, Some(Kind::Trash(_)))
    }

    /// Keep old event logs readable without making new producers use that codec.
    #[allow(deprecated)]
    pub fn path_value(&self) -> Option<Cow<'_, PathValue>> {
        match self.kind.as_ref()? {
            Kind::Path(value) => Some(Cow::Borrowed(value)),
            Kind::LegacyUnitsLe(bytes) => {
                Some(Cow::Owned(Representation::UnitsLe(bytes.clone()).into()))
            }
            Kind::Trash(_) => None,
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.is_trash() || self.path_value().is_some_and(|v| v.valid())
    }
}
