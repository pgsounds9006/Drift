//! Shared wire types and lossless path validation for both ends of Drift IPC.
#![forbid(unsafe_code)]

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/drift.v1.rs"));
}

use v1::{PathValue, path_value::Representation};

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
