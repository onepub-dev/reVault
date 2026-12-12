//! Format 6's authenticated suite registry. Never repurpose an assigned ID.
//! The CLI does not accept algorithm selections. A new suite needs explicit
//! readers, writers, migration tests and a compatible release line.
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u16)]
pub(crate) enum Suite {
    // Original development archives authenticated the suite only in the header.
    Original = 1,
    // Same hybrid primitives, plus signed suite IDs and versioned Argon2 slots.
    #[default]
    Bound = 2,
}

impl Suite {
    pub(crate) const SHIFT: u32 = 9;
    pub(crate) const MODE_MASK: u16 = (1 << Self::SHIFT) - 1;

    pub(crate) fn from_header(bits: u16) -> Result<Self> {
        match bits >> Self::SHIFT {
            1 => Ok(Self::Original),
            2 => Ok(Self::Bound),
            id => Err(Error::InvalidOperation(format!(
                "Unsupported format 6 cryptographic suite {id}. Upgrade reVault to a compatible version. Downgrade is not supported."
            ))),
        }
    }

    pub(crate) fn header_bits(self) -> u16 {
        (self as u16) << Self::SHIFT
    }

    pub(crate) fn needs_migration(self) -> bool {
        self != Self::default()
    }
}
