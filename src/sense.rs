// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! SCSI sense data, fixed (0x70, 0x71) and descriptor (0x72, 0x73) format.

use std::fmt;

/// Sense key, additional sense code and qualifier of a CHECK CONDITION.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sense {
    /// The sense key (0 to 15).
    pub key: u8,
    /// Additional sense code.
    pub asc: u8,
    /// Additional sense code qualifier.
    pub ascq: u8,
}

/// Sense keys the drive layer tests for.
pub mod key {
    /// No sense.
    pub const NO_SENSE: u8 = 0x0;
    /// Recovered error.
    pub const RECOVERED: u8 = 0x1;
    /// The drive is not ready (no medium, becoming ready).
    pub const NOT_READY: u8 = 0x2;
    /// A medium error.
    pub const MEDIUM_ERROR: u8 = 0x3;
    /// A hardware error.
    pub const HARDWARE_ERROR: u8 = 0x4;
    /// The command or its parameters are not valid.
    pub const ILLEGAL_REQUEST: u8 = 0x5;
    /// Media changed or the bus was reset.
    pub const UNIT_ATTENTION: u8 = 0x6;
    /// Writing to protected media.
    pub const DATA_PROTECT: u8 = 0x7;
    /// A blank sector was read.
    pub const BLANK_CHECK: u8 = 0x8;
}

impl Sense {
    /// A sense value from its three parts.
    pub const fn new(key: u8, asc: u8, ascq: u8) -> Self {
        Self { key, asc, ascq }
    }

    /// Parses sense bytes. Only the bytes the drive transferred are passed; a response too short for
    /// its format, or of an unknown format, is `None`.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let format = bytes.first()? & 0x7f;
        match format {
            0x70 | 0x71 => {
                let key = bytes.get(2)? & 0x0f;
                // Additional length (byte 7) says how much follows byte 7; the code is at 12 and 13.
                let extra = usize::from(*bytes.get(7).unwrap_or(&0));
                let (asc, ascq) = if extra >= 6 && bytes.len() >= 14 {
                    (bytes[12], bytes[13])
                } else {
                    (0, 0)
                };
                Some(Self { key, asc, ascq })
            }
            0x72 | 0x73 => Some(Self {
                key: bytes.get(1)? & 0x0f,
                asc: *bytes.get(2)?,
                ascq: *bytes.get(3)?,
            }),
            _ => None,
        }
    }

    /// The 18-byte fixed-format encoding (the emulated drive answers with it).
    pub fn to_fixed(self) -> [u8; 18] {
        let mut b = [0u8; 18];
        b[0] = 0x70;
        b[2] = self.key & 0x0f;
        b[7] = 10;
        b[12] = self.asc;
        b[13] = self.ascq;
        b
    }

    /// A short name for the codes this layer meets, or `None` for the rest.
    pub fn describe(self) -> Option<&'static str> {
        Some(match (self.key, self.asc, self.ascq) {
            (_, 0x3a, _) => "no disc in the drive",
            (_, 0x04, 0x01) => "the drive is becoming ready",
            (_, 0x04, 0x04) => "the drive is formatting",
            (_, 0x04, 0x07) => "an operation is in progress",
            (_, 0x04, 0x08) => "a long write is in progress",
            (_, 0x04, _) => "the drive is not ready",
            (_, 0x20, 0x00) => "the drive does not know this command",
            (_, 0x21, 0x00) => "the address is outside the disc",
            (_, 0x21, 0x02) => "the address is not where the drive can write next",
            (_, 0x24, 0x00) => "a field of the command is not valid",
            (_, 0x27, 0x00) => "the disc is write protected",
            (_, 0x28, 0x00) => "the disc was changed",
            (_, 0x29, _) => "the drive was reset",
            (_, 0x30, 0x01) => "the disc has a format the drive cannot read",
            (_, 0x30, 0x05) => "the drive cannot write this disc",
            (_, 0x30, _) => "the drive cannot use this disc",
            (_, 0x53, 0x02) => "removal of the disc is prevented",
            (_, 0x57, 0x00) => "the disc's table of contents cannot be read",
            (_, 0x64, 0x00) => "this part of the disc cannot be written that way",
            (_, 0x72, _) => "the session cannot be closed or written",
            (_, 0x73, 0x00) => "a power calibration area problem",
            (_, 0x73, _) => "a problem writing the disc's control data",
            _ => return None,
        })
    }

    /// True when the drive says to try again: it is becoming ready or a long operation runs.
    pub fn is_busy(self) -> bool {
        self.key == key::NOT_READY
            && self.asc == 0x04
            && matches!(self.ascq, 0x01 | 0x04 | 0x07 | 0x08 | 0x00)
    }

    /// True when there is no disc in the drive.
    pub fn is_no_medium(self) -> bool {
        self.asc == 0x3a
    }
}

impl fmt::Display for Sense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.describe() {
            Some(text) => write!(
                f,
                "{text} (sense {:x}/{:02x}/{:02x})",
                self.key, self.asc, self.ascq
            ),
            None => write!(f, "sense {:x}/{:02x}/{:02x}", self.key, self.asc, self.ascq),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_and_descriptor_forms() {
        let s = Sense::new(5, 0x21, 2);
        assert_eq!(Sense::parse(&s.to_fixed()), Some(s));
        assert_eq!(
            Sense::parse(&[0x72, 0x05, 0x24, 0x00, 0, 0, 0, 0]),
            Some(Sense::new(5, 0x24, 0))
        );
        assert_eq!(
            Sense::parse(&[0xf0, 0, 6, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x28, 0, 0, 0, 0, 0]),
            Some(Sense::new(6, 0x28, 0))
        );
    }

    #[test]
    fn short_or_unknown_sense_is_none_or_codeless() {
        assert_eq!(Sense::parse(&[]), None);
        assert_eq!(Sense::parse(&[0x70]), None);
        assert_eq!(Sense::parse(&[0x70, 0, 5]), Some(Sense::new(5, 0, 0)));
        assert_eq!(Sense::parse(&[0x72, 5, 0x21]), None);
        assert_eq!(Sense::parse(&[0x41, 0, 5, 0]), None);
        // A length that claims a code the bytes do not carry.
        assert_eq!(
            Sense::parse(&[0x70, 0, 5, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x21]),
            Some(Sense::new(5, 0, 0))
        );
    }
}
