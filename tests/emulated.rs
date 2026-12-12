// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Julian A. Loy.

//! The drive layer against the emulated drive: DVD+R (sequential, write once) and BD-RE
//! (overwrite), through the same command blocks and parsers a real drive gets.

#![cfg(feature = "testkit")]

use std::sync::Arc;

use atlas_fs_core::io::block::BlockSource;
use atlas_optical::emu::{EmulatedDrive, Survive};
use atlas_optical::mmc::{Close, DiscStatus, SECTOR, SessionStatus};
use atlas_optical::sense::key;
use atlas_optical::{Drive, Error, Media, Ready};

const BLOCKS: u64 = 1024;

fn data(blocks: usize, seed: u8) -> Vec<u8> {
    (0..blocks * SECTOR)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn dvd_plus_r() -> (Arc<EmulatedDrive>, Drive) {
    let emu = Arc::new(EmulatedDrive::new(Media::DvdPlusR, BLOCKS).unwrap());
    let drive = Drive::new(emu.clone());
    drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
    (emu, drive)
}

fn refused(r: atlas_optical::Result<impl std::fmt::Debug>, asc: u8, ascq: u8) {
    match r {
        Err(Error::Check { sense, .. }) => assert_eq!(
            (sense.key, sense.asc, sense.ascq),
            (key::ILLEGAL_REQUEST, asc, ascq)
        ),
        other => panic!("expected sense 5/{asc:02x}/{ascq:02x}, got {other:?}"),
    }
}

#[test]
fn a_blank_dvd_plus_r_is_described_from_the_drive_answers() {
    let (_emu, drive) = dvd_plus_r();
    let inq = drive.inquiry().unwrap();
    assert_eq!((inq.device_type, inq.vendor.as_str()), (5, "ATLAS"));
    let st = drive.state().unwrap();
    assert!(st.writer && st.can_write());
    assert_eq!(st.media, Some(Media::DvdPlusR));
    assert_eq!(st.label(), "Blank DVD+R");
    let t = st.track.unwrap();
    assert_eq!(
        (t.start, t.next_writable, t.free_blocks, t.last_recorded),
        (0, Some(0), BLOCKS as u32, None)
    );
    assert_eq!(st.blocking, 16);
}

#[test]
fn sequential_writes_go_to_the_next_address_and_a_sync_pads_the_unit() {
    let (emu, drive) = dvd_plus_r();
    let a = data(40, 1);
    drive.write(0, &a).unwrap();
    // A write anywhere but the next writable address is refused, and changes nothing.
    refused(drive.write(0, &data(16, 2)), 0x21, 0x02);
    refused(drive.write(100, &data(16, 2)), 0x21, 0x02);
    refused(drive.write(BLOCKS, &data(16, 2)), 0x21, 0x00);
    drive.write(40, &data(8, 3)).unwrap();
    drive.sync().unwrap();
    // 48 blocks written is a whole number of 16-block units: no padding.
    let t = drive.state().unwrap().track.unwrap();
    assert_eq!((t.next_writable, t.last_recorded), (Some(48), Some(47)));
    let mut back = vec![0u8; 40 * SECTOR];
    drive.read(0, &mut back).unwrap();
    assert_eq!(back, a);
    // 5 blocks more, synced: the drive pads to the unit, and says the padded end is recorded.
    drive.write(48, &data(5, 4)).unwrap();
    drive.sync().unwrap();
    let t = drive.state().unwrap().track.unwrap();
    assert_eq!((t.next_writable, t.last_recorded), (Some(64), Some(63)));
    assert_eq!(emu.durable(53, 11), vec![0u8; 11 * SECTOR]);
    // Reading past what is recorded is refused.
    let mut one = vec![0u8; SECTOR];
    refused(drive.read(64, &mut one), 0x21, 0x00);
}

#[test]
fn without_padding_the_address_is_where_the_host_stopped() {
    let (emu, drive) = dvd_plus_r();
    emu.set_pad_on_sync(false);
    drive.write(0, &data(5, 1)).unwrap();
    drive.sync().unwrap();
    assert_eq!(drive.state().unwrap().track.unwrap().next_writable, Some(5));
}

#[test]
fn closing_and_finalizing_change_what_the_drive_reports() {
    let (_emu, drive) = dvd_plus_r();
    // A blank disc has one session, empty, whose one track is the blank one.
    let d = drive.disc_info().unwrap();
    assert_eq!(
        (d.status, d.last_session, d.sessions),
        (DiscStatus::Empty, SessionStatus::Empty, 1)
    );
    assert_eq!(
        (d.last_session_first_track, d.last_session_last_track),
        (1, 1)
    );
    drive.write(0, &data(32, 1)).unwrap();
    drive.close(Close::Track(1)).unwrap();
    let st = drive.state().unwrap();
    assert_eq!(st.disc.as_ref().unwrap().status, DiscStatus::Incomplete);
    let d = st.disc.as_ref().unwrap();
    assert_eq!((d.last_session, d.sessions), (SessionStatus::Incomplete, 1));
    assert_eq!(
        (d.last_session_first_track, d.last_session_last_track),
        (1, 1)
    );
    assert_eq!(
        st.label(),
        format!(
            "DVD+R, {:.1} MB free, appendable",
            ((BLOCKS - 32) * SECTOR as u64) as f64 / 1e6
        )
    );
    drive.write(32, &data(16, 2)).unwrap();
    drive.close(Close::Session).unwrap();
    // A closed session leaves an empty one open: two sessions, the last empty, its track the third.
    let d = drive.disc_info().unwrap();
    assert_eq!(
        (d.status, d.last_session, d.sessions),
        (DiscStatus::Incomplete, SessionStatus::Empty, 2)
    );
    assert_eq!(
        (d.last_session_first_track, d.last_session_last_track),
        (3, 3)
    );
    drive.write(48, &data(16, 4)).unwrap();
    drive.sync().unwrap();
    let d = drive.disc_info().unwrap();
    assert_eq!((d.last_session, d.sessions), (SessionStatus::Incomplete, 2));
    assert_eq!(
        (d.last_session_first_track, d.last_session_last_track),
        (3, 3)
    );
    drive.close(Close::Finalize).unwrap();
    let d = drive.disc_info().unwrap();
    assert_eq!(
        (d.status, d.last_session, d.sessions),
        (DiscStatus::Complete, SessionStatus::Complete, 2)
    );
    assert_eq!(
        (d.last_session_first_track, d.last_session_last_track),
        (3, 3)
    );
    let st = drive.state().unwrap();
    assert_eq!(st.label(), "DVD+R, finalized");
    assert!(!st.can_write());
    refused(drive.write(64, &data(16, 3)), 0x64, 0x00);
}

#[test]
fn the_tray_lock_stops_an_eject_and_an_empty_drive_says_so() {
    let (_emu, drive) = dvd_plus_r();
    drive.prevent_removal(true).unwrap();
    refused(drive.eject(), 0x53, 0x02);
    drive.prevent_removal(false).unwrap();
    drive.eject().unwrap();
    assert_eq!(drive.ready().unwrap(), Ready::NoDisc);
    assert_eq!(drive.state().unwrap().label(), "No disc");
}

#[test]
fn bd_re_takes_aligned_writes_anywhere_and_again() {
    let emu = Arc::new(EmulatedDrive::new(Media::BdRe, BLOCKS).unwrap());
    let drive = Drive::new(emu);
    drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
    let st = drive.state().unwrap();
    assert_eq!(
        (st.label().as_str(), st.blocking, st.can_write()),
        ("BD-RE", 32, true)
    );
    // Unaligned start or length: refused.
    refused(drive.write(1, &data(32, 1)), 0x24, 0x00);
    refused(drive.write(0, &data(16, 1)), 0x24, 0x00);
    let a = data(64, 1);
    drive.write(64, &a).unwrap();
    let b = data(32, 9);
    drive.write(96, &b).unwrap();
    drive.sync().unwrap();
    let mut back = vec![0u8; 64 * SECTOR];
    drive.read(64, &mut back).unwrap();
    assert_eq!(&back[..32 * SECTOR], &a[..32 * SECTOR]);
    assert_eq!(&back[32 * SECTOR..], &b[..]);
    // Never written is zeros; capacity is the whole disc.
    let mut z = vec![1u8; SECTOR];
    drive.read(0, &mut z).unwrap();
    assert!(z.iter().all(|&x| x == 0));
    assert_eq!(drive.capacity().unwrap().blocks(), BLOCKS);
}

#[test]
fn a_drive_that_cannot_write_refuses_and_says_so() {
    let emu = Arc::new(
        EmulatedDrive::new(Media::DvdPlusR, BLOCKS)
            .unwrap()
            .read_only(),
    );
    let drive = Drive::new(emu);
    drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
    let st = drive.state().unwrap();
    assert!(!st.writer && !st.can_write());
    assert_eq!(st.media, Some(Media::DvdPlusR));
    refused(drive.write(0, &data(16, 1)), 0x64, 0x00);
}

#[test]
fn the_disc_is_a_block_source_for_any_byte_range() {
    let (_emu, drive) = dvd_plus_r();
    let a = data(32, 5);
    drive.write(0, &a).unwrap();
    drive.sync().unwrap();
    let src = drive.source().unwrap();
    assert_eq!((src.len(), src.sector_size()), (32 * SECTOR as u64, 2048));
    let mut buf = vec![0u8; 5000];
    src.read_at(2000, &mut buf).unwrap();
    assert_eq!(buf, &a[2000..7000]);
    assert!(
        src.read_at(32 * SECTOR as u64 - 10, &mut [0u8; 11])
            .is_err()
    );
}

#[test]
fn media_whose_rules_are_not_modelled_are_refused_not_guessed() {
    assert!(EmulatedDrive::new(Media::CdR, 1000).is_err());
    assert!(EmulatedDrive::new(Media::BdR, 1000).is_err());
}

/// A cut before every command of a burn, with each fate of the unsynced blocks: the disc is
/// whatever was synced, padded to the unit, and nothing the host wrote after the last sync is
/// half-there.
#[test]
fn a_cut_at_every_command_leaves_what_was_synced() {
    // The burn: three chunks, each synced, then close the track.
    let chunks = [data(20, 1), data(16, 2), data(7, 3)];
    let run = |drive: &Drive| -> atlas_optical::Result<()> {
        let mut at = 0u64;
        for c in &chunks {
            drive.write(at, c)?;
            at += (c.len() / SECTOR) as u64;
            drive.sync()?;
            // The next write follows the drive's padded address.
            at = at.div_ceil(16) * 16;
        }
        drive.close(Close::Track(1))
    };
    // Count the commands of an uncut burn.
    let (emu, drive) = dvd_plus_r();
    let before = emu.commands();
    run(&drive).unwrap();
    let total = emu.commands() - before;
    assert!(total >= 7);
    for survive in [Survive::None, Survive::All, Survive::Prefix(3)] {
        for cut in 0..=total {
            let (emu, drive) = dvd_plus_r();
            emu.plan_cut(cut, survive);
            let outcome = run(&drive);
            assert_eq!(outcome.is_err(), cut < total, "cut {cut} {survive:?}");
            emu.power_on();
            drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
            let st = drive.state().unwrap();
            let t = st.track.unwrap();
            let nwa = u64::from(t.next_writable.unwrap());
            assert_eq!(
                nwa % 16,
                0,
                "the drive recovers on a unit boundary (cut {cut} {survive:?})"
            );
            // Whatever the drive says it holds reads back; the first chunk, once synced, is whole.
            let mut back = vec![0u8; nwa as usize * SECTOR];
            if nwa > 0 {
                drive.read(0, &mut back).unwrap();
            }
            if nwa >= 20 && survive != Survive::Prefix(3) {
                assert_eq!(
                    &back[..20 * SECTOR],
                    &chunks[0][..],
                    "cut {cut} {survive:?}"
                );
            }
            // A burn that ran to the end shows its three chunks at their padded addresses.
            if cut == total {
                assert_eq!(&back[32 * SECTOR..48 * SECTOR], &chunks[1][..]);
            }
            // The disc is still writable at the address it reports.
            drive.write(nwa, &data(16, 7)).unwrap();
        }
    }
}
