// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The MMC commands (command block builders) and the parsers of their answers.
//!
//! From the T10 MMC-6 draft's documentation of each command. **Every answer is hostile bytes**: a
//! parser gets only the bytes the drive transferred, clamps each length field to them, and returns
//! [`Error::Malformed`] rather than reading past them.

use crate::error::{Error, Result};

/// Operation codes.
pub mod op {
    /// TEST UNIT READY.
    pub const TEST_UNIT_READY: u8 = 0x00;
    /// REQUEST SENSE.
    pub const REQUEST_SENSE: u8 = 0x03;
    /// INQUIRY.
    pub const INQUIRY: u8 = 0x12;
    /// START STOP UNIT.
    pub const START_STOP_UNIT: u8 = 0x1b;
    /// PREVENT ALLOW MEDIUM REMOVAL.
    pub const PREVENT_ALLOW: u8 = 0x1e;
    /// READ CAPACITY (10).
    pub const READ_CAPACITY_10: u8 = 0x25;
    /// READ (10).
    pub const READ_10: u8 = 0x28;
    /// WRITE (10).
    pub const WRITE_10: u8 = 0x2a;
    /// SYNCHRONIZE CACHE (10).
    pub const SYNCHRONIZE_CACHE: u8 = 0x35;
    /// GET CONFIGURATION.
    pub const GET_CONFIGURATION: u8 = 0x46;
    /// GET EVENT STATUS NOTIFICATION.
    pub const GET_EVENT_STATUS: u8 = 0x4a;
    /// READ DISC INFORMATION.
    pub const READ_DISC_INFORMATION: u8 = 0x51;
    /// READ TRACK INFORMATION.
    pub const READ_TRACK_INFORMATION: u8 = 0x52;
    /// RESERVE TRACK.
    pub const RESERVE_TRACK: u8 = 0x53;
    /// MODE SELECT (10).
    pub const MODE_SELECT_10: u8 = 0x55;
    /// MODE SENSE (10).
    pub const MODE_SENSE_10: u8 = 0x5a;
    /// CLOSE TRACK SESSION.
    pub const CLOSE_TRACK_SESSION: u8 = 0x5b;
    /// SET STREAMING.
    pub const SET_STREAMING: u8 = 0xb6;
    /// SET CD SPEED.
    pub const SET_CD_SPEED: u8 = 0xbb;
}

/// Bytes in a logical block of every data disc this layer writes (mode 1, DVD, BD).
pub const SECTOR: usize = 2048;

fn put32(cdb: &mut [u8], at: usize, v: u32) {
    cdb[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// TEST UNIT READY.
pub fn test_unit_ready() -> [u8; 6] {
    [op::TEST_UNIT_READY, 0, 0, 0, 0, 0]
}

/// REQUEST SENSE.
pub fn request_sense(alloc: u8) -> [u8; 6] {
    [op::REQUEST_SENSE, 0, 0, 0, alloc, 0]
}

/// INQUIRY (standard data).
pub fn inquiry(alloc: u16) -> [u8; 6] {
    let a = alloc.to_be_bytes();
    [op::INQUIRY, 0, 0, a[0], a[1], 0]
}

/// READ CAPACITY (10).
pub fn read_capacity_10() -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::READ_CAPACITY_10;
    c
}

/// READ (10): `blocks` blocks from `start`.
pub fn read_10(start: u32, blocks: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::READ_10;
    put32(&mut c, 2, start);
    c[7..9].copy_from_slice(&blocks.to_be_bytes());
    c
}

/// WRITE (10): `blocks` blocks at `start`.
pub fn write_10(start: u32, blocks: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::WRITE_10;
    put32(&mut c, 2, start);
    c[7..9].copy_from_slice(&blocks.to_be_bytes());
    c
}

/// SYNCHRONIZE CACHE (10) for the whole disc.
pub fn synchronize_cache() -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::SYNCHRONIZE_CACHE;
    c
}

/// GET CONFIGURATION. `rt` is 0 (all features), 1 (current ones) or 2 (just `start`).
pub fn get_configuration(rt: u8, start: u16, alloc: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::GET_CONFIGURATION;
    c[1] = rt & 3;
    c[2..4].copy_from_slice(&start.to_be_bytes());
    c[7..9].copy_from_slice(&alloc.to_be_bytes());
    c
}

/// GET EVENT STATUS NOTIFICATION, polled, for the notification classes in `class_mask`
/// (bit 4 is the media class).
pub fn get_event_status(class_mask: u8, alloc: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::GET_EVENT_STATUS;
    c[1] = 1;
    c[4] = class_mask;
    c[7..9].copy_from_slice(&alloc.to_be_bytes());
    c
}

/// READ DISC INFORMATION (standard).
pub fn read_disc_information(alloc: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::READ_DISC_INFORMATION;
    c[7..9].copy_from_slice(&alloc.to_be_bytes());
    c
}

/// How READ TRACK INFORMATION names its track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackAddr {
    /// The track that holds this block.
    Lba(u32),
    /// A track number; `0xff` is the invisible (incomplete) track, and `0` is not valid.
    Track(u32),
    /// The first track of this session.
    Session(u32),
}

/// READ TRACK INFORMATION.
pub fn read_track_information(addr: TrackAddr, alloc: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::READ_TRACK_INFORMATION;
    let (kind, v) = match addr {
        TrackAddr::Lba(v) => (0, v),
        TrackAddr::Track(v) => (1, v),
        TrackAddr::Session(v) => (2, v),
    };
    c[1] = kind;
    put32(&mut c, 2, v);
    c[7..9].copy_from_slice(&alloc.to_be_bytes());
    c
}

/// MODE SENSE (10) of one page (current values).
pub fn mode_sense_10(page: u8, alloc: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::MODE_SENSE_10;
    c[2] = page & 0x3f;
    c[7..9].copy_from_slice(&alloc.to_be_bytes());
    c
}

/// MODE SELECT (10) with a page-format parameter list of `len` bytes.
pub fn mode_select_10(len: u16) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::MODE_SELECT_10;
    c[1] = 0x10;
    c[7..9].copy_from_slice(&len.to_be_bytes());
    c
}

/// PREVENT ALLOW MEDIUM REMOVAL.
pub fn prevent_allow(prevent: bool) -> [u8; 6] {
    [op::PREVENT_ALLOW, 0, 0, 0, u8::from(prevent), 0]
}

/// START STOP UNIT: `load_eject` with `start` loads the tray and closes it; without it, ejects.
pub fn start_stop_unit(load_eject: bool, start: bool) -> [u8; 6] {
    [
        op::START_STOP_UNIT,
        0,
        0,
        0,
        (u8::from(load_eject) << 1) | u8::from(start),
        0,
    ]
}

/// RESERVE TRACK of `blocks` blocks.
pub fn reserve_track(blocks: u32) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::RESERVE_TRACK;
    put32(&mut c, 5, blocks);
    c
}

/// What CLOSE TRACK SESSION closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    /// The track with this number (`0xff`: the invisible track).
    Track(u16),
    /// The open session (the disc stays appendable where the media allows it).
    Session,
    /// The whole disc (DVD+R and BD-R: no more sessions).
    Finalize,
}

/// CLOSE TRACK SESSION. `immed` returns before the drive is done (poll TEST UNIT READY).
pub fn close_track_session(what: Close, immed: bool) -> [u8; 10] {
    let mut c = [0u8; 10];
    c[0] = op::CLOSE_TRACK_SESSION;
    c[1] = u8::from(immed);
    match what {
        Close::Track(n) => {
            c[2] = 1;
            c[4..6].copy_from_slice(&n.to_be_bytes());
        }
        Close::Session => c[2] = 2,
        Close::Finalize => c[2] = 5,
    }
    c
}

/// SET CD SPEED in kilobytes per second; `0xffff` is the drive's maximum.
pub fn set_cd_speed(read_kbps: u16, write_kbps: u16) -> [u8; 12] {
    let mut c = [0u8; 12];
    c[0] = op::SET_CD_SPEED;
    c[2..4].copy_from_slice(&read_kbps.to_be_bytes());
    c[4..6].copy_from_slice(&write_kbps.to_be_bytes());
    c
}

/// SET STREAMING (performance descriptor) for `write_kbps` up to `end_lba`, with the 28-byte
/// parameter list it carries.
pub fn set_streaming(write_kbps: u32, end_lba: u32) -> ([u8; 12], [u8; 28]) {
    let mut c = [0u8; 12];
    c[0] = op::SET_STREAMING;
    c[9..11].copy_from_slice(&28u16.to_be_bytes());
    let mut p = [0u8; 28];
    // Bytes 4..8 start, 8..12 end; the read pair stays 0; the write pair is kB per 1000 ms.
    put32(&mut p, 8, end_lba);
    put32(&mut p, 20, write_kbps);
    put32(&mut p, 24, 1000);
    (c, p)
}

// ---------------------------------------------------------------------------------------------
// Answers.

fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    match b.get(at..at + 2) {
        Some(s) => Ok(u16::from_be_bytes([s[0], s[1]])),
        None => Err(Error::Malformed("answer too short")),
    }
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    match b.get(at..at + 4) {
        Some(s) => Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]])),
        None => Err(Error::Malformed("answer too short")),
    }
}

fn text(b: &[u8]) -> String {
    let s: String = b
        .iter()
        .map(|&c| {
            if (0x20..0x7f).contains(&c) {
                c as char
            } else {
                ' '
            }
        })
        .collect();
    s.trim().to_string()
}

/// The standard INQUIRY data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inquiry {
    /// Peripheral device type; 5 is a CD/DVD drive.
    pub device_type: u8,
    /// The medium is removable.
    pub removable: bool,
    /// Vendor, trimmed.
    pub vendor: String,
    /// Product, trimmed.
    pub product: String,
    /// Firmware revision, trimmed.
    pub revision: String,
}

impl Inquiry {
    /// Parses the transferred bytes.
    pub fn parse(b: &[u8]) -> Result<Self> {
        if b.len() < 36 {
            return Err(Error::Malformed("INQUIRY data shorter than 36 bytes"));
        }
        Ok(Self {
            device_type: b[0] & 0x1f,
            removable: b[1] & 0x80 != 0,
            vendor: text(&b[8..16]),
            product: text(&b[16..32]),
            revision: text(&b[32..36]),
        })
    }
}

/// A disc profile (the medium the drive recognised), from the profile list and current profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Profile(pub u16);

impl Profile {
    /// CD-ROM.
    pub const CD_ROM: Self = Self(0x08);
    /// CD-R.
    pub const CD_R: Self = Self(0x09);
    /// CD-RW.
    pub const CD_RW: Self = Self(0x0a);
    /// DVD-ROM.
    pub const DVD_ROM: Self = Self(0x10);
    /// DVD-R, sequential recording.
    pub const DVD_R: Self = Self(0x11);
    /// DVD-RAM.
    pub const DVD_RAM: Self = Self(0x12);
    /// DVD-RW, restricted overwrite.
    pub const DVD_RW_RO: Self = Self(0x13);
    /// DVD-RW, sequential recording.
    pub const DVD_RW_SEQ: Self = Self(0x14);
    /// DVD+RW.
    pub const DVD_PLUS_RW: Self = Self(0x1a);
    /// DVD+R.
    pub const DVD_PLUS_R: Self = Self(0x1b);
    /// BD-ROM.
    pub const BD_ROM: Self = Self(0x40);
    /// BD-R, sequential recording mode.
    pub const BD_R: Self = Self(0x41);
    /// BD-RE.
    pub const BD_RE: Self = Self(0x43);

    /// A name for the profile, `None` for one this layer does not name.
    pub fn name(self) -> Option<&'static str> {
        Some(match self.0 {
            0x08 => "CD-ROM",
            0x09 => "CD-R",
            0x0a => "CD-RW",
            0x10 => "DVD-ROM",
            0x11 => "DVD-R",
            0x12 => "DVD-RAM",
            0x13 | 0x14 => "DVD-RW",
            0x15 | 0x16 => "DVD-R DL",
            0x17 => "DVD-RW DL",
            0x1a => "DVD+RW",
            0x1b => "DVD+R",
            0x2a => "DVD+RW DL",
            0x2b => "DVD+R DL",
            0x40 => "BD-ROM",
            0x41 | 0x42 => "BD-R",
            0x43 => "BD-RE",
            _ => return None,
        })
    }
}

/// One feature descriptor of GET CONFIGURATION.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feature {
    /// The feature code.
    pub code: u16,
    /// The feature is current (the medium and drive support it now).
    pub current: bool,
    /// The feature's own data (after the 4-byte header).
    pub data: Vec<u8>,
}

/// Feature codes the layer reads.
pub mod feature {
    /// Profile list.
    pub const PROFILE_LIST: u16 = 0x0000;
    /// Random writable (overwrite media): blocking size in the data.
    pub const RANDOM_WRITABLE: u16 = 0x0020;
    /// Incremental streaming writable (sequential media).
    pub const INCREMENTAL_STREAMING: u16 = 0x0021;
    /// Write once.
    pub const WRITE_ONCE: u16 = 0x0025;
    /// Restricted overwrite.
    pub const RESTRICTED_OVERWRITE: u16 = 0x0026;
    /// CD-RW CAV write.
    pub const CD_RW_CAV: u16 = 0x0027;
    /// DVD+RW: bit 0 of the data is "write".
    pub const DVD_PLUS_RW: u16 = 0x002a;
    /// DVD+R: bit 0 of the data is "write".
    pub const DVD_PLUS_R: u16 = 0x002b;
    /// CD track at once.
    pub const CD_TAO: u16 = 0x002d;
    /// CD mastering (session at once).
    pub const CD_MASTERING: u16 = 0x002e;
    /// DVD-R/-RW write.
    pub const DVD_R_WRITE: u16 = 0x002f;
    /// BD write: any of the support bits set means a writer.
    pub const BD_WRITE: u16 = 0x0041;
}

/// The answer of GET CONFIGURATION.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Configuration {
    /// The profile of the medium in the drive (0 with none).
    pub current_profile: u16,
    /// Every feature descriptor that fit in the transferred bytes.
    pub features: Vec<Feature>,
    /// The answer was cut short (the allocation length, or a descriptor that did not fit).
    pub truncated: bool,
}

impl Configuration {
    /// Parses the transferred bytes; a descriptor that does not fit ends the list.
    pub fn parse(b: &[u8]) -> Result<Self> {
        let declared = u32_at(b, 0)?;
        let current_profile = u16_at(b, 6)?;
        // The data length counts the bytes after its own four.
        let end = usize::try_from(declared)
            .unwrap_or(usize::MAX)
            .saturating_add(4);
        let mut truncated = end > b.len();
        let end = end.min(b.len());
        let mut features = Vec::new();
        let mut at = 8usize;
        while at < end {
            if at + 4 > end {
                truncated = true;
                break;
            }
            let head = &b[at..at + 4];
            let len = usize::from(head[3]);
            if at + 4 + len > end {
                truncated = true;
                break;
            }
            features.push(Feature {
                code: u16::from_be_bytes([head[0], head[1]]),
                current: head[2] & 1 != 0,
                data: b[at + 4..at + 4 + len].to_vec(),
            });
            at += 4 + len;
            if features.len() >= 512 {
                truncated = true;
                break;
            }
        }
        Ok(Self {
            current_profile,
            features,
            truncated,
        })
    }

    /// The feature with this code.
    pub fn feature(&self, code: u16) -> Option<&Feature> {
        self.features.iter().find(|f| f.code == code)
    }

    /// The profiles the drive lists (the media it recognises, **not** the ones it can write).
    pub fn profiles(&self) -> Vec<Profile> {
        let Some(f) = self.feature(feature::PROFILE_LIST) else {
            return Vec::new();
        };
        f.data
            .as_chunks::<4>()
            .0
            .iter()
            .take(64)
            .map(|c| Profile(u16::from_be_bytes([c[0], c[1]])))
            .collect()
    }

    /// Whether the drive can write at all, from its **write** features (the profile list names
    /// recognised media and says nothing about writing): a ROM drive lists CD-R and DVD-R there.
    pub fn is_writer(&self) -> bool {
        self.features.iter().any(|f| match f.code {
            feature::RANDOM_WRITABLE
            | feature::INCREMENTAL_STREAMING
            | feature::WRITE_ONCE
            | feature::RESTRICTED_OVERWRITE
            | feature::CD_RW_CAV
            | feature::CD_TAO
            | feature::CD_MASTERING
            | feature::DVD_R_WRITE => true,
            feature::DVD_PLUS_RW | feature::DVD_PLUS_R => {
                f.data.first().is_some_and(|b| b & 1 != 0)
            }
            feature::BD_WRITE => f.data.iter().skip(4).any(|&b| b != 0),
            _ => false,
        })
    }

    /// The blocking size, in blocks, of the Random Writable feature (writes on overwrite media are
    /// multiples of it, at its multiples).
    pub fn blocking(&self) -> Option<u32> {
        let f = self.feature(feature::RANDOM_WRITABLE)?;
        // Data: last LBA (4), logical block size (4), blocking (2), page present (1).
        let n = u16::from_be_bytes([*f.data.get(8)?, *f.data.get(9)?]);
        Some(u32::from(n))
    }
}

/// The disc's status in READ DISC INFORMATION.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscStatus {
    /// Blank.
    Empty,
    /// Written and appendable.
    Incomplete,
    /// Finalized.
    Complete,
    /// Random-writable media and others the field does not describe.
    Other,
}

/// READ DISC INFORMATION (standard data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscInfo {
    /// Blank, appendable, finalized.
    pub status: DiscStatus,
    /// The last session's status.
    pub last_session: SessionStatus,
    /// Rewritable media.
    pub erasable: bool,
    /// The number of the first track.
    pub first_track: u16,
    /// Sessions on the disc.
    pub sessions: u16,
    /// First track of the last session.
    pub last_session_first_track: u16,
    /// Last track of the last session.
    pub last_session_last_track: u16,
    /// Start of the last session's lead-in (a CD's minutes, seconds, frames; blocks elsewhere).
    pub last_lead_in: u32,
    /// Start of the last possible lead-out (the same units; `0xffffffff` when undefined).
    pub last_possible_lead_out: u32,
}

/// The status of the last session in READ DISC INFORMATION (its own codes: 3 is complete).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    /// No track in it.
    Empty,
    /// Tracks written, the session not closed.
    Incomplete,
    /// Damaged or reserved.
    Damaged,
    /// Closed.
    Complete,
}

fn session_status_of(v: u8) -> SessionStatus {
    match v & 3 {
        0 => SessionStatus::Empty,
        1 => SessionStatus::Incomplete,
        2 => SessionStatus::Damaged,
        _ => SessionStatus::Complete,
    }
}

fn status_of(v: u8) -> DiscStatus {
    match v & 3 {
        0 => DiscStatus::Empty,
        1 => DiscStatus::Incomplete,
        2 => DiscStatus::Complete,
        _ => DiscStatus::Other,
    }
}

impl DiscInfo {
    /// Parses the transferred bytes.
    pub fn parse(b: &[u8]) -> Result<Self> {
        if b.len() < 24 {
            return Err(Error::Malformed("disc information shorter than 24 bytes"));
        }
        let declared = usize::from(u16_at(b, 0)?);
        // The length field counts the bytes after its own two; fewer than the fixed part is garbage.
        if declared < 22 {
            return Err(Error::Malformed("disc information length too small"));
        }
        let wide = |lo: u8, hi: u8| u16::from(lo) | (u16::from(hi) << 8);
        Ok(Self {
            status: status_of(b[2]),
            last_session: session_status_of(b[2] >> 2),
            erasable: b[2] & 0x10 != 0,
            first_track: u16::from(b[3]),
            sessions: wide(b[4], b[9]),
            last_session_first_track: wide(b[5], b[10]),
            last_session_last_track: wide(b[6], b[11]),
            last_lead_in: u32_at(b, 16)?,
            last_possible_lead_out: u32_at(b, 20)?,
        })
    }
}

/// READ TRACK INFORMATION.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackInfo {
    /// Logical track number.
    pub track: u16,
    /// Session it belongs to.
    pub session: u16,
    /// Damaged (not recorded completely).
    pub damaged: bool,
    /// Reserved track (the drive set the space aside, nothing written yet): the RT bit.
    pub reserved: bool,
    /// Blank: nothing recorded.
    pub blank: bool,
    /// Packet or incremental recording.
    pub packet: bool,
    /// Fixed packet size applies.
    pub fixed_packet: bool,
    /// First block of the track.
    pub start: u32,
    /// The next writable address, when the drive says it is valid.
    pub next_writable: Option<u32>,
    /// Blocks still free in the track.
    pub free_blocks: u32,
    /// Fixed packet size or blocking factor, in blocks.
    pub packet_size: u32,
    /// Track size in blocks.
    pub size: u32,
    /// The last recorded address, when valid.
    pub last_recorded: Option<u32>,
}

impl TrackInfo {
    /// Parses the transferred bytes.
    pub fn parse(b: &[u8]) -> Result<Self> {
        if b.len() < 32 {
            return Err(Error::Malformed("track information shorter than 32 bytes"));
        }
        let declared = usize::from(u16_at(b, 0)?);
        if declared < 30 {
            return Err(Error::Malformed("track information length too small"));
        }
        let wide =
            |lo: u8, hi: Option<&u8>| u16::from(lo) | (u16::from(hi.copied().unwrap_or(0)) << 8);
        Ok(Self {
            track: wide(b[2], b.get(32)),
            session: wide(b[3], b.get(33)),
            damaged: b[5] & 0x20 != 0,
            reserved: b[6] & 0x80 != 0,
            blank: b[6] & 0x40 != 0,
            packet: b[6] & 0x20 != 0,
            fixed_packet: b[6] & 0x10 != 0,
            start: u32_at(b, 8)?,
            next_writable: if b[7] & 1 != 0 {
                Some(u32_at(b, 12)?)
            } else {
                None
            },
            free_blocks: u32_at(b, 16)?,
            packet_size: u32_at(b, 20)?,
            size: u32_at(b, 24)?,
            last_recorded: if b[7] & 2 != 0 {
                Some(u32_at(b, 28)?)
            } else {
                None
            },
        })
    }
}

/// READ CAPACITY (10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    /// The last addressable block.
    pub last_lba: u32,
    /// Bytes per block.
    pub block_len: u32,
}

impl Capacity {
    /// Parses the transferred bytes.
    pub fn parse(b: &[u8]) -> Result<Self> {
        let c = Self {
            last_lba: u32_at(b, 0)?,
            block_len: u32_at(b, 4)?,
        };
        if c.block_len == 0 || c.block_len > 65536 {
            return Err(Error::Malformed("block length out of range"));
        }
        Ok(c)
    }

    /// Blocks on the disc (`last_lba + 1`, which cannot overflow a `u64`).
    pub fn blocks(&self) -> u64 {
        u64::from(self.last_lba) + 1
    }
}

/// What the media event class of GET EVENT STATUS NOTIFICATION says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaEvent {
    /// 0 no change, 1 eject request, 2 new media, 3 media removal, 4 media changed.
    pub event: u8,
    /// A disc is in the drive.
    pub present: bool,
    /// The tray is open.
    pub tray_open: bool,
}

impl MediaEvent {
    /// Parses the transferred bytes; `None` when the drive reports no media class ("no event
    /// available").
    pub fn parse(b: &[u8]) -> Result<Option<Self>> {
        let len = usize::from(u16_at(b, 0)?);
        if b.len() < 8 || len < 6 || b[2] & 0x80 != 0 || b[2] & 7 != 4 {
            return Ok(None);
        }
        Ok(Some(Self {
            event: b[4] & 0x0f,
            present: b[5] & 2 != 0,
            tray_open: b[5] & 1 != 0,
        }))
    }
}

/// The Write Parameters mode page (0x05), the part this layer sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteParams {
    /// 0 packet/incremental, 1 track at once, 2 session at once, 3 raw, 4 layer jump.
    pub write_type: u8,
    /// Buffer underrun protection.
    pub burn_free: bool,
    /// Test write: the drive does everything but turn the laser to write power.
    pub test_write: bool,
    /// 0 keep the disc closed after this session, 3 allow the next session.
    pub multi_session: u8,
    /// Fixed packet.
    pub fixed_packet: bool,
    /// Packet size in blocks when fixed.
    pub packet_size: u32,
}

impl WriteParams {
    /// Length of the page with its two header bytes.
    pub const LEN: usize = 52;

    /// The MODE SELECT (10) parameter list: an 8-byte header and the page, `LEN + 8` bytes.
    pub fn select_data(&self) -> [u8; Self::LEN + 8] {
        let mut d = [0u8; Self::LEN + 8];
        d[8] = 0x05;
        d[9] = (Self::LEN - 2) as u8;
        d[10] = (u8::from(self.burn_free) << 6)
            | (u8::from(self.test_write) << 4)
            | (self.write_type & 0x0f);
        // Track mode: 4 is uninterrupted data (track at once), 5 incremental data (packet writing);
        // never 1, audio with pre-emphasis.
        let track_mode = if self.write_type == 1 { 4 } else { 5 };
        d[11] = ((self.multi_session & 3) << 6) | (u8::from(self.fixed_packet) << 5) | track_mode;
        // Data block type 8: mode 1, 2048 bytes.
        d[12] = 8;
        d[18..22].copy_from_slice(&self.packet_size.to_be_bytes());
        d
    }

    /// Finds the page in MODE SENSE (10) data and reads it; the block descriptors are skipped.
    pub fn parse(b: &[u8]) -> Result<Self> {
        let block_desc = usize::from(u16_at(b, 6)?);
        let mut at = 8usize.saturating_add(block_desc);
        let end = (usize::from(u16_at(b, 0)?) + 2).min(b.len());
        while at + 2 <= end {
            let code = b[at] & 0x3f;
            let len = usize::from(b[at + 1]) + 2;
            if at + len > end {
                break;
            }
            if code == 0x05 {
                let p = &b[at..at + len];
                if p.len() < 14 {
                    return Err(Error::Malformed("write parameters page too short"));
                }
                return Ok(Self {
                    write_type: p[2] & 0x0f,
                    burn_free: p[2] & 0x40 != 0,
                    test_write: p[2] & 0x10 != 0,
                    multi_session: p[3] >> 6,
                    fixed_packet: p[3] & 0x20 != 0,
                    packet_size: u32_at(p, 10)?,
                });
            }
            at += len;
        }
        Err(Error::Malformed("no write parameters page"))
    }
}

/// Converts a CD address (minutes, seconds, frames in the low three bytes) to a block address.
pub fn msf_to_lba(msf: u32) -> i64 {
    let (m, s, f) = (
        i64::from((msf >> 16) & 0xff),
        i64::from((msf >> 8) & 0xff),
        i64::from(msf & 0xff),
    );
    (m * 60 + s) * 75 + f - 150
}

/// Runs every answer parser over `data` (the fuzz target's body): none may panic or read past it.
#[cfg(any(test, feature = "fuzzing"))]
pub fn parse_everything(data: &[u8]) {
    let _ = Inquiry::parse(data);
    let _ = Configuration::parse(data).map(|c| (c.is_writer(), c.profiles(), c.blocking()));
    let _ = DiscInfo::parse(data);
    let _ = TrackInfo::parse(data);
    let _ = Capacity::parse(data).map(|c| c.blocks());
    let _ = MediaEvent::parse(data);
    let _ = WriteParams::parse(data);
    let _ = crate::sense::Sense::parse(data).map(|s| s.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_blocks_have_the_documented_layout() {
        assert_eq!(
            read_10(0x01020304, 0x0506),
            [0x28, 0, 1, 2, 3, 4, 0, 5, 6, 0]
        );
        assert_eq!(write_10(16, 32), [0x2a, 0, 0, 0, 0, 16, 0, 0, 32, 0]);
        assert_eq!(
            get_configuration(1, 0x20, 0x100),
            [0x46, 1, 0, 0x20, 0, 0, 0, 1, 0, 0]
        );
        assert_eq!(
            close_track_session(Close::Track(3), false)[2..6],
            [1, 0, 0, 3]
        );
        assert_eq!(close_track_session(Close::Finalize, true)[1..3], [1, 5]);
        assert_eq!(start_stop_unit(true, false), [0x1b, 0, 0, 0, 2, 0]);
        assert_eq!(
            read_track_information(TrackAddr::Track(0xff), 36)[1..6],
            [1, 0, 0, 0, 0xff]
        );
        let (c, p) = set_streaming(11080, 99);
        assert_eq!((c[0], c[9], c[10]), (0xb6, 0, 28));
        assert_eq!(u32::from_be_bytes(p[20..24].try_into().unwrap()), 11080);
    }

    fn config(features: &[(u16, bool, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (code, current, data) in features {
            body.extend_from_slice(&code.to_be_bytes());
            body.push(u8::from(*current));
            body.push(data.len() as u8);
            body.extend_from_slice(data);
        }
        let mut b = vec![0u8; 8];
        b[0..4].copy_from_slice(&((body.len() + 4) as u32).to_be_bytes());
        b[6..8].copy_from_slice(&0x1bu16.to_be_bytes());
        b.extend(body);
        b
    }

    #[test]
    fn a_rom_drive_lists_write_profiles_and_is_not_a_writer() {
        // Profile list: CD-R, DVD-R, DVD+R; the DVD+R feature has its write bit clear.
        let profiles = [0, 9, 0, 0, 0, 0x11, 0, 0, 0, 0x1b, 1, 0];
        let b = config(&[
            (0, true, &profiles),
            (feature::DVD_PLUS_R, true, &[0, 0, 0, 0]),
        ]);
        let c = Configuration::parse(&b).unwrap();
        assert_eq!(
            c.profiles(),
            vec![Profile::CD_R, Profile::DVD_R, Profile::DVD_PLUS_R]
        );
        assert!(!c.is_writer());
        let b = config(&[
            (0, true, &profiles),
            (feature::DVD_PLUS_R, true, &[1, 0, 0, 0]),
        ]);
        assert!(Configuration::parse(&b).unwrap().is_writer());
    }

    #[test]
    fn a_length_that_lies_is_clamped_to_the_transferred_bytes() {
        let mut b = config(&[(feature::RANDOM_WRITABLE, true, &[0; 12])]);
        // The header claims far more than arrived.
        b[0..4].copy_from_slice(&0xffff_fff0u32.to_be_bytes());
        let c = Configuration::parse(&b).unwrap();
        assert!(c.truncated);
        assert_eq!(c.features.len(), 1);
        // A descriptor cut in the middle is dropped, not read past the end.
        let c = Configuration::parse(&b[..b.len() - 5]).unwrap();
        assert!(c.truncated && c.features.is_empty());
        assert!(Configuration::parse(&b[..5]).is_err());
    }

    #[test]
    fn disc_and_track_information() {
        let mut d = vec![0u8; 34];
        d[0..2].copy_from_slice(&32u16.to_be_bytes());
        d[2] = 0b0001_0001; // erasable, incomplete disc, empty last session
        d[4] = 2;
        d[5] = 2;
        d[6] = 2;
        let i = DiscInfo::parse(&d).unwrap();
        assert_eq!(
            (i.status, i.last_session, i.erasable, i.sessions),
            (DiscStatus::Incomplete, SessionStatus::Empty, true, 2)
        );
        assert!(DiscInfo::parse(&d[..20]).is_err());
        d[0..2].copy_from_slice(&3u16.to_be_bytes());
        assert!(DiscInfo::parse(&d).is_err());

        let mut t = vec![0u8; 36];
        t[0..2].copy_from_slice(&34u16.to_be_bytes());
        t[2] = 1;
        t[7] = 3;
        t[12..16].copy_from_slice(&96u32.to_be_bytes());
        t[16..20].copy_from_slice(&1000u32.to_be_bytes());
        t[28..32].copy_from_slice(&95u32.to_be_bytes());
        let i = TrackInfo::parse(&t).unwrap();
        assert_eq!(
            (i.next_writable, i.last_recorded, i.free_blocks),
            (Some(96), Some(95), 1000)
        );
        t[7] = 0;
        let i = TrackInfo::parse(&t).unwrap();
        assert_eq!((i.next_writable, i.last_recorded), (None, None));
    }

    #[test]
    fn write_parameters_round_trip_through_mode_data() {
        let p = WriteParams {
            write_type: 1,
            burn_free: true,
            test_write: false,
            multi_session: 3,
            fixed_packet: true,
            packet_size: 32,
        };
        let mut data = p.select_data().to_vec();
        let n = (data.len() - 2) as u16;
        data[0..2].copy_from_slice(&n.to_be_bytes());
        assert_eq!(WriteParams::parse(&data).unwrap(), p);
        // A block descriptor length that runs past the data finds no page.
        data[6..8].copy_from_slice(&0xfff0u16.to_be_bytes());
        assert!(WriteParams::parse(&data).is_err());
    }

    #[test]
    fn parsers_survive_every_prefix_and_flip_of_valid_answers() {
        let wp = WriteParams {
            write_type: 1,
            burn_free: true,
            test_write: false,
            multi_session: 0,
            fixed_packet: false,
            packet_size: 0,
        };
        let samples = [
            config(&[
                (0, true, &[0, 0x1b, 1, 0]),
                (
                    feature::RANDOM_WRITABLE,
                    true,
                    &[0, 0, 0, 0, 0, 0, 8, 0, 0, 16, 1, 0],
                ),
            ]),
            wp.select_data().to_vec(),
            vec![0xff; 40],
        ];
        for s in samples {
            for n in 0..=s.len() {
                parse_everything(&s[..n]);
            }
            for i in 0..s.len() {
                let mut m = s.clone();
                m[i] ^= 0xff;
                parse_everything(&m);
            }
        }
    }

    #[test]
    fn cd_addresses() {
        // 00:02:00 is block 0; 79:59:74 is the last block of an 80-minute disc, 359,849.
        assert_eq!(msf_to_lba(0x00_00_02_00), 0);
        assert_eq!(msf_to_lba((79 << 16) | (59 << 8) | 74), 359_849);
    }
}
