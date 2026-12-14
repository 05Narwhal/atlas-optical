// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! One drive: the commands as methods, the disc's state in one value, reading as a block source.

use std::sync::Arc;
use std::time::{Duration, Instant};

use atlas_fs_core::error::{Error as CoreError, Result as CoreResult};
use atlas_fs_core::io::block::{BlockSource, BlockTarget, check_range};

use crate::error::{Error, Result};
use crate::media::Media;
use crate::mmc::{
    self, Capacity, Close, Configuration, DiscInfo, DiscStatus, Inquiry, MediaEvent, SECTOR,
    TrackAddr, TrackInfo, WriteParams,
};
use crate::sense::Sense;
use crate::transport::{Completion, Data, Transport};

const SHORT: Duration = Duration::from_secs(30);
/// SYNCHRONIZE CACHE and CLOSE TRACK SESSION can take minutes on a disc.
const LONG: Duration = Duration::from_secs(600);
/// The largest answer asked for (GET CONFIGURATION with every feature is a few kilobytes).
const MAX_ANSWER: usize = 65535;

/// One optical drive, over any [`Transport`].
#[derive(Clone)]
pub struct Drive {
    transport: Arc<dyn Transport>,
}

/// Whether the drive can be used right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ready {
    /// A disc is loaded and the drive is ready.
    Ready,
    /// A disc is loaded and the drive is working on it (spinning up, a long operation).
    Busy,
    /// No disc, or the tray is open.
    NoDisc,
}

/// What a drive and the disc in it are, in one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveState {
    /// The drive can write (its write features, not the media it lists).
    pub writer: bool,
    /// The kind of disc, `None` for no disc, a ROM disc or a kind this layer does not write.
    pub media: Option<Media>,
    /// The profile the drive reports for the disc in it (0 with none).
    pub profile: u16,
    /// READ DISC INFORMATION; `None` for media that have none (ROM).
    pub disc: Option<DiscInfo>,
    /// The track new data goes to (blank, or the incomplete one), when the disc has one.
    pub track: Option<TrackInfo>,
    /// Blocks per write unit the drive wants writes aligned to.
    pub blocking: u32,
}

impl DriveState {
    /// "Blank DVD+R", "DVD+R, 1.2 GB free, appendable", "CD-RW", "DVD-R, finalized".
    pub fn label(&self) -> String {
        let Some(media) = self.media else {
            return if self.profile == 0 {
                "No disc".to_string()
            } else {
                "Disc".to_string()
            };
        };
        let name = media.name();
        let free = self
            .track
            .as_ref()
            .map(|t| u64::from(t.free_blocks) * SECTOR as u64);
        match (self.disc.as_ref().map(|d| d.status), free) {
            _ if !media.is_write_once() => name.to_string(),
            (Some(DiscStatus::Empty), _) => format!("Blank {name}"),
            (Some(DiscStatus::Incomplete), Some(free)) => {
                format!("{name}, {} free, appendable", size_text(free))
            }
            (Some(DiscStatus::Complete), _) => format!("{name}, finalized"),
            _ => name.to_string(),
        }
    }

    /// The drive can write to this disc as it is: a writer, a writable kind, and room.
    pub fn can_write(&self) -> bool {
        let Some(media) = self.media else {
            return false;
        };
        if !self.writer {
            return false;
        }
        match (media.is_write_once(), self.disc.as_ref().map(|d| d.status)) {
            (true, Some(DiscStatus::Complete)) | (true, None) => false,
            (true, Some(_)) => self
                .track
                .as_ref()
                .is_some_and(|t| t.next_writable.is_some() && t.free_blocks > 0),
            (false, _) => true,
        }
    }
}

fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i + 1 < UNITS.len() {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

impl Drive {
    /// A drive reached through `transport`.
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self { transport }
    }

    /// Runs one command and returns the bytes moved, never more than the buffer holds. CHECK
    /// CONDITION becomes [`Error::Check`] with the sense data parsed; another bad status becomes
    /// [`Error::Status`].
    pub fn run(&self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<usize> {
        let opcode = cdb.first().copied().unwrap_or(0);
        let capacity = match &data {
            Data::None => 0,
            Data::In(b) => b.len(),
            Data::Out(b) => b.len(),
        };
        let Completion {
            status,
            sense,
            transferred,
        } = self.transport.execute(cdb, data, timeout)?;
        match status {
            0 => Ok(transferred.min(capacity)),
            2 => {
                let sense = Sense::parse(&sense).unwrap_or(Sense::new(0, 0, 0));
                Err(Error::Check { opcode, sense })
            }
            status => Err(Error::Status { opcode, status }),
        }
    }

    fn answer(&self, cdb: &[u8], alloc: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; alloc.min(MAX_ANSWER)];
        let n = self.run(cdb, Data::In(&mut buf), SHORT)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// INQUIRY.
    pub fn inquiry(&self) -> Result<Inquiry> {
        Inquiry::parse(&self.answer(&mmc::inquiry(96), 96)?)
    }

    /// TEST UNIT READY, read as the three states the app cares about.
    pub fn ready(&self) -> Result<Ready> {
        match self.run(&mmc::test_unit_ready(), Data::None, SHORT) {
            Ok(_) => Ok(Ready::Ready),
            Err(Error::Check { sense, .. }) if sense.is_no_medium() => Ok(Ready::NoDisc),
            Err(Error::Check { sense, .. }) if sense.is_busy() => Ok(Ready::Busy),
            // A fresh disc raises UNIT ATTENTION once; the next command is the real answer.
            Err(Error::Check { sense, .. }) if sense.key == crate::sense::key::UNIT_ATTENTION => {
                Ok(Ready::Busy)
            }
            Err(e) => Err(e),
        }
    }

    /// Polls until the drive is ready, at most `max`. A drive with no disc is [`Error::Unsupported`];
    /// one that stays busy is [`Error::Timeout`].
    pub fn wait_ready(&self, max: Duration) -> Result<()> {
        let end = Instant::now() + max;
        let mut polls = 0u32;
        loop {
            match self.ready()? {
                Ready::Ready => return Ok(()),
                Ready::NoDisc => return Err(Error::Unsupported("no disc in the drive")),
                Ready::Busy => {}
            }
            polls += 1;
            if Instant::now() >= end || polls > 100_000 {
                return Err(Error::Timeout("the drive did not become ready"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// GET CONFIGURATION, all features, in two steps: the header for the length, then the whole answer.
    pub fn configuration(&self) -> Result<Configuration> {
        let head = self.answer(&mmc::get_configuration(0, 0, 8), 8)?;
        let declared = head
            .get(..4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
            .unwrap_or(0);
        let want = usize::try_from(declared)
            .unwrap_or(MAX_ANSWER)
            .saturating_add(4)
            .clamp(8, MAX_ANSWER);
        Configuration::parse(&self.answer(&mmc::get_configuration(0, 0, want as u16), want)?)
    }

    /// READ DISC INFORMATION.
    pub fn disc_info(&self) -> Result<DiscInfo> {
        DiscInfo::parse(&self.answer(&mmc::read_disc_information(34), 34)?)
    }

    /// READ TRACK INFORMATION.
    pub fn track_info(&self, addr: TrackAddr) -> Result<TrackInfo> {
        TrackInfo::parse(&self.answer(&mmc::read_track_information(addr, 48), 48)?)
    }

    /// READ CAPACITY (10).
    pub fn capacity(&self) -> Result<Capacity> {
        Capacity::parse(&self.answer(&mmc::read_capacity_10(), 8)?)
    }

    /// GET EVENT STATUS NOTIFICATION, media class.
    pub fn media_event(&self) -> Result<Option<MediaEvent>> {
        MediaEvent::parse(&self.answer(&mmc::get_event_status(0x10, 8), 8)?)
    }

    /// What the drive and disc are. A drive with no disc answers with `media: None`.
    pub fn state(&self) -> Result<DriveState> {
        let config = self.configuration()?;
        let writer = config.is_writer();
        let profile = config.current_profile;
        let media = Media::from_profile(mmc::Profile(profile));
        let Some(media) = media else {
            return Ok(DriveState {
                writer,
                media: None,
                profile,
                disc: None,
                track: None,
                blocking: 1,
            });
        };
        let disc = self.disc_info().ok();
        // The track new data goes to: the blank track on a blank disc, the incomplete one on an
        // appendable disc (0xff). Overwrite media have one track.
        let track = match disc.as_ref().map(|d| d.status) {
            Some(DiscStatus::Empty) => self.track_info(TrackAddr::Track(1)).ok(),
            Some(DiscStatus::Incomplete) => self
                .track_info(TrackAddr::Track(0xff))
                .or_else(|_| {
                    self.track_info(TrackAddr::Track(u32::from(
                        disc.as_ref().map_or(1, |d| d.last_session_last_track),
                    )))
                })
                .ok(),
            _ => self.track_info(TrackAddr::Track(1)).ok(),
        };
        let blocking = config
            .blocking()
            .filter(|&b| b > 0)
            .unwrap_or_else(|| media.blocking());
        Ok(DriveState {
            writer,
            media: Some(media),
            profile,
            disc,
            track,
            blocking,
        })
    }

    /// Reads `buf.len()` bytes (whole blocks) from block `lba`, directly into `buf`.
    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        if !buf.len().is_multiple_of(SECTOR) {
            return Err(Error::InvalidArgument("reads are whole blocks"));
        }
        let per = (self.transport.max_transfer() / SECTOR).clamp(1, 0xffff);
        let mut at = lba;
        for chunk in buf.chunks_mut(per * SECTOR) {
            let blocks = chunk.len() / SECTOR;
            let start = u32::try_from(at)
                .map_err(|_| Error::InvalidArgument("block address past 32 bits"))?;
            let n = self.run(&mmc::read_10(start, blocks as u16), Data::In(chunk), SHORT)?;
            if n != chunk.len() {
                return Err(Error::Malformed("the drive moved fewer bytes than asked"));
            }
            at += blocks as u64;
        }
        Ok(())
    }

    /// Writes whole blocks at block `lba` (WRITE (10), split to the transport's transfer size). The
    /// drive's rules apply: the next writable address on sequential media, aligned units on others.
    pub fn write(&self, lba: u64, data: &[u8]) -> Result<()> {
        if !data.len().is_multiple_of(SECTOR) {
            return Err(Error::InvalidArgument("writes are whole blocks"));
        }
        let per = (self.transport.max_transfer() / SECTOR).clamp(1, 0xffff);
        let mut at = lba;
        for chunk in data.chunks(per * SECTOR) {
            let blocks = chunk.len() / SECTOR;
            let start = u32::try_from(at)
                .map_err(|_| Error::InvalidArgument("block address past 32 bits"))?;
            self.retry_busy(LONG, || {
                self.run(
                    &mmc::write_10(start, blocks as u16),
                    Data::Out(chunk),
                    SHORT,
                )
            })?;
            at += blocks as u64;
        }
        Ok(())
    }

    /// SYNCHRONIZE CACHE: everything written so far is on the disc when this returns.
    pub fn sync(&self) -> Result<()> {
        self.retry_busy(LONG, || {
            self.run(&mmc::synchronize_cache(), Data::None, LONG)
        })
        .map(|_| ())
    }

    /// CLOSE TRACK SESSION, waiting for the drive to finish.
    pub fn close(&self, what: Close) -> Result<()> {
        self.retry_busy(LONG, || {
            self.run(&mmc::close_track_session(what, false), Data::None, LONG)
        })
        .map(|_| ())
    }

    /// RESERVE TRACK: fixes the size of the next track (DVD-R, incremental recording). A track not
    /// written to its end is padded when it closes, and the padding is lost space.
    pub fn reserve_track(&self, blocks: u32) -> Result<()> {
        self.run(&mmc::reserve_track(blocks), Data::None, SHORT)
            .map(|_| ())
    }

    /// Locks the tray (`true`) or lets it open (PREVENT ALLOW MEDIUM REMOVAL).
    pub fn prevent_removal(&self, prevent: bool) -> Result<()> {
        self.run(&mmc::prevent_allow(prevent), Data::None, SHORT)
            .map(|_| ())
    }

    /// Opens the tray.
    pub fn eject(&self) -> Result<()> {
        self.run(&mmc::start_stop_unit(true, false), Data::None, SHORT)
            .map(|_| ())
    }

    /// The most bytes one command moves on this transport.
    pub fn max_transfer(&self) -> usize {
        self.transport.max_transfer()
    }

    /// Asks for the highest write speed (SET CD SPEED, which every drive takes).
    pub fn set_max_speed(&self) -> Result<()> {
        self.run(&mmc::set_cd_speed(0xffff, 0xffff), Data::None, SHORT)
            .map(|_| ())
    }

    /// Reads the Write Parameters page.
    pub fn write_params(&self) -> Result<WriteParams> {
        WriteParams::parse(&self.answer(&mmc::mode_sense_10(0x05, 0x3c), 0x3c)?)
    }

    /// Sets the Write Parameters page.
    pub fn set_write_params(&self, p: &WriteParams) -> Result<()> {
        // The mode data length of MODE SELECT's header is reserved: zero (`select_data` leaves it so).
        let data = p.select_data();
        self.run(
            &mmc::mode_select_10(data.len() as u16),
            Data::Out(&data),
            SHORT,
        )
        .map(|_| ())
    }

    /// Runs `f` again while the drive says it is busy (becoming ready, a long write), until `max`.
    fn retry_busy(&self, max: Duration, mut f: impl FnMut() -> Result<usize>) -> Result<usize> {
        let end = Instant::now() + max;
        loop {
            match f() {
                Err(Error::Check { sense, .. }) if sense.is_busy() && Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => return other,
            }
        }
    }

    /// The disc as a read-only block source (2048-byte blocks), sized by READ CAPACITY.
    pub fn source(&self) -> Result<DriveSource> {
        let cap = self.capacity()?;
        if cap.block_len as usize != SECTOR {
            return Err(Error::Unsupported("a disc that is not 2048 bytes a block"));
        }
        Ok(DriveSource {
            drive: self.clone(),
            blocks: cap.blocks(),
        })
    }
}

impl Drive {
    /// The disc of an overwrite medium (CD-RW, DVD+RW, DVD-RW, DVD-RAM, BD-RE) as a block target:
    /// byte-addressed writes, done as whole write units (32 blocks on a CD-RW, 16 on a DVD, 32 on a
    /// BD-RE) with the neighbouring bytes of a part-written unit read first. A write-once disc is
    /// burned, not written to a block at a time, and is refused here.
    pub fn target(&self) -> Result<DriveTarget> {
        let state = self.state()?;
        let media = state
            .media
            .ok_or(Error::Unsupported("no disc in the drive"))?;
        if media.is_write_once() {
            return Err(Error::Unsupported(
                "a write-once disc is burned, it has no block target",
            ));
        }
        if !state.can_write() {
            return Err(Error::Unsupported("this drive cannot write this disc"));
        }
        let unit = u64::from(state.blocking.max(1));
        let source = self.source()?;
        Ok(DriveTarget { source, unit })
    }
}

/// An overwrite disc as a [`BlockTarget`]: every write reaches the drive as whole write units, so
/// a drive that wants 32-block packets only ever gets them. A write that starts or ends inside a
/// unit reads that unit first and writes it back whole; a cut between the read and the write
/// leaves the unit as it was (the write is one command).
pub struct DriveTarget {
    source: DriveSource,
    unit: u64,
}

impl BlockSource for DriveTarget {
    fn len(&self) -> u64 {
        self.source.len()
    }

    fn sector_size(&self) -> u32 {
        self.source.sector_size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> CoreResult<()> {
        self.source.read_at(offset, buf)
    }
}

impl BlockTarget for DriveTarget {
    fn write_at(&self, offset: u64, buf: &[u8]) -> CoreResult<()> {
        check_range(offset, buf.len(), self.len())?;
        if buf.is_empty() {
            return Ok(());
        }
        let ub = self.unit * SECTOR as u64;
        let end = offset + buf.len() as u64;
        let drive = &self.source.drive;
        let block = |at: u64| at / SECTOR as u64;
        // Units entirely inside the write go straight from `buf`, in runs; a unit the write covers
        // only in part is read, patched and written whole.
        let write_run = |from: u64, to: u64| -> CoreResult<()> {
            if to > from {
                let (s, e) = ((from - offset) as usize, (to - offset) as usize);
                drive
                    .write(block(from), &buf[s..e])
                    .map_err(CoreError::from)?;
            }
            Ok(())
        };
        let edge = |unit_start: u64| -> CoreResult<()> {
            let mut unit = vec![0u8; ub as usize];
            drive
                .read(block(unit_start), &mut unit)
                .map_err(CoreError::from)?;
            let (from, to) = (offset.max(unit_start), end.min(unit_start + ub));
            let into = (from - unit_start) as usize;
            let n = (to - from) as usize;
            unit[into..into + n].copy_from_slice(&buf[(from - offset) as usize..][..n]);
            drive
                .write(block(unit_start), &unit)
                .map_err(CoreError::from)
        };
        let last_unit = (end - 1) / ub * ub;
        let mut run: Option<u64> = None;
        let mut u = offset / ub * ub;
        while u <= last_unit {
            if offset <= u && end >= u + ub {
                run.get_or_insert(u);
            } else {
                if let Some(from) = run.take() {
                    write_run(from, u)?;
                }
                edge(u)?;
            }
            u += ub;
        }
        if let Some(from) = run {
            write_run(from, last_unit + ub)?;
        }
        Ok(())
    }
    fn flush(&self) -> CoreResult<()> {
        self.source.drive.sync().map_err(CoreError::from)
    }
}

/// A disc read through the drive.
pub struct DriveSource {
    drive: Drive,
    blocks: u64,
}

impl BlockSource for DriveSource {
    fn len(&self) -> u64 {
        self.blocks * SECTOR as u64
    }

    fn sector_size(&self) -> u32 {
        SECTOR as u32
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> CoreResult<()> {
        check_range(offset, buf.len(), self.len())?;
        if buf.is_empty() {
            return Ok(());
        }
        let sector = SECTOR as u64;
        let first = offset / sector;
        let skip = (offset % sector) as usize;
        let end = offset + buf.len() as u64;
        if skip == 0 && buf.len().is_multiple_of(SECTOR) {
            return self.drive.read(first, buf).map_err(CoreError::from);
        }
        let blocks = (end.div_ceil(sector) - first) as usize;
        let mut tmp = vec![0u8; blocks * SECTOR];
        self.drive.read(first, &mut tmp).map_err(CoreError::from)?;
        buf.copy_from_slice(&tmp[skip..skip + buf.len()]);
        Ok(())
    }
}
