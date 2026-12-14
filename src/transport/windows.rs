// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Windows: `IOCTL_SCSI_PASS_THROUGH_DIRECT` on `\\.\CdRomN` (or a drive letter, `\\.\E:`).
//!
//! The only FFI is the one `DeviceIoControl` call in [`WindowsTransport::execute`] and the handle's
//! open and close. Whether a plain user may open the drive for writing is measured, not assumed:
//! [`WindowsTransport::open`] takes the access it should ask for and reports the system's refusal.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::Storage::IscsiDisc::{
    IOCTL_SCSI_PASS_THROUGH_DIRECT, SCSI_IOCTL_DATA_IN, SCSI_IOCTL_DATA_OUT,
    SCSI_IOCTL_DATA_UNSPECIFIED, SCSI_PASS_THROUGH_DIRECT,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::transport::{Completion, Data, Transport};

/// What the adapter may demand of a buffer's address; most want 512 or less, a few a page.
const ALIGN: usize = 4096;
/// The sense bytes asked for.
const SENSE: usize = 32;

#[repr(C)]
struct WithSense {
    sptd: SCSI_PASS_THROUGH_DIRECT,
    filler: u32,
    sense: [u8; SENSE],
}

/// A drive opened for SCSI pass-through.
pub struct WindowsTransport {
    handle: HANDLE,
    max_transfer: usize,
    /// The bounce buffer of a transfer whose caller's buffer is not 4096-aligned, kept between
    /// commands so that one is not allocated and zeroed for each (a drive takes one command at a time).
    bounce: Mutex<Vec<u8>>,
}

// SAFETY: a Windows file handle may be used from any thread; DeviceIoControl on one handle from
// several threads is allowed (each call is synchronous and has its own buffers).
unsafe impl Send for WindowsTransport {}
// SAFETY: as above; the struct holds nothing mutable.
unsafe impl Sync for WindowsTransport {}

impl WindowsTransport {
    /// Opens `path` (`\\.\CdRom0`, `\\.\E:`). `write` asks for write access too, which writing
    /// commands need; a read-only open is enough for INQUIRY, GET CONFIGURATION and READ CAPACITY.
    pub fn open(path: &str, write: bool) -> io::Result<Self> {
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let access = if write {
            GENERIC_READ | GENERIC_WRITE
        } else {
            GENERIC_READ
        };
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; the other
        // arguments are plain values or null as CreateFileW documents.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle,
            max_transfer: 64 * 1024,
            bounce: Mutex::new(Vec::new()),
        })
    }

    /// The most bytes one command moves (a multiple of 2048); the adapter's own limit is the bound.
    pub fn with_max_transfer(mut self, bytes: usize) -> Self {
        self.max_transfer = (bytes / 2048).max(1) * 2048;
        self
    }
}

impl Drop for WindowsTransport {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW and is closed once, here.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

impl Transport for WindowsTransport {
    fn execute(&self, cdb: &[u8], mut data: Data<'_>, timeout: Duration) -> io::Result<Completion> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a command block is 1 to 16 bytes",
            ));
        }
        let (direction, len) = match &data {
            Data::None => (SCSI_IOCTL_DATA_UNSPECIFIED, 0usize),
            Data::In(b) => (SCSI_IOCTL_DATA_IN, b.len()),
            Data::Out(b) => (SCSI_IOCTL_DATA_OUT, b.len()),
        };
        let len32 = u32::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "transfer too large"))?;
        // The drive's buffer: the caller's when it is aligned, else a bounce copy.
        let mut at = 0usize;
        let direct = match &data {
            Data::In(b) => (b.as_ptr() as usize).is_multiple_of(ALIGN),
            Data::Out(b) => (b.as_ptr() as usize).is_multiple_of(ALIGN),
            Data::None => true,
        };
        let mut kept = if direct {
            None
        } else {
            Some(self.bounce.lock().unwrap_or_else(PoisonError::into_inner))
        };
        let mut none: Vec<u8> = Vec::new();
        let bounce: &mut Vec<u8> = match kept.as_mut() {
            Some(guard) => guard,
            None => &mut none,
        };
        if !direct {
            if bounce.len() < len + ALIGN {
                bounce.resize(len + ALIGN, 0);
            }
            at = (ALIGN - bounce.as_ptr() as usize % ALIGN) % ALIGN;
            if let Data::Out(b) = &data {
                bounce[at..at + len].copy_from_slice(b);
            }
        }
        // The pointer the drive fills comes from a mutable borrow; the one it only reads (`Out`)
        // is a shared slice's pointer cast to the API's `*mut`, and the driver does not write
        // through it for a data-out command.
        let buffer: *mut c_void = match &mut data {
            Data::None => std::ptr::null_mut(),
            _ if !direct => bounce[at..].as_mut_ptr().cast(),
            Data::In(b) => b.as_mut_ptr().cast(),
            Data::Out(b) => b.as_ptr().cast_mut().cast(),
        };

        let mut cmd = WithSense {
            // SAFETY: SCSI_PASS_THROUGH_DIRECT is plain data; all zeros is a valid value.
            sptd: unsafe { std::mem::zeroed() },
            filler: 0,
            sense: [0; SENSE],
        };
        cmd.sptd.Length = size_of::<SCSI_PASS_THROUGH_DIRECT>() as u16;
        cmd.sptd.CdbLength = cdb.len() as u8;
        cmd.sptd.SenseInfoLength = SENSE as u8;
        cmd.sptd.DataIn = direction as u8;
        cmd.sptd.DataTransferLength = len32;
        cmd.sptd.TimeOutValue = timeout.as_secs().clamp(1, u64::from(u32::MAX)) as u32;
        cmd.sptd.DataBuffer = buffer;
        cmd.sptd.SenseInfoOffset = offset_of!(WithSense, sense) as u32;
        cmd.sptd.Cdb[..cdb.len()].copy_from_slice(cdb);

        let mut returned = 0u32;
        // SAFETY: `cmd` is a live, correctly laid out SCSI_PASS_THROUGH_DIRECT followed by its
        // sense buffer, used as both the input and the output buffer with its true size; the data
        // buffer is `len` bytes (the caller's slice or `bounce`) and stays alive and unmoved until
        // the call returns; the handle is open; no overlapped I/O is requested.
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_SCSI_PASS_THROUGH_DIRECT,
                std::ptr::addr_of_mut!(cmd).cast(),
                size_of::<WithSense>() as u32,
                std::ptr::addr_of_mut!(cmd).cast(),
                size_of::<WithSense>() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // What the system says it moved, never more than the buffer holds.
        let moved = (cmd.sptd.DataTransferLength as usize).min(len);
        if !direct && let Data::In(b) = data {
            b[..moved].copy_from_slice(&bounce[at..at + moved]);
        }
        let sense = if cmd.sptd.ScsiStatus == 2 {
            cmd.sense.to_vec()
        } else {
            Vec::new()
        };
        Ok(Completion {
            status: cmd.sptd.ScsiStatus,
            sense,
            transferred: moved,
        })
    }

    fn max_transfer(&self) -> usize {
        self.max_transfer
    }
}
