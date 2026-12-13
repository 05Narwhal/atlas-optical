// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Julian A. Loy.

//! An emulated drive (feature `testkit`): a [`Transport`] that decodes the command blocks and
//! answers as a drive of one media kind would, so the command encoding, the answer parsers and the
//! writer's order of operations are all exercised by tests that never touch a real drive.
//!
//! **What it models.** A volatile write cache (data is on the disc only after SYNCHRONIZE CACHE, or
//! after the drive's own flush when a track is closed); on sequential media the next writable
//! address, track and session state, finalizing, and padding of the last write unit when the cache
//! is flushed; on overwrite media aligned writes only. A **cut** ([`EmulatedDrive::plan_cut`]) loses
//! power before command N: none, all or a prefix of the unsynced sectors reach the disc, and every
//! later command fails until [`EmulatedDrive::power_on`].
//!
//! **What it does not know** (slice 1): CD-R, CD-RW, DVD-R and BD-R (link blocks, track-at-once
//! gaps, reserved tracks) are refused by [`EmulatedDrive::new`] until their rules are modelled. The
//! sense codes and the "padded end is the last recorded address" rule come from the MMC-6 draft as
//! read for this crate and are **not** measured on a real drive (`set_pad_on_sync(false)` switches
//! the padding off).

use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::media::{Media, WriteModel};
use crate::mmc::{SECTOR, op};
use crate::sense::{Sense, key};
use crate::transport::{Completion, Data, Transport};

/// What reaches the disc of the unsynced writes when power is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Survive {
    /// None of them.
    None,
    /// All of them.
    All,
    /// The first this many blocks, in the order they were written.
    Prefix(usize),
}

struct Cut {
    at: u64,
    survive: Survive,
}

struct State {
    media: Option<Media>,
    writer: bool,
    blocks: u64,
    durable: HashMap<u64, Vec<u8>>,
    /// Write units a cut left half old and half new: they read as a medium error until rewritten.
    damaged: std::collections::HashSet<u64>,
    /// Unsynced blocks in write order.
    cache: Vec<(u64, Vec<u8>)>,
    /// Sequential media: the next writable address (counting unsynced writes).
    nwa: u64,
    /// Sequential media: the next writable address as of the last flush (what is on the disc).
    synced: u64,
    /// Sequential media: first block of the open track.
    open_start: u64,
    /// Sequential media: closed tracks as (start, end exclusive).
    tracks: Vec<(u64, u64)>,
    /// Number of tracks that belonged to sessions already closed.
    session_first_track: u16,
    sessions_closed: u16,
    finalized: bool,
    pad_on_sync: bool,
    commands: u64,
    cut: Option<Cut>,
    dead: bool,
    locked: bool,
    attention: bool,
    last_sense: Sense,
    write_page: [u8; 52],
}

/// A drive and disc that live in memory.
pub struct EmulatedDrive {
    st: Mutex<State>,
}

const NO_SENSE: Sense = Sense::new(0, 0, 0);

fn check(s: Sense) -> io::Result<Completion> {
    Ok(Completion {
        status: 2,
        sense: s.to_fixed().to_vec(),
        transferred: 0,
    })
}

impl EmulatedDrive {
    /// A drive holding a blank disc of `media` with `blocks` blocks.
    pub fn new(media: Media, blocks: u64) -> Result<Self> {
        if !matches!(
            media,
            Media::DvdPlusR | Media::DvdPlusRw | Media::DvdRw | Media::DvdRam | Media::BdRe
        ) {
            return Err(Error::Unsupported(
                "this media's rules are not modelled by the emulated drive yet",
            ));
        }
        if blocks == 0 || blocks > u64::from(u32::MAX) {
            return Err(Error::InvalidArgument("disc size"));
        }
        let st = State {
            media: Some(media),
            writer: true,
            blocks,
            durable: HashMap::new(),
            damaged: std::collections::HashSet::new(),
            cache: Vec::new(),
            nwa: 0,
            synced: 0,
            open_start: 0,
            tracks: Vec::new(),
            session_first_track: 1,
            sessions_closed: 0,
            finalized: false,
            pad_on_sync: true,
            commands: 0,
            cut: None,
            dead: false,
            locked: false,
            attention: true,
            last_sense: NO_SENSE,
            write_page: [0; 52],
        };
        Ok(Self { st: Mutex::new(st) })
    }

    /// The same, as a drive that cannot write (it lists the media's profile and nothing else).
    pub fn read_only(self) -> Self {
        self.state().writer = false;
        self
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// On sequential media, whether flushing pads the last write unit to the unit boundary.
    pub fn set_pad_on_sync(&self, pad: bool) {
        self.state().pad_on_sync = pad;
    }

    /// Power is lost before command number `after_commands` (counted from now: 0 is the next one).
    pub fn plan_cut(&self, after_commands: u64, survive: Survive) {
        let mut s = self.state();
        s.cut = Some(Cut {
            at: s.commands + after_commands,
            survive,
        });
    }

    /// The drive comes back after a cut: the cache is gone, the disc is as the cut left it.
    pub fn power_on(&self) {
        let mut s = self.state();
        s.dead = false;
        s.cut = None;
        s.locked = false;
        s.attention = true;
    }

    /// Commands the drive has received.
    pub fn commands(&self) -> u64 {
        self.state().commands
    }

    /// What is on the disc (not the cache) at `blocks` blocks from `lba`; blocks never written are zeros.
    pub fn durable(&self, lba: u64, blocks: usize) -> Vec<u8> {
        let s = self.state();
        let mut out = vec![0u8; blocks * SECTOR];
        for (i, chunk) in out.chunks_mut(SECTOR).enumerate() {
            if let Some(b) = s.durable.get(&(lba + i as u64)) {
                chunk.copy_from_slice(b);
            }
        }
        out
    }

    /// The disc's size in blocks.
    pub fn blocks(&self) -> u64 {
        self.state().blocks
    }

    /// Whether the tray is locked (PREVENT ALLOW MEDIUM REMOVAL).
    pub fn tray_locked(&self) -> bool {
        self.state().locked
    }
}

impl State {
    fn media(&self) -> Option<Media> {
        self.media
    }

    fn sequential(&self) -> bool {
        self.media
            .is_some_and(|m| m.model() == WriteModel::Sequential)
    }

    fn unit(&self) -> u64 {
        u64::from(self.media.map_or(1, |m| m.blocking()))
    }

    fn written_any(&self) -> bool {
        !self.durable.is_empty() || !self.cache.is_empty()
    }

    /// Moves the cache onto the disc; on sequential media pads the last unit.
    fn flush(&mut self, survive: Survive) {
        let take = match survive {
            Survive::None => 0,
            Survive::All => self.cache.len(),
            Survive::Prefix(n) => n.min(self.cache.len()),
        };
        let full = take == self.cache.len();
        let cache = std::mem::take(&mut self.cache);
        let mut top = None;
        let unit = self.unit();
        let (mut kept, mut dropped) = (Vec::new(), Vec::new());
        for (i, (lba, data)) in cache.into_iter().enumerate() {
            if i < take {
                self.durable.insert(lba, data);
                top = Some(lba);
                kept.push(lba / unit);
                // A whole write of a unit mends it (writes to overwrite media are whole units).
                if full {
                    self.damaged.remove(&(lba / unit));
                }
            } else {
                dropped.push(lba / unit);
            }
        }
        // A DVD ECC block or BD cluster that was only partly written cannot be read: neither old
        // nor new.
        for u in kept {
            if dropped.contains(&u) {
                self.damaged.insert(u);
            }
        }
        if self.sequential() {
            // What the disc holds now is the next writable address; what was only in the cache is gone.
            let end = match top {
                Some(t) => {
                    let unit = self.unit();
                    let end = t + 1;
                    let padded = if self.pad_on_sync {
                        end.div_ceil(unit) * unit
                    } else {
                        end
                    };
                    for lba in end..padded {
                        self.durable.entry(lba).or_insert_with(|| vec![0u8; SECTOR]);
                    }
                    padded
                }
                None => self.synced,
            };
            self.nwa = end;
            self.synced = end;
        }
    }

    fn block(&self, lba: u64) -> Option<&Vec<u8>> {
        self.cache
            .iter()
            .rev()
            .find(|(l, _)| *l == lba)
            .map(|(_, d)| d)
            .or_else(|| self.durable.get(&lba))
    }

    fn last_recorded(&self) -> Option<u64> {
        (self.nwa > self.open_start).then(|| self.nwa - 1)
    }

    fn disc_status(&self) -> u8 {
        if self.sequential() {
            if self.finalized {
                2
            } else if self.written_any() || !self.tracks.is_empty() {
                1
            } else {
                0
            }
        } else {
            2
        }
    }

    fn profile(&self) -> u16 {
        self.media.map_or(0, |m| m.profile().0)
    }

    /// READ DISC INFORMATION's session fields: the number of sessions (an empty last session counts, as
    /// on a blank disc), the status of the last session (0 empty, 1 incomplete, 3 complete), and
    /// its first and last track numbers (an empty session has the one it would write).
    fn session_view(&self) -> (u16, u8, u16, u16) {
        let closed = self.tracks.len() as u16;
        if !self.sequential() {
            return (1, 3, 1, 1);
        }
        if self.finalized {
            return (self.sessions_closed, 3, self.session_first_track, closed);
        }
        let open_data = self.last_recorded().is_some();
        let content = closed >= self.session_first_track || open_data;
        let last = if open_data || !content {
            closed + 1
        } else {
            closed
        };
        (
            self.sessions_closed + 1,
            u8::from(content),
            self.session_first_track,
            last,
        )
    }

    fn open_track_number(&self) -> u16 {
        self.tracks.len() as u16 + 1
    }
}

fn put(out: &mut [u8], at: usize, v: &[u8]) {
    out[at..at + v.len()].copy_from_slice(v);
}

fn be32(cdb: &[u8], at: usize) -> u64 {
    u64::from(u32::from_be_bytes([
        cdb[at],
        cdb[at + 1],
        cdb[at + 2],
        cdb[at + 3],
    ]))
}

fn be16(cdb: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([cdb[at], cdb[at + 1]]))
}

fn give(data: Data<'_>, answer: &[u8]) -> Completion {
    let n = match data {
        Data::In(buf) => {
            let n = buf.len().min(answer.len());
            buf[..n].copy_from_slice(&answer[..n]);
            n
        }
        _ => 0,
    };
    Completion::good(n)
}

impl Transport for EmulatedDrive {
    fn execute(&self, cdb: &[u8], data: Data<'_>, _timeout: Duration) -> io::Result<Completion> {
        let mut s = self.state();
        s.commands += 1;
        if let Some(cut) = &s.cut
            && s.commands > cut.at
            && !s.dead
        {
            let survive = cut.survive;
            s.flush(survive);
            s.dead = true;
        }
        if s.dead {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "the emulated drive lost power",
            ));
        }
        let Some(&opcode) = cdb.first() else {
            return check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0));
        };
        let need = match opcode {
            0x00 | 0x03 | 0x12 | 0x1b | 0x1e => 6,
            0xbb | 0xb6 => 12,
            _ => 10,
        };
        if cdb.len() != need {
            return check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0));
        }
        let result = Self::dispatch(&mut s, opcode, cdb, data);
        if let Ok(Completion {
            status: 2, sense, ..
        }) = &result
            && let Some(x) = Sense::parse(sense)
        {
            s.last_sense = x;
        }
        result
    }

    fn max_transfer(&self) -> usize {
        64 * 1024
    }
}

impl EmulatedDrive {
    fn dispatch(s: &mut State, opcode: u8, cdb: &[u8], data: Data<'_>) -> io::Result<Completion> {
        // Commands that work with no disc.
        match opcode {
            op::REQUEST_SENSE => {
                let a = s.last_sense.to_fixed();
                s.last_sense = NO_SENSE;
                return Ok(give(data, &a[..a.len().min(usize::from(cdb[4]))]));
            }
            op::INQUIRY => {
                let mut a = [0u8; 36];
                a[0] = 5;
                a[1] = 0x80;
                a[4] = 31;
                put(&mut a, 8, b"ATLAS   ");
                put(&mut a, 16, b"EMULATED BURNER ");
                put(&mut a, 32, b"0001");
                return Ok(give(data, &a));
            }
            op::GET_CONFIGURATION => return Ok(Self::configuration(s, cdb, data)),
            _ => {}
        }
        if s.attention && opcode != op::GET_EVENT_STATUS {
            s.attention = false;
            return check(Sense::new(key::UNIT_ATTENTION, 0x28, 0));
        }
        let Some(media) = s.media() else {
            return match opcode {
                op::GET_EVENT_STATUS => Ok(give(data, &[0, 6, 4, 0x10, 0, 0, 0, 0])),
                op::START_STOP_UNIT | op::PREVENT_ALLOW => Ok(Completion::good(0)),
                _ => check(Sense::new(key::NOT_READY, 0x3a, 0)),
            };
        };
        match opcode {
            op::TEST_UNIT_READY | op::SET_CD_SPEED | op::SET_STREAMING | op::RESERVE_TRACK => {
                Ok(Completion::good(0))
            }
            op::GET_EVENT_STATUS => {
                let mut a = [0u8; 8];
                a[1] = 6;
                a[2] = 4;
                a[3] = 0x10;
                a[5] = 2;
                Ok(give(data, &a))
            }
            op::PREVENT_ALLOW => {
                s.locked = cdb[4] & 1 != 0;
                Ok(Completion::good(0))
            }
            op::START_STOP_UNIT => {
                if cdb[4] & 2 != 0 && cdb[4] & 1 == 0 {
                    if s.locked {
                        return check(Sense::new(key::ILLEGAL_REQUEST, 0x53, 2));
                    }
                    s.flush(Survive::All);
                    s.media = None;
                }
                Ok(Completion::good(0))
            }
            op::READ_CAPACITY_10 => {
                let last = if s.sequential() {
                    match s.last_recorded() {
                        Some(l) => l,
                        None if s.tracks.last().is_some() => s.tracks.last().map_or(0, |t| t.1 - 1),
                        None => return check(Sense::new(key::ILLEGAL_REQUEST, 0x30, 1)),
                    }
                } else {
                    s.blocks - 1
                };
                let mut a = [0u8; 8];
                put(&mut a, 0, &(last as u32).to_be_bytes());
                put(&mut a, 4, &(SECTOR as u32).to_be_bytes());
                Ok(give(data, &a))
            }
            op::READ_DISC_INFORMATION => {
                let mut a = [0u8; 34];
                a[1] = 32;
                let status = s.disc_status();
                let erasable = u8::from(media.model() == WriteModel::Overwrite) << 4;
                let (sessions, session_status, first, last) = s.session_view();
                a[2] = erasable | (session_status << 2) | status;
                a[3] = 1;
                a[4] = sessions as u8;
                a[5] = first as u8;
                a[6] = last as u8;
                put(&mut a, 20, &[0xff; 4]);
                Ok(give(data, &a))
            }
            op::READ_TRACK_INFORMATION => Ok(Self::track_information(s, cdb, data)),
            op::MODE_SENSE_10 => {
                let mut a = vec![0u8; 8 + 52];
                put(&mut a, 8, &s.write_page);
                a[8] = 0x05;
                a[9] = 50;
                let n = (a.len() - 2) as u16;
                put(&mut a, 0, &n.to_be_bytes());
                Ok(give(data, &a))
            }
            op::MODE_SELECT_10 => {
                if let Data::Out(d) = data
                    && d.len() >= 8 + 52
                    && d[8] & 0x3f == 0x05
                {
                    s.write_page.copy_from_slice(&d[8..8 + 52]);
                    return Ok(Completion::good(d.len()));
                }
                check(Sense::new(key::ILLEGAL_REQUEST, 0x26, 0))
            }
            op::READ_10 => {
                let (lba, n) = (be32(cdb, 2), be16(cdb, 7) as u64);
                let Data::In(buf) = data else {
                    return check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0));
                };
                if buf.len() as u64 != n * SECTOR as u64 {
                    return check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0));
                }
                let readable = if s.sequential() { s.nwa } else { s.blocks };
                if lba + n > readable {
                    return check(Sense::new(key::ILLEGAL_REQUEST, 0x21, 0));
                }
                let unit = u64::from(media.blocking());
                if (lba / unit..=(lba + n - 1) / unit).any(|u| s.damaged.contains(&u)) {
                    return check(Sense::new(key::MEDIUM_ERROR, 0x11, 0));
                }
                for (i, chunk) in buf.chunks_mut(SECTOR).enumerate() {
                    match s.block(lba + i as u64) {
                        Some(b) => chunk.copy_from_slice(b),
                        None => chunk.fill(0),
                    }
                }
                Ok(Completion::good(buf.len()))
            }
            op::WRITE_10 => Self::write(s, media, cdb, data),
            op::SYNCHRONIZE_CACHE => {
                s.flush(Survive::All);
                Ok(Completion::good(0))
            }
            op::CLOSE_TRACK_SESSION => Self::close(s, media, cdb),
            _ => check(Sense::new(key::ILLEGAL_REQUEST, 0x20, 0)),
        }
    }

    fn configuration(s: &State, cdb: &[u8], data: Data<'_>) -> Completion {
        let mut body: Vec<u8> = Vec::new();
        let mut feature = |code: u16, current: bool, d: &[u8]| {
            body.extend_from_slice(&code.to_be_bytes());
            body.push(0x04 | u8::from(current));
            body.push(d.len() as u8);
            body.extend_from_slice(d);
        };
        let media = s.media;
        feature(
            0x0000,
            true,
            &[
                media.map_or(0, |m| (m.profile().0 >> 8) as u8),
                media.map_or(0, |m| m.profile().0 as u8),
                1,
                0,
            ],
        );
        feature(0x0001, true, &[0, 0, 0, 2, 0x03, 0, 0, 0]);
        feature(0x0003, true, &[0x29, 0, 0, 0]);
        if s.writer {
            match media {
                Some(Media::DvdPlusR) => feature(0x002b, true, &[1, 0, 0, 0]),
                Some(Media::DvdPlusRw) => {
                    feature(0x002a, true, &[1, 0, 0, 0]);
                    feature(0x0020, true, &[0, 0, 0, 0, 0, 0, 8, 0, 0, 16, 0, 0]);
                }
                Some(Media::BdRe) => {
                    let last = (s.blocks - 1) as u32;
                    let mut d = [0u8; 12];
                    put(&mut d, 0, &last.to_be_bytes());
                    put(&mut d, 4, &(SECTOR as u32).to_be_bytes());
                    put(&mut d, 8, &32u16.to_be_bytes());
                    feature(0x0020, true, &d);
                    feature(
                        0x0041,
                        true,
                        &[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                    );
                }
                Some(Media::DvdRw) => {
                    feature(0x0026, true, &[0, 0, 0, 0]);
                    feature(0x002f, true, &[0x40, 0, 0, 0]);
                }
                Some(Media::DvdRam) => {
                    feature(0x0020, true, &[0, 0, 0, 0, 0, 0, 8, 0, 0, 16, 0, 0])
                }
                _ => {}
            }
        }
        let rt = cdb[1] & 3;
        let mut out = vec![0u8; 8];
        put(&mut out, 0, &((body.len() + 4) as u32).to_be_bytes());
        put(&mut out, 6, &s.profile().to_be_bytes());
        if rt == 0 {
            out.extend(body);
        }
        give(data, &out)
    }

    fn track_information(s: &State, cdb: &[u8], data: Data<'_>) -> Completion {
        if cdb[1] & 3 != 1 {
            return Completion {
                status: 2,
                sense: Sense::new(key::ILLEGAL_REQUEST, 0x24, 0)
                    .to_fixed()
                    .to_vec(),
                transferred: 0,
            };
        }
        let n = be32(cdb, 2);
        let mut a = [0u8; 36];
        a[1] = 34;
        let bad = || Completion {
            status: 2,
            sense: Sense::new(key::ILLEGAL_REQUEST, 0x24, 0)
                .to_fixed()
                .to_vec(),
            transferred: 0,
        };
        if !s.sequential() {
            if n != 1 {
                return bad();
            }
            a[2] = 1;
            a[3] = 1;
            put(&mut a, 24, &(s.blocks as u32).to_be_bytes());
            return give(data, &a);
        }
        let open = u64::from(s.open_track_number());
        let n = if n == 0xff { open } else { n };
        if n == 0 || n > open {
            return bad();
        }
        if n < open {
            let (start, end) = s.tracks[n as usize - 1];
            a[2] = n as u8;
            a[3] = 1;
            a[7] = 2;
            put(&mut a, 8, &(start as u32).to_be_bytes());
            put(&mut a, 24, &((end - start) as u32).to_be_bytes());
            put(&mut a, 28, &((end - 1) as u32).to_be_bytes());
            return give(data, &a);
        }
        if s.finalized {
            return bad();
        }
        let blank = s.nwa == s.open_start && s.open_start == 0 && s.tracks.is_empty();
        a[2] = n as u8;
        a[3] = (s.sessions_closed + 1) as u8;
        a[6] = if blank { 0x40 } else { 0 };
        a[7] = 1 | if s.last_recorded().is_some() { 2 } else { 0 };
        put(&mut a, 8, &(s.open_start as u32).to_be_bytes());
        put(&mut a, 12, &(s.nwa as u32).to_be_bytes());
        put(&mut a, 16, &((s.blocks - s.nwa) as u32).to_be_bytes());
        put(&mut a, 20, &(s.unit() as u32).to_be_bytes());
        put(
            &mut a,
            24,
            &((s.blocks - s.open_start) as u32).to_be_bytes(),
        );
        if let Some(l) = s.last_recorded() {
            put(&mut a, 28, &(l as u32).to_be_bytes());
        }
        give(data, &a)
    }

    fn write(s: &mut State, media: Media, cdb: &[u8], data: Data<'_>) -> io::Result<Completion> {
        let (lba, n) = (be32(cdb, 2), be16(cdb, 7) as u64);
        let Data::Out(buf) = data else {
            return check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0));
        };
        if !s.writer || s.finalized {
            return check(Sense::new(key::ILLEGAL_REQUEST, 0x64, 0));
        }
        if buf.len() as u64 != n * SECTOR as u64 || n == 0 {
            return check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0));
        }
        if lba + n > s.blocks {
            return check(Sense::new(key::ILLEGAL_REQUEST, 0x21, 0));
        }
        if s.sequential() {
            if lba != s.nwa {
                return check(Sense::new(key::ILLEGAL_REQUEST, 0x21, 2));
            }
            s.nwa += n;
        } else {
            let unit = u64::from(media.blocking());
            if lba % unit != 0 || n % unit != 0 {
                return check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0));
            }
        }
        for (i, chunk) in buf.chunks(SECTOR).enumerate() {
            s.cache.push((lba + i as u64, chunk.to_vec()));
        }
        Ok(Completion::good(buf.len()))
    }

    fn close(s: &mut State, media: Media, cdb: &[u8]) -> io::Result<Completion> {
        s.flush(Survive::All);
        if !s.sequential() {
            return Ok(Completion::good(0));
        }
        let func = cdb[2] & 7;
        let has_data = s.last_recorded().is_some();
        match func {
            1 | 2 | 5 | 3 => {
                if has_data {
                    s.tracks.push((s.open_start, s.nwa));
                    s.open_start = s.nwa;
                }
                match func {
                    2 => {
                        s.sessions_closed += 1;
                        s.session_first_track = s.open_track_number();
                    }
                    5 => {
                        if s.tracks.len() as u16 >= s.session_first_track {
                            s.sessions_closed += 1;
                        }
                        s.finalized = true;
                    }
                    _ => {}
                }
                let _ = media;
                Ok(Completion::good(0))
            }
            _ => check(Sense::new(key::ILLEGAL_REQUEST, 0x24, 0)),
        }
    }
}
