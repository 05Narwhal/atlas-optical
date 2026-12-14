// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! macOS: **not written.** A pass-through on macOS goes through IOKit's SCSI task user-client
//! interface (`IOSCSITaskDeviceInterface`), which needs a COM-style plug-in interface from C and a
//! Mac to run it on; this crate has had neither. [`MacTransport::open`] therefore always says
//! `Unsupported`, so a caller that asks for a drive gets a plain error and the rest of the crate
//! (the emulated drive, the media rules, the burn session) builds and tests the same everywhere.

use std::io;
use std::time::Duration;

use crate::transport::{Completion, Data, Transport};

/// Placeholder for the IOKit transport; it cannot be opened.
#[derive(Debug)]
pub struct MacTransport {
    _private: (),
}

impl MacTransport {
    /// Always `Unsupported`: see the module.
    pub fn open(_path: &str, _write: bool) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the macOS optical transport is not written yet",
        ))
    }
}

impl Transport for MacTransport {
    fn execute(&self, _cdb: &[u8], _data: Data<'_>, _timeout: Duration) -> io::Result<Completion> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the macOS optical transport is not written yet",
        ))
    }
}
