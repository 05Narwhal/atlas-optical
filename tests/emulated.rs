// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The drive layer against the emulated drive: DVD+R (sequential, write once) and BD-RE
//! (overwrite), through the same command blocks and parsers a real drive gets.

#![cfg(feature = "testkit")]

use std::sync::Arc;

use atlas_fs_core::io::block::BlockSource;
use atlas_optical::emu::EmulatedDrive;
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

const ALL: [Media; 9] = [
    Media::CdR,
    Media::CdRw,
    Media::DvdR,
    Media::DvdRw,
    Media::DvdRam,
    Media::DvdPlusR,
    Media::DvdPlusRw,
    Media::BdR,
    Media::BdRe,
];

fn new_drive(media: Media, blocks: u64) -> (Arc<EmulatedDrive>, Drive) {
    let emu = Arc::new(EmulatedDrive::new(media, blocks).unwrap());
    let drive = Drive::new(emu.clone());
    drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
    (emu, drive)
}

#[test]
fn every_media_is_a_writer_and_a_read_only_drive_of_it_refuses() {
    for media in ALL {
        let unit = media.blocking() as usize;
        let (_emu, drive) = new_drive(media, BLOCKS);
        let st = drive.state().unwrap();
        assert!(st.writer && st.can_write(), "{media:?}");
        assert_eq!(st.media, Some(media));
        assert_eq!(
            u64::from(st.blocking),
            u64::from(media.blocking()),
            "{media:?}"
        );

        let emu = Arc::new(EmulatedDrive::new(media, BLOCKS).unwrap().read_only());
        let drive = Drive::new(emu);
        drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
        let st = drive.state().unwrap();
        assert!(!st.writer && !st.can_write(), "{media:?}");
        refused(drive.write(0, &data(unit, 1)), 0x64, 0x00);
    }
}

#[test]
fn a_dvd_r_track_is_reserved_first_and_a_short_one_is_padded_to_its_size() {
    let (_emu, drive) = new_drive(Media::DvdR, BLOCKS);
    // No reserved track: the drive wants one first.
    refused(drive.write(0, &data(16, 1)), 0x2c, 0x00);
    // A size off the ECC block, and one that does not fit.
    refused(drive.reserve_track(10), 0x24, 0x00);
    refused(drive.reserve_track(BLOCKS as u32 + 16), 0x21, 0x00);
    drive.reserve_track(64).unwrap();
    // The reservation is one at a time.
    refused(drive.reserve_track(16), 0x2c, 0x00);
    assert_eq!(drive.state().unwrap().track.unwrap().free_blocks, 64);
    drive.write(0, &data(16, 1)).unwrap();
    // Past the reserved end: END OF USER AREA ENCOUNTERED ON THIS TRACK (the first 32-block
    // chunk fits and is kept; the second does not).
    refused(drive.write(16, &data(64, 2)), 0x63, 0x00);
    drive.sync().unwrap();
    drive.close(Close::Track(1)).unwrap();
    // Only 16 of the 64 were written; the rest is padded and gone.
    let t = drive.state().unwrap().track.unwrap();
    assert_eq!(t.next_writable, Some(64));
    let mut pad = vec![1u8; SECTOR];
    drive.read(60, &mut pad).unwrap();
    assert!(pad.iter().all(|&b| b == 0));
}

#[test]
fn a_cd_r_track_is_followed_by_a_pre_gap_and_a_session_by_a_lead_out_and_lead_in() {
    let (_emu, drive) = new_drive(Media::CdR, 40_000);
    drive.write(0, &data(20, 1)).unwrap();
    drive.sync().unwrap();
    // A flush in the middle of a track adds nothing (track at once).
    assert_eq!(
        drive.state().unwrap().track.unwrap().next_writable,
        Some(20)
    );
    drive.close(Close::Track(1)).unwrap();
    // The next track starts after its 150-block pre-gap, which holds no data.
    assert_eq!(
        drive.state().unwrap().track.unwrap().next_writable,
        Some(170)
    );
    let mut b = vec![0u8; SECTOR];
    match drive.read(100, &mut b) {
        // MMC-3: a read that meets a CD pre-gap is ILLEGAL REQUEST / END OF USER AREA ENCOUNTERED ON
        // THIS TRACK (5/63/00).
        Err(Error::Check { sense, .. }) => {
            assert_eq!(
                (sense.key, sense.asc, sense.ascq),
                (key::ILLEGAL_REQUEST, 0x63, 0)
            )
        }
        other => panic!("{other:?}"),
    }
    // A write that assumes the track ended where it did is refused by the drive.
    refused(drive.write(20, &data(1, 2)), 0x21, 0x02);
    drive.write(170, &data(10, 3)).unwrap();
    drive.sync().unwrap();
    // The first session closes: lead-out 90 s, lead-in 60 s and the pre-gap, 11 400 blocks from the data's end (180).
    drive.close(Close::Session).unwrap();
    assert_eq!(
        drive.state().unwrap().track.unwrap().next_writable,
        Some(180 + 11_400)
    );
    // The second: 30 s of lead-out, so 6 900.
    drive.write(180 + 11_400, &data(4, 4)).unwrap();
    drive.sync().unwrap();
    drive.close(Close::Session).unwrap();
    assert_eq!(
        drive.state().unwrap().track.unwrap().next_writable,
        Some(180 + 11_400 + 4 + 6_900)
    );
}

#[test]
fn a_cd_rw_takes_whole_packets_of_32_anywhere_and_again() {
    let (_emu, drive) = new_drive(Media::CdRw, BLOCKS);
    refused(drive.write(1, &data(32, 1)), 0x24, 0x00);
    refused(drive.write(0, &data(31, 1)), 0x24, 0x00);
    drive.write(64, &data(32, 1)).unwrap();
    drive.write(64, &data(32, 2)).unwrap();
    drive.sync().unwrap();
    let mut back = vec![0u8; 32 * SECTOR];
    drive.read(64, &mut back).unwrap();
    assert_eq!(back, data(32, 2));
}

const OVERWRITE: [Media; 5] = [
    Media::CdRw,
    Media::DvdRw,
    Media::DvdRam,
    Media::DvdPlusRw,
    Media::BdRe,
];

#[test]
fn a_drive_target_writes_any_byte_range_as_whole_units() {
    use atlas_fs_core::io::block::BlockTarget;
    for media in OVERWRITE {
        let unit = media.blocking() as usize;
        let (_emu, drive) = new_drive(media, BLOCKS);
        let t = drive.target().unwrap();
        let ub = unit * SECTOR;
        // A model of the disc in plain bytes.
        let mut model = vec![0u8; BLOCKS as usize * SECTOR];
        let mut put = |at: usize, len: usize, seed: u8| {
            let d: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_add(seed)).collect();
            t.write_at(at as u64, &d).unwrap();
            model[at..at + len].copy_from_slice(&d);
        };
        put(0, ub * 3, 1); // whole units
        put(100, 5000, 2); // inside one unit, unaligned both ends
        put(ub - 10, 20, 3); // straddles two units
        put(ub * 2 + 7, ub * 2, 4); // unaligned start, unaligned end, two whole units between
        put(ub * 5, ub, 5); // exactly one unit
        put(ub * 6 + 1, 1, 6); // one byte
        t.flush().unwrap();
        let mut back = vec![0u8; model.len()];
        t.read_at(0, &mut back).unwrap();
        assert!(back == model, "{media:?}");
        // The edges are bounds-checked, empty writes are fine, nothing grows the disc.
        assert!(t.write_at(model.len() as u64 - 1, &[1, 2]).is_err());
        t.write_at(5, &[]).unwrap();
        assert!(t.set_len(10).is_err());
    }
}

#[test]
fn a_drive_target_refuses_write_once_discs_and_read_only_drives() {
    let (_emu, drive) = new_drive(Media::DvdPlusR, BLOCKS);
    assert!(matches!(drive.target(), Err(Error::Unsupported(_))));
    let emu = Arc::new(EmulatedDrive::new(Media::BdRe, BLOCKS).unwrap().read_only());
    let drive = Drive::new(emu);
    drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
    assert!(matches!(drive.target(), Err(Error::Unsupported(_))));
}

/// Power fails between the read of a part-written unit and its write: the unit is as it was.
#[test]
fn a_cut_between_the_read_and_the_write_leaves_the_unit_as_it_was() {
    use atlas_fs_core::io::block::BlockTarget;
    use atlas_optical::emu::Survive;
    for media in OVERWRITE {
        let ub = media.blocking() as usize * SECTOR;
        let (emu, drive) = new_drive(media, BLOCKS);
        let t = drive.target().unwrap();
        let old = data(media.blocking() as usize, 1);
        t.write_at(0, &old).unwrap();
        t.flush().unwrap();
        // Command 0 is the read; the write is the next one and never arrives.
        emu.plan_cut(1, Survive::All);
        assert!(t.write_at(100, &[9u8; 50]).is_err(), "{media:?}");
        emu.power_on();
        drive.wait_ready(std::time::Duration::from_secs(1)).unwrap();
        let mut back = vec![0u8; ub];
        drive.read(0, &mut back).unwrap();
        assert_eq!(back, old, "{media:?}");
        // The same write goes through afterwards.
        let t = drive.target().unwrap();
        t.write_at(100, &[9u8; 50]).unwrap();
        t.flush().unwrap();
        drive.read(0, &mut back).unwrap();
        assert_eq!(&back[100..150], &[9u8; 50][..]);
        assert_eq!(&back[..100], &old[..100]);
        assert_eq!(&back[150..], &old[150..]);
    }
}
