// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Linux: `SG_IO` on `/dev/sr0` (or any SCSI block device, `/dev/sdX`).
//!
//! The one system call is `ioctl(fd, SG_IO, &mut sg_io_hdr)`. The header's layout and the constants
//! are those of the SCSI-generic documentation (the "SCSI-Generic-HOWTO" and the `sg3_utils` pages),
//! not of any source. Whether a plain user may open the node for writing is the system's answer:
//! the usual rule is membership of the `cdrom` group, which [`LinuxTransport::open`] reports as
//! `PermissionDenied`.

#![allow(unsafe_code)]

use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

use crate::transport::{Completion, Data, Transport};

/// The ioctl number of `SG_IO`.
const SG_IO: libc::c_ulong = 0x2285;
/// `interface_id` of every v3 header: the character 'S'.
const INTERFACE_ID: libc::c_int = 0x53;
const SG_DXFER_NONE: libc::c_int = -1;
const SG_DXFER_TO_DEV: libc::c_int = -2;
const SG_DXFER_FROM_DEV: libc::c_int = -3;
/// The sense bytes asked for.
const SENSE: usize = 32;

/// `sg_io_hdr_t` of the sg driver's version 3 interface.
#[repr(C)]
struct SgIoHdr {
    interface_id: libc::c_int,
    dxfer_direction: libc::c_int,
    cmd_len: u8,
    mx_sb_len: u8,
    iovec_count: u16,
    dxfer_len: libc::c_uint,
    dxferp: *mut libc::c_void,
    cmdp: *mut u8,
    sbp: *mut u8,
    timeout: libc::c_uint,
    flags: libc::c_uint,
    pack_id: libc::c_int,
    usr_ptr: *mut libc::c_void,
    status: u8,
    masked_status: u8,
    msg_status: u8,
    sb_len_wr: u8,
    host_status: u16,
    driver_status: u16,
    resid: libc::c_int,
    duration: libc::c_uint,
    info: libc::c_uint,
}

/// A drive opened for SCSI pass-through.
pub struct LinuxTransport {
    fd: OwnedFd,
    max_transfer: usize,
}

impl LinuxTransport {
    /// Opens the device node. `write` asks for write access, which writing commands need (a
    /// read-only open is enough for INQUIRY, GET CONFIGURATION and READ CAPACITY). The node is
    /// opened non-blocking so that an empty drive does not hold the call.
    pub fn open(path: &str, write: bool) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        Ok(Self {
            fd: file.into(),
            max_transfer: 64 * 1024,
        })
    }

    /// The most bytes one command moves (a multiple of 2048); the device's `max_sectors_kb` is the bound.
    pub fn with_max_transfer(mut self, bytes: usize) -> Self {
        self.max_transfer = (bytes / 2048).max(1) * 2048;
        self
    }
}

impl Transport for LinuxTransport {
    fn execute(&self, cdb: &[u8], mut data: Data<'_>, timeout: Duration) -> io::Result<Completion> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a command block is 1 to 16 bytes",
            ));
        }
        let (direction, len, buffer): (_, usize, *mut libc::c_void) = match &mut data {
            Data::None => (SG_DXFER_NONE, 0, std::ptr::null_mut()),
            Data::In(b) => (SG_DXFER_FROM_DEV, b.len(), b.as_mut_ptr().cast()),
            // The kernel only reads from this buffer for a data-out command; the header's pointer
            // type is `*mut` all the same.
            Data::Out(b) => (SG_DXFER_TO_DEV, b.len(), b.as_ptr().cast_mut().cast()),
        };
        let len32 = u32::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "transfer too large"))?;
        let mut cdb_copy = [0u8; 16];
        cdb_copy[..cdb.len()].copy_from_slice(cdb);
        let mut sense = [0u8; SENSE];
        let ms = timeout.as_millis().clamp(1000, u128::from(u32::MAX - 1)) as u32;
        let mut hdr = SgIoHdr {
            interface_id: INTERFACE_ID,
            dxfer_direction: direction,
            cmd_len: cdb.len() as u8,
            mx_sb_len: SENSE as u8,
            iovec_count: 0,
            dxfer_len: len32,
            dxferp: buffer,
            cmdp: cdb_copy.as_mut_ptr(),
            sbp: sense.as_mut_ptr(),
            timeout: ms,
            flags: 0,
            pack_id: 0,
            usr_ptr: std::ptr::null_mut(),
            status: 0,
            masked_status: 0,
            msg_status: 0,
            sb_len_wr: 0,
            host_status: 0,
            driver_status: 0,
            resid: 0,
            duration: 0,
            info: 0,
        };
        // SAFETY: `hdr` is a live, fully initialised `sg_io_hdr_t`; `cmdp` points at 16 live bytes
        // (`cmd_len` of them are read), `sbp` at `mx_sb_len` live writable bytes, and `dxferp` at
        // `dxfer_len` bytes of the caller's slice (or is null with length 0), all of which outlive
        // the call; the fd is open for the whole call. The call is synchronous: the kernel is done
        // with every pointer when it returns.
        let rc = unsafe { libc::ioctl(self.fd.as_raw_fd(), SG_IO as _, &mut hdr as *mut SgIoHdr) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        // A failure below the SCSI layer is a failure of the transport, not a drive answer: the
        // host adapter's status (a timeout, a reset, a bus error) and the driver's, whose low
        // nibble is 0 (fine) or 8 (the sense data is valid).
        if hdr.host_status != 0 {
            let kind = if hdr.host_status == 3 {
                io::ErrorKind::TimedOut
            } else {
                io::ErrorKind::Other
            };
            return Err(io::Error::new(
                kind,
                format!("SCSI host status {:#06x}", hdr.host_status),
            ));
        }
        let driver = hdr.driver_status & 0x0f;
        if driver != 0 && driver != 8 {
            return Err(io::Error::other(format!(
                "SCSI driver status {:#06x}",
                hdr.driver_status
            )));
        }
        // What the system says it moved, never more than the buffer holds.
        let resid = usize::try_from(hdr.resid).unwrap_or(0).min(len);
        let moved = len - resid;
        let valid = usize::from(hdr.sb_len_wr).min(SENSE);
        let sense = if hdr.status == 2 {
            sense[..valid].to_vec()
        } else {
            Vec::new()
        };
        Ok(Completion {
            status: hdr.status,
            sense,
            transferred: moved,
        })
    }

    fn max_transfer(&self) -> usize {
        self.max_transfer
    }
}
