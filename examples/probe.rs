// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Read-only look at a drive: `probe \\.\CdRom0` (Windows) or `probe /dev/sr0` (Linux; macOS has no transport). Sends
//! INQUIRY, GET CONFIGURATION, READ DISC INFORMATION, READ TRACK INFORMATION and READ CAPACITY and
//! prints what came back; never a write command. A second argument `rw` opens the handle with
//! write access (SPTD needs it), still sending read-only commands.

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::sync::Arc;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: probe <device path>");
        std::process::exit(2);
    };
    #[cfg(windows)]
    let transport = match atlas_optical::transport::windows::WindowsTransport::open(
        &path,
        std::env::args().nth(2).as_deref() == Some("rw"),
    ) {
        Ok(t) => Arc::new(t),
        Err(e) => {
            println!("open {path} read-only: {e}");
            std::process::exit(1);
        }
    };
    #[cfg(target_os = "linux")]
    let transport = match atlas_optical::transport::linux::LinuxTransport::open(
        &path,
        std::env::args().nth(2).as_deref() == Some("rw"),
    ) {
        Ok(t) => Arc::new(t),
        Err(e) => {
            println!("open {path}: {e}");
            std::process::exit(1);
        }
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let transport: Arc<dyn atlas_optical::Transport> = {
        eprintln!("no transport on this system yet: {path}");
        std::process::exit(2);
    };
    let drive = atlas_optical::Drive::new(transport);
    println!("inquiry: {:?}", drive.inquiry());
    println!("ready: {:?}", drive.ready());
    match drive.configuration() {
        Ok(c) => println!(
            "current profile {:#06x}, writer {}, blocking {:?}, {} features, profiles {:?}",
            c.current_profile,
            c.is_writer(),
            c.blocking(),
            c.features.len(),
            c.profiles()
        ),
        Err(e) => println!("get configuration: {e}"),
    }
    println!("state: {:?}", drive.state());
    println!("capacity: {:?}", drive.capacity());
}
