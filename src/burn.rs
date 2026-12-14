// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A burn: one stream of chunks written to a disc the way its media wants them, then closed.
//!
//! The stream is plan-agnostic: `(first block, whole blocks, commit)` triples in ascending, contiguous
//! order, the same shape as `atlas-udf`'s `AppendPlan::stream` hands out. On DVD+R and BD-R the
//! first chunk with `commit` set is preceded by a flush (SYNCHRONIZE CACHE), so everything before it
//! is on the disc before the part that makes it reachable (the volume's VAT) is written. **Not on CD-R
//! and DVD-R**: MMC-3 (5.38) says a flush during a write there forces an under-run (track at once pads
//! or ends the track, incremental recording links), so those two are written as one uninterrupted
//! stream and flushed once at the end (Julian, 2026-12-13); the drive records a track in order, so the
//! commit still lands after its data, and the next writable address is checked after the last flush.
//!
//! The tray is locked for the whole burn and unlocked on every way out, errors included.

use crate::drive::{Drive, DriveState};
use crate::error::{Error, Result};
use crate::media::{Media, WriteModel};
use crate::mmc::{Close, SECTOR, WriteParams};

/// What a burn is told.
#[derive(Debug, Clone, Copy, Default)]
pub struct BurnOptions {
    /// Close the disc for good after the burn ("Finish disc"). Off: the disc stays appendable where
    /// the media allows it.
    pub finish_disc: bool,
    /// Do not ask for the highest speed (a test of the slow path).
    pub keep_speed: bool,
    /// How many blocks the stream will hold, when the caller knows (a plan's `end_sector` less its
    /// first). DVD-R needs it: a track's size is fixed before the first write.
    pub expected_blocks: Option<u64>,
}

/// What a burn did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BurnReport {
    /// First block written.
    pub first_block: u64,
    /// One past the last block written.
    pub end_block: u64,
    /// The disc was closed for good.
    pub finished: bool,
}

/// Lets the tray open again when it goes out of scope.
struct TrayLock<'a>(&'a Drive);

impl<'a> TrayLock<'a> {
    fn new(drive: &'a Drive) -> Result<Self> {
        drive.prevent_removal(true)?;
        Ok(Self(drive))
    }
}

impl Drop for TrayLock<'_> {
    fn drop(&mut self) {
        // A drive that is gone cannot unlock; there is nothing more to do about it.
        let _ = self.0.prevent_removal(false);
    }
}

/// The write parameters a burn sets, from the media and the write model.
pub fn write_params_for(media: Media, state: &DriveState) -> WriteParams {
    let cd = matches!(media, Media::CdR | Media::CdRw);
    let overwrite = media.model() == WriteModel::Overwrite;
    WriteParams {
        // CD-R is written track at once (1); DVD-R, DVD+R and BD-R incrementally (0); rewritable
        // media take packet writes (0) at their fixed size.
        write_type: u8::from(media == Media::CdR),
        burn_free: true,
        test_write: false,
        // Keep the disc open for another session unless the caller finishes it.
        multi_session: 3,
        fixed_packet: overwrite && cd,
        packet_size: if overwrite && cd { state.blocking } else { 0 },
    }
}

/// Reads the drive's state for planning a burn, first closing a reserved track nothing was written
/// to (what a DVD-R burn that was cut or failed leaves: the drive refuses a second reservation
/// until it is closed). Closing pads the track with zeros, as it would have been; the space was
/// lost when it was reserved, and it moves the next writable address, so **plan the burn's
/// addresses from the state this returns**. [`burn`] does the same first, and fails with
/// [`Error::Misaligned`] if the plan was made from an older state.
pub fn prepare(drive: &Drive) -> Result<DriveState> {
    let mut state = drive.state()?;
    if let Some(stale) = state.track.as_ref().filter(|t| t.reserved) {
        drive.close(Close::Track(stale.track))?;
        state = drive.state()?;
        if state.track.as_ref().is_some_and(|t| t.reserved) {
            return Err(Error::Unsupported(
                "the disc has a reserved track that will not close",
            ));
        }
    }
    Ok(state)
}

/// Writes a stream to the disc in `drive` and closes what it wrote.
///
/// `produce` is called once with the most blocks it should hand over at a time and the sink to
/// hand them to; it returns when the stream is complete. The sink takes `(first block, data,
/// commit)`; `data` is whole blocks.
///
/// Sequential media (write once): the first chunk must start at the drive's next writable address,
/// and the first chunk of the commit must still be at the drive's next writable address after the
/// flush (DVD+R and BD-R; on CD-R and DVD-R the address is checked after the last flush instead, see
/// the module), else [`Error::Misaligned`] (the drive padded the last unit: the plan was not aligned
/// to the media's write unit). Overwrite media: every chunk starts and ends on a write unit.
pub fn burn<P>(drive: &Drive, options: BurnOptions, produce: P) -> Result<BurnReport>
where
    P: FnOnce(u32, &mut dyn FnMut(u64, &[u8], bool) -> Result<()>) -> Result<()>,
{
    let state = prepare(drive)?;
    if !state.can_write() {
        return Err(Error::Unsupported("this drive or disc cannot be written"));
    }
    let media = state
        .media
        .ok_or(Error::Unsupported("no writable disc in the drive"))?;
    let sequential = media.model() == WriteModel::Sequential;
    let unit = u64::from(state.blocking.max(1));
    let track = state
        .track
        .as_ref()
        .ok_or(Error::Unsupported("the disc has no track to write to"))?;
    let start_wanted = if sequential {
        u64::from(
            track
                .next_writable
                .ok_or(Error::Malformed("the drive gave no next writable address"))?,
        )
    } else {
        0
    };
    let track_number = track.track;

    let _lock = TrayLock::new(drive)?;
    if !options.keep_speed {
        // Some drives refuse a speed they do not have; they write at their own then.
        let _ = drive.set_max_speed();
    }
    drive.set_write_params(&write_params_for(media, &state))?;
    let mut reserved_here = false;
    let result = run(
        drive,
        options,
        &Plan {
            media,
            unit,
            sequential,
            start_wanted,
            track_number,
        },
        &mut reserved_here,
        produce,
    );
    if result.is_err() && reserved_here {
        // A failed burn must not leave its reservation behind: the next burn would be refused
        // until someone closed it. Best effort: the drive may be gone.
        let _ = drive.sync();
        let _ = drive.close(Close::Track(track_number));
    }
    result
}

/// What `burn` worked out before it locked the tray.
struct Plan {
    media: Media,
    unit: u64,
    sequential: bool,
    start_wanted: u64,
    track_number: u16,
}

fn run<P>(
    drive: &Drive,
    options: BurnOptions,
    plan: &Plan,
    reserved_here: &mut bool,
    produce: P,
) -> Result<BurnReport>
where
    P: FnOnce(u32, &mut dyn FnMut(u64, &[u8], bool) -> Result<()>) -> Result<()>,
{
    let Plan {
        media,
        unit,
        sequential,
        start_wanted,
        track_number,
    } = *plan;
    if media == Media::DvdR {
        // The track's size is fixed before the first write; the drive pads what is not written.
        let blocks = options.expected_blocks.ok_or(Error::InvalidArgument(
            "DVD-R needs the length of the burn before it starts",
        ))?;
        let reserved = blocks.div_ceil(unit) * unit;
        drive.reserve_track(
            u32::try_from(reserved).map_err(|_| Error::InvalidArgument("the burn is too long"))?,
        )?;
        *reserved_here = true;
    }

    let max_blocks = u32::try_from(drive.max_transfer() / SECTOR)
        .unwrap_or(u32::MAX)
        .max(1);
    let mut first: Option<u64> = None;
    let mut next = 0u64;
    let mut committed = false;
    let mid_flush = !matches!(media, Media::CdR | Media::DvdR);
    produce(max_blocks, &mut |at, data, commit| {
        if data.is_empty() || !data.len().is_multiple_of(SECTOR) {
            return Err(Error::InvalidArgument("a chunk is whole blocks"));
        }
        let blocks = (data.len() / SECTOR) as u64;
        match first {
            None => {
                if sequential && at != start_wanted {
                    return Err(Error::Misaligned {
                        wanted: at,
                        next: start_wanted,
                    });
                }
                if !sequential && (!at.is_multiple_of(unit) || !blocks.is_multiple_of(unit)) {
                    return Err(Error::InvalidArgument(
                        "an overwrite write starts and ends on a write unit",
                    ));
                }
                first = Some(at);
            }
            Some(_) if at != next && sequential => {
                return Err(Error::InvalidArgument("chunks are contiguous"));
            }
            Some(_) => {}
        }
        if commit && !committed {
            committed = true;
            // A flush here would end the track on CD-R and link on DVD-R: write straight on.
            if mid_flush {
                drive.sync()?;
            }
            if sequential && mid_flush {
                let now = drive.state()?;
                let nwa = now
                    .track
                    .and_then(|t| t.next_writable)
                    .map(u64::from)
                    .ok_or(Error::Malformed("the drive gave no next writable address"))?;
                if nwa != at {
                    return Err(Error::Misaligned {
                        wanted: at,
                        next: nwa,
                    });
                }
            }
        }
        drive.write(at, data)?;
        next = at + blocks;
        Ok(())
    })?;

    let first_block = first.ok_or(Error::InvalidArgument("nothing to burn"))?;
    drive.sync()?;
    if sequential && !mid_flush {
        // The address the commit was planned for could only be checked now, after the one flush.
        let nwa = drive
            .state()?
            .track
            .and_then(|t| t.next_writable)
            .map(u64::from)
            .ok_or(Error::Malformed("the drive gave no next writable address"))?;
        // The drive pads a last unit that is not whole; anything else moved the address.
        let padded = next.div_ceil(unit) * unit;
        if nwa != next && nwa != padded {
            return Err(Error::Misaligned {
                wanted: next,
                next: nwa,
            });
        }
    }
    let mut finished = false;
    if sequential {
        drive.close(Close::Track(track_number))?;
        if options.finish_disc {
            drive.close(Close::Finalize)?;
            finished = true;
        }
    }
    Ok(BurnReport {
        first_block,
        end_block: next,
        finished,
    })
}
