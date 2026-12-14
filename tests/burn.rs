// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The burn session on the emulated drive, for every media it models: order of operations, the
//! tray, the alignment check before the commit, and a power cut before every command.

#![cfg(feature = "testkit")]

use std::sync::Arc;
use std::time::Duration;

use atlas_optical::emu::{EmulatedDrive, Survive};
use atlas_optical::mmc::SECTOR;
use atlas_optical::sense::key;
use atlas_optical::{BurnOptions, Drive, Error, Media, WriteModel, burn};

const BLOCKS: u64 = 2048;

const MEDIA: [Media; 9] = [
    Media::CdR,
    Media::CdRw,
    Media::DvdR,
    Media::DvdPlusR,
    Media::DvdPlusRw,
    Media::DvdRw,
    Media::DvdRam,
    Media::BdR,
    Media::BdRe,
];

fn data(blocks: u64, seed: u8) -> Vec<u8> {
    (0..blocks as usize * SECTOR)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn disc(media: Media) -> (Arc<EmulatedDrive>, Drive) {
    let emu = Arc::new(EmulatedDrive::new(media, BLOCKS).unwrap());
    let drive = Drive::new(emu.clone());
    drive.wait_ready(Duration::from_secs(1)).unwrap();
    (emu, drive)
}

/// Three chunks of whole units, the last one the commit.
fn chunks(unit: u64) -> Vec<(u64, Vec<u8>, bool)> {
    vec![
        (0, data(2 * unit, 1), false),
        (2 * unit, data(unit, 2), false),
        (3 * unit, data(unit, 3), true),
    ]
}

fn run(drive: &Drive, list: &[(u64, Vec<u8>, bool)], finish: bool) -> atlas_optical::Result<()> {
    burn(
        drive,
        BurnOptions {
            finish_disc: finish,
            keep_speed: false,
            expected_blocks: Some(list.iter().map(|(_, d, _)| (d.len() / SECTOR) as u64).sum()),
        },
        |_max, sink| {
            for (at, d, commit) in list {
                sink(*at, d, *commit)?;
            }
            Ok(())
        },
    )
    .map(|_| ())
}

fn unit_of(media: Media) -> u64 {
    u64::from(media.blocking())
}

#[test]
fn a_burn_writes_in_order_closes_and_leaves_the_tray_free() {
    for media in MEDIA {
        let unit = unit_of(media);
        let list = chunks(unit);
        let (emu, drive) = disc(media);
        run(&drive, &list, false).unwrap();
        assert!(!emu.tray_locked(), "{media:?}");
        for (at, d, _) in &list {
            let mut back = vec![0u8; d.len()];
            drive.read(*at, &mut back).unwrap();
            assert_eq!(&back, d, "{media:?} at {at}");
        }
        if media.model() == WriteModel::Sequential {
            let t = drive.state().unwrap();
            let label = t.label();
            assert!(
                label.starts_with(media.name()) && label.ends_with("appendable"),
                "{label}"
            );
            // CD-R: the track is followed by its pre-gap, and the drive says so.
            let gap = if media == Media::CdR { 150 } else { 0 };
            assert_eq!(
                t.track.unwrap().next_writable,
                Some((4 * unit + gap) as u32),
                "{media:?}"
            );
        }
    }
}

#[test]
fn finish_disc_closes_a_write_once_disc_for_good() {
    let (_emu, drive) = disc(Media::DvdPlusR);
    run(&drive, &chunks(16), true).unwrap();
    let st = drive.state().unwrap();
    assert!(!st.can_write());
    let err = burn(&drive, BurnOptions::default(), |_, sink| {
        sink(64, &data(16, 9), true)
    })
    .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
}

#[test]
fn a_commit_that_the_flush_would_move_is_refused_before_it_is_written() {
    let (emu, drive) = disc(Media::DvdPlusR);
    // 20 blocks, then the commit at 20: the flush pads to 32, so the commit would land at 32.
    let list = vec![(0, data(20, 1), false), (20, data(12, 2), true)];
    let err = run(&drive, &list, false).unwrap_err();
    match err {
        Error::Misaligned { wanted, next } => assert_eq!((wanted, next), (20, 32)),
        other => panic!("{other}"),
    }
    assert!(err_text().contains("not aligned"));
    assert!(!emu.tray_locked(), "the tray is free after an error");
    // Nothing of the commit reached the disc.
    assert_eq!(
        drive.state().unwrap().track.unwrap().next_writable,
        Some(32)
    );
}

fn err_text() -> String {
    Error::Misaligned { wanted: 1, next: 2 }.to_string()
}

#[test]
fn a_failed_write_frees_the_tray() {
    for media in MEDIA {
        let unit = unit_of(media);
        let (emu, drive) = disc(media);
        // More than the disc holds: the drive refuses the last write.
        let list = vec![(0, data(unit, 1), false), (unit, data(BLOCKS, 2), true)];
        assert!(run(&drive, &list, false).is_err(), "{media:?}");
        assert!(!emu.tray_locked(), "{media:?}");
    }
}

#[test]
fn a_gap_in_a_write_once_stream_is_refused() {
    let (_emu, drive) = disc(Media::DvdPlusR);
    let list = vec![(0, data(16, 1), false), (32, data(16, 2), true)];
    assert!(matches!(
        run(&drive, &list, false),
        Err(Error::InvalidArgument(_))
    ));
}

#[test]
fn rewritable_media_refuse_a_write_off_the_unit() {
    for media in MEDIA.iter().filter(|m| m.model() == WriteModel::Overwrite) {
        let (_emu, drive) = disc(*media);
        let list = vec![(1, data(unit_of(*media), 1), true)];
        assert!(matches!(
            run(&drive, &list, false),
            Err(Error::InvalidArgument(_))
        ));
    }
}

/// A power cut before every command of a burn, with each fate of the unsynced blocks, on every
/// media. Afterwards the disc has no half-unit that reads as data, the drive's next writable
/// address is on a unit boundary, it is still writable, and **if the commit reads back whole, every
/// earlier chunk does too** (the flush before the commit).
#[test]
fn a_cut_before_every_command_never_shows_a_commit_without_its_data() {
    for media in MEDIA {
        let unit = unit_of(media);
        let list = chunks(unit);
        let total = {
            let (emu, drive) = disc(media);
            let before = emu.commands();
            run(&drive, &list, false).unwrap();
            emu.commands() - before
        };
        assert!(total >= 8, "{media:?}: {total} commands");
        for survive in [
            Survive::None,
            Survive::All,
            Survive::Prefix(3),
            Survive::Prefix(unit as usize + 5),
        ] {
            for cut in 0..=total {
                let (emu, drive) = disc(media);
                emu.plan_cut(cut, survive);
                let outcome = run(&drive, &list, false);
                assert_eq!(
                    outcome.is_err(),
                    cut + 1 < total, // the last command is the unlock, whose failure is ignored
                    "{media:?} cut {cut} {survive:?}"
                );
                emu.power_on();
                drive.wait_ready(Duration::from_secs(1)).unwrap();
                let whole = |at: u64, expect: &[u8]| {
                    let mut back = vec![0u8; expect.len()];
                    match drive.read(at, &mut back) {
                        Ok(()) => back == expect,
                        // A half-written unit is a medium error; past the end of what is recorded
                        // on write-once media, an illegal request. Neither is data.
                        Err(Error::Check { sense, .. }) => {
                            assert!(
                                matches!(sense.key, key::MEDIUM_ERROR | key::ILLEGAL_REQUEST),
                                "{media:?} cut {cut}: {sense}"
                            );
                            false
                        }
                        Err(e) => panic!("{e}"),
                    }
                };
                let commit_ok = whole(list[2].0, &list[2].1);
                if commit_ok {
                    for (at, d, _) in &list[..2] {
                        assert!(
                            whole(*at, d),
                            "{media:?} cut {cut} {survive:?}: the commit is there without its data"
                        );
                    }
                }
                if media.model() == WriteModel::Sequential {
                    if media == Media::DvdR {
                        // The reservation outlives the cut; closing the track pads and frees it.
                        let _ = drive.close(atlas_optical::mmc::Close::Track(1));
                        drive.reserve_track(unit as u32).unwrap();
                    }
                    let nwa =
                        u64::from(drive.state().unwrap().track.unwrap().next_writable.unwrap());
                    assert_eq!(nwa % unit, 0, "{media:?} cut {cut} {survive:?}");
                    drive.write(nwa, &data(unit, 7)).unwrap();
                } else {
                    drive.write(6 * unit, &data(unit, 7)).unwrap();
                }
            }
        }
    }
}

/// The burner takes every address from the drive and works out no gap of its own: a CD-R track
/// leaves a 150-block pre-gap, a stream that ignores it is refused with the drive's number, and
/// one that starts where the drive says goes through.
#[test]
fn a_second_burn_starts_where_the_drive_says_not_where_the_last_one_ended() {
    let (emu, drive) = disc(Media::CdR);
    run(&drive, &chunks(1), false).unwrap();
    let next = u64::from(drive.state().unwrap().track.unwrap().next_writable.unwrap());
    assert_eq!(next, 4 + 150);
    let stale = vec![(4, data(2, 1), true)];
    match run(&drive, &stale, false) {
        Err(Error::Misaligned { wanted, next }) => assert_eq!((wanted, next), (4, 154)),
        other => panic!("{other:?}"),
    }
    assert!(!emu.tray_locked());
    let right = vec![(next, data(2, 5), true)];
    run(&drive, &right, false).unwrap();
    let mut back = vec![0u8; 2 * SECTOR];
    drive.read(next, &mut back).unwrap();
    assert_eq!(back, data(2, 5));
}

/// A drive that adds blocks when it flushes (link blocks) moves the address. DVD+R and BD-R are
/// flushed before the commit, so the burn finds out from the drive and stops before the commit is
/// written; CD-R and DVD-R are not flushed mid-stream (a flush there forces an under-run, MMC-3 5.38),
/// so the commit is written and the address is found moved after the one flush at the end.
#[test]
fn a_flush_that_adds_blocks_is_found_by_asking_the_drive() {
    for media in MEDIA.iter().filter(|m| m.model() == WriteModel::Sequential) {
        let unit = unit_of(*media);
        let (emu, drive) = disc(*media);
        emu.set_flush_gap(7);
        let err = run(&drive, &chunks(unit), false).unwrap_err();
        let at_the_end = matches!(media, Media::CdR | Media::DvdR);
        let wanted = if at_the_end { 4 * unit } else { 3 * unit };
        match err {
            Error::Misaligned { wanted: w, next } => {
                assert_eq!((w, next), (wanted, wanted + 7), "{media:?}")
            }
            other => panic!("{media:?}: {other}"),
        }
        assert!(!emu.tray_locked(), "{media:?}");
    }
}

/// MMC-3 5.38: on CD-R and DVD-R a flush while writing forces an under-run and the next write is
/// refused; the burn never flushes mid-stream on those two, DVD+R and BD-R are unaffected.
#[test]
fn a_flush_in_the_middle_of_a_cd_r_or_dvd_r_write_ends_the_write() {
    for media in [Media::CdR, Media::DvdR, Media::DvdPlusR, Media::BdR] {
        let unit = unit_of(media);
        let (_emu, drive) = disc(media);
        if media == Media::DvdR {
            drive.reserve_track(unit as u32 * 2).unwrap();
        }
        drive.write(0, &data(unit, 1)).unwrap();
        drive.sync().unwrap();
        let next = u64::from(drive.state().unwrap().track.unwrap().next_writable.unwrap());
        let second = drive.write(next, &data(unit, 2));
        match media {
            Media::CdR | Media::DvdR => assert!(
                matches!(&second, Err(Error::Check { .. })),
                "{media:?}: {second:?}"
            ),
            _ => second.unwrap(),
        }
    }
}

#[test]
fn a_dvd_r_burn_needs_its_length_and_reserves_exactly_that() {
    let (_emu, drive) = disc(Media::DvdR);
    let list = chunks(16);
    let err = burn(&drive, BurnOptions::default(), |_m, sink| {
        for (at, d, c) in &list {
            sink(*at, d, *c)?;
        }
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err}");
    // 70 blocks are rounded up to five ECC blocks; the disc then ends there.
    let (_emu, drive) = disc(Media::DvdR);
    let payload = data(70, 1);
    let r = burn(
        &drive,
        BurnOptions {
            expected_blocks: Some(70),
            ..BurnOptions::default()
        },
        |_m, sink| sink(0, &payload, true),
    )
    .unwrap();
    assert_eq!(r.end_block, 70);
    assert_eq!(
        drive.state().unwrap().track.unwrap().next_writable,
        Some(80)
    );
}

/// A DVD-R burn that fails or is cut after RESERVE TRACK must not leave the next burn refused: a
/// failed burn closes its own reservation, and a burn that finds one left by a cut closes it first.
#[test]
fn a_dvd_r_reservation_does_not_outlive_a_failed_or_cut_burn() {
    let unit = 16;
    let list = chunks(unit);
    // A failure inside the stream (a gap the burn refuses) after the reservation was made.
    let (emu, drive) = disc(Media::DvdR);
    let err = burn(
        &drive,
        BurnOptions {
            expected_blocks: Some(5 * unit),
            ..BurnOptions::default()
        },
        |_m, sink| {
            sink(0, &data(unit, 1), false)?;
            sink(3 * unit, &data(unit, 2), true)
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err}");
    assert!(!emu.tray_locked());
    assert!(!drive.state().unwrap().track.unwrap().reserved);
    let nwa = u64::from(drive.state().unwrap().track.unwrap().next_writable.unwrap());
    assert_eq!(nwa % unit, 0);
    let payload = data(unit, 5);
    burn(
        &drive,
        BurnOptions {
            expected_blocks: Some(unit),
            ..BurnOptions::default()
        },
        |_m, sink| sink(nwa, &payload, true),
    )
    .unwrap();

    // A cut before every command: the next burn, started where the drive says, goes through.
    let total = {
        let (emu, drive) = disc(Media::DvdR);
        let before = emu.commands();
        run(&drive, &list, false).unwrap();
        emu.commands() - before
    };
    for cut in 0..=total {
        for survive in [
            Survive::None,
            Survive::All,
            Survive::Prefix(unit as usize + 5),
        ] {
            let (emu, drive) = disc(Media::DvdR);
            emu.plan_cut(cut, survive);
            let _ = run(&drive, &list, false);
            emu.power_on();
            drive.wait_ready(Duration::from_secs(1)).unwrap();
            let nwa = u64::from(
                atlas_optical::prepare(&drive)
                    .unwrap()
                    .track
                    .unwrap()
                    .next_writable
                    .unwrap(),
            );
            let payload = data(unit, 9);
            burn(
                &drive,
                BurnOptions {
                    expected_blocks: Some(unit),
                    ..BurnOptions::default()
                },
                |_m, sink| sink(nwa, &payload, true),
            )
            .unwrap_or_else(|e| panic!("cut {cut} {survive:?}: {e}"));
            let state = drive.state().unwrap();
            assert!(!state.track.unwrap().reserved, "cut {cut} {survive:?}");
        }
    }
}
