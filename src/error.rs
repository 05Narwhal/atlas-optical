// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Errors of the drive layer.

use std::fmt;
use std::io;

use crate::sense::Sense;

/// What went wrong talking to a drive.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The system call failed, or the drive went away.
    Transport(io::Error),
    /// The drive answered CHECK CONDITION to the command with this opcode.
    Check {
        /// The command's operation code.
        opcode: u8,
        /// The sense data the drive gave back.
        sense: Sense,
    },
    /// The drive answered a SCSI status other than GOOD and CHECK CONDITION (BUSY, RESERVATION CONFLICT).
    Status {
        /// The command's operation code.
        opcode: u8,
        /// The SCSI status byte.
        status: u8,
    },
    /// A response did not have the shape the command's definition gives it.
    Malformed(&'static str),
    /// The drive or media cannot do this.
    Unsupported(&'static str),
    /// The caller's arguments are wrong (an unaligned write, a length that is not whole sectors).
    InvalidArgument(&'static str),
    /// The drive did not become ready (or finish) within the bound.
    Timeout(&'static str),
    /// A burn's data is not where the drive will put it: the plan was made for another address, or
    /// the drive moved the next writable address (padding the last write unit when it flushed).
    Misaligned {
        /// The block the plan wants to write next.
        wanted: u64,
        /// The block the drive says it will write next.
        next: u64,
    },
}

/// The result of a drive operation.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(e) => write!(f, "the drive could not be reached: {e}"),
            Self::Check { opcode, sense } => {
                write!(f, "the drive refused command {opcode:#04x}: {sense}")
            }
            Self::Status { opcode, status } => {
                write!(
                    f,
                    "the drive answered command {opcode:#04x} with status {status:#04x}"
                )
            }
            Self::Malformed(what) => write!(f, "the drive's answer was malformed: {what}"),
            Self::Unsupported(what) => write!(f, "not supported by this drive or disc: {what}"),
            Self::InvalidArgument(what) => write!(f, "invalid request: {what}"),
            Self::Timeout(what) => write!(f, "timed out waiting for the drive: {what}"),
            Self::Misaligned { wanted, next } => write!(
                f,
                "the commit is at block {wanted}, but the drive's next writable address is {next} after the flush: the plan is not aligned to the media's write unit"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Transport(e)
    }
}

impl From<Error> for atlas_fs_core::error::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Unsupported(what) => atlas_fs_core::error::Error::unsupported(what),
            Error::Transport(io) if io.kind() == std::io::ErrorKind::PermissionDenied => {
                atlas_fs_core::error::Error::AccessDenied {
                    context: atlas_fs_core::error::IoContext::Path {
                        op: "opening",
                        path: "optical drive".into(),
                    },
                }
            }
            Error::Transport(io) => atlas_fs_core::error::Error::io(
                atlas_fs_core::error::IoContext::Path {
                    op: "talking to",
                    path: "optical drive".into(),
                },
                io,
            ),
            other => atlas_fs_core::error::Error::io(
                atlas_fs_core::error::IoContext::Path {
                    op: "talking to",
                    path: "optical drive".into(),
                },
                io::Error::other(other.to_string()),
            ),
        }
    }
}
