//! Shared wire types and lossless path validation for both ends of Drift IPC.
#![forbid(unsafe_code)]

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/drift.v1.rs"));

    /// Applies to both the stored shortcut layout and the public sidebar tree.
    pub const MAX_LOCATION_GROUP_DEPTH: usize = 32;
}

mod resource;

use v1::{PathValue, TabRef, path_value::Representation};

/// A tab is only addressable during the lifetime of its window. The ordinal
/// in the tab strip and the displayed location are deliberately not part of it.
impl TabRef {
    pub const COLLECTION: &'static str = "drift://tabs";
    pub const TEMPLATE: &'static str = "drift://tabs/{id}";

    pub(crate) fn valid_window(window: &str) -> bool {
        window.len() == 32
            && window
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    pub fn valid(&self) -> bool {
        self.tab_id != 0 && Self::valid_window(&self.window_id)
    }

    pub fn checked(window: &str, tab_id: u64) -> Option<Self> {
        (tab_id != 0 && Self::valid_window(window)).then(|| Self {
            window_id: window.into(),
            tab_id,
        })
    }

    pub fn from_uri(text: &str) -> Option<Self> {
        let key = text.strip_prefix(Self::COLLECTION)?.strip_prefix('/')?;
        let (window, digits) = key.split_once('-')?;
        if digits.len() > 20 || !matches!(digits.as_bytes().first(), Some(b'1'..=b'9')) {
            return None;
        }
        Self::checked(window, digits.parse().ok()?)
    }

    pub fn key(&self) -> String {
        format!("{}-{}", self.window_id, self.tab_id)
    }

    pub fn uri(&self) -> String {
        format!("{}/{}", Self::COLLECTION, self.key())
    }
}

impl From<Representation> for PathValue {
    fn from(value: Representation) -> Self {
        Self {
            representation: Some(value),
        }
    }
}

fn valid_units(bytes: &[u8]) -> bool {
    let (units, remainder) = bytes.as_chunks::<2>();
    !units.is_empty() && remainder.is_empty() && !units.contains(&[0, 0])
}

impl PathValue {
    pub fn valid(&self) -> bool {
        match self.representation.as_ref() {
            Some(Representation::Text(s)) => !s.is_empty() && !s.contains('\0'),
            Some(Representation::Octets(bytes)) => !bytes.is_empty() && !bytes.contains(&0),
            Some(Representation::UnitsLe(bytes)) => valid_units(bytes),
            None => false,
        }
    }
}
