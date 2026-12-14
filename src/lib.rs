// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Talk to CD, DVD and Blu-ray drives with the MMC command set of the T10 MMC-6 draft.
//!
//! * [`Transport`] sends one command block and returns status, sense and the bytes moved. The
//!   platform transports are `IOCTL_SCSI_PASS_THROUGH_DIRECT` (Windows), `SG_IO` (Linux) and
//!   IOKit's SCSI task interface (macOS); the emulated drive ([`emu`], feature `testkit`) is a
//!   transport too, so tests exercise the same command blocks and parsers a real drive would.
//! * [`mmc`] builds the command blocks and parses the answers. Every answer is hostile: a parser sees
//!   only the bytes the drive moved and clamps each length it reads to them.
//! * [`Drive`] is one drive: its state ([`DriveState`]: what disc, blank or appendable, how much
//!   room), reading as a [`atlas_fs_core::io::block::BlockSource`], writing whole blocks, syncing,
//!   closing, locking the tray.
//! * [`Media`] says how each disc takes writes: write-once media in order at the next writable
//!   address, rewritable media in aligned units.
//!
//! Nothing here writes unless the caller calls [`Drive::write`]; opening a drive and reading its
//! state sends read-only commands.

pub mod burn;
pub mod drive;
#[cfg(feature = "testkit")]
pub mod emu;
pub mod error;
pub mod media;
pub mod mmc;
pub mod sense;
pub mod transport;

pub use burn::{BurnOptions, BurnReport, burn, prepare};
pub use drive::{Drive, DriveSource, DriveState, DriveTarget, Ready};
pub use error::{Error, Result};
pub use media::{Media, WriteModel};
pub use sense::Sense;
pub use transport::{Completion, Data, Transport};

/// The fuzz target's body: runs every answer parser over arbitrary bytes.
#[cfg(feature = "fuzzing")]
pub fn fuzz_parsers(data: &[u8]) {
    mmc::parse_everything(data);
}
