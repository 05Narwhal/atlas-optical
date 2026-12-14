// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The one thing a platform has to give: send a command block, move data, get the status and sense back.

use std::io;
use std::time::Duration;

/// The data stage of a command.
#[derive(Debug)]
pub enum Data<'a> {
    /// No data.
    None,
    /// The drive fills this buffer.
    In(&'a mut [u8]),
    /// The drive takes this buffer.
    Out(&'a [u8]),
}

/// What a command came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// SCSI status: 0 GOOD, 2 CHECK CONDITION, 8 BUSY, 0x18 RESERVATION CONFLICT.
    pub status: u8,
    /// Sense bytes, as many as the transport returned (at most 32).
    pub sense: Vec<u8>,
    /// Bytes actually moved in the data stage. A transport reports what the system says it moved
    /// (SG_IO `resid`, SPTD `DataTransferLength`), and the parsers see only that many bytes.
    pub transferred: usize,
}

impl Completion {
    /// GOOD, with `transferred` bytes moved.
    pub fn good(transferred: usize) -> Self {
        Self {
            status: 0,
            sense: Vec::new(),
            transferred,
        }
    }
}

/// A SCSI command pipe to one drive. Implementations: SPTD on Windows, SG_IO on Linux, IOKit's task
/// interface on macOS (`transport`), and the emulated drive (`emu`, feature `testkit`).
pub trait Transport: Send + Sync {
    /// Runs one command and waits for it. `cdb` is 6, 10, 12 or 16 bytes. A failure of the system
    /// call is an `Err`; a drive that answers CHECK CONDITION is an `Ok` with its status and sense.
    fn execute(&self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> io::Result<Completion>;

    /// The most bytes one command may move (a multiple of 2048). Larger transfers are split.
    fn max_transfer(&self) -> usize {
        64 * 1024
    }
}

/// Windows pass-through on `\\.\CdRomN`.
#[cfg(windows)]
pub mod windows;

/// Linux pass-through on `/dev/sr*` (or a SCSI disk) with `SG_IO`.
#[cfg(target_os = "linux")]
pub mod linux;

/// macOS: not written yet, see the module.
#[cfg(target_os = "macos")]
pub mod macos;
