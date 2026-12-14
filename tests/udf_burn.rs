// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The release-bar burn: a new UDF volume with files for a blank write-once disc, then an appended
//! session, each planned by `atlas-udf` and burned through [`atlas_optical::burn`] to the emulated
//! drive of that media, read back through the drive, and checked by our UDF check. Set
//! `ATLAS_OPTICAL_DUMP` to a folder to also write each disc's recorded blocks there as an image
//! (for `udfinfo` and a kernel mount in WSL).

#![cfg(feature = "testkit")]
#![allow(clippy::print_stderr)] // the cut tests print what each disc showed

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use atlas_fs_core::error::Error as FsError;
use atlas_fs_core::fs::{FileSystem, NewTimes};
use atlas_fs_core::io::block::BlockSource;
use atlas_fs_core::testkit::ops::{self, Data, Op, Step};
use atlas_optical::emu::{EmulatedDrive, Survive};
use atlas_optical::mmc::SECTOR;
use atlas_optical::{BurnOptions, Drive, Media, burn};
use atlas_udf::{
    AppendPlan, BlankMedia, NewVolume, check_append, mount_append, mount_recorded, new_volume,
};

const BLOCKS: u64 = 32768;

struct DataSource(Data);

impl BlockSource for DataSource {
    fn len(&self) -> u64 {
        self.0.len
    }
    fn sector_size(&self) -> u32 {
        1
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), FsError> {
        self.0.fill(offset, buf);
        Ok(())
    }
}

fn tree() -> Op {
    Op {
        name: "new",
        setup: vec![],
        steps: vec![
            Step::Folder("atlas".into()),
            Step::Create("atlas/one.txt".into(), Data { len: 3000, seed: 1 }),
            Step::Create(
                "atlas/mid.bin".into(),
                Data {
                    len: 300_000,
                    seed: 2,
                },
            ),
            Step::Create("tiny".into(), Data { len: 100, seed: 3 }),
            Step::Create("empty".into(), Data { len: 0, seed: 4 }),
        ],
        heavy: false,
    }
}

fn burn_plan(drive: &Drive, plan: &AppendPlan) -> atlas_optical::Result<()> {
    let slot: RefCell<Option<atlas_optical::Error>> = RefCell::new(None);
    burn(
        drive,
        BurnOptions {
            expected_blocks: Some(plan.sectors()),
            ..BurnOptions::default()
        },
        |max, sink| {
            plan.stream(max, &mut |c| {
                sink(c.sector, c.data, c.commit).map_err(|e| {
                    *slot.borrow_mut() = Some(e);
                    FsError::unsupported("the burn stopped")
                })
            })
            .map_err(|e| {
                slot.borrow_mut()
                    .take()
                    .unwrap_or(atlas_optical::Error::Transport(std::io::Error::other(
                        e.to_string(),
                    )))
            })
        },
    )
    .map(|_| ())
}

fn dump(name: &str, emu: &EmulatedDrive, drive: &Drive, files: &[(&str, Data)]) {
    let Ok(dir) = std::env::var("ATLAS_OPTICAL_DUMP") else {
        return;
    };
    let last = u64::from(drive.capacity().unwrap().last_lba);
    let bytes = emu.durable(0, (last + 1) as usize);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/{name}.img"), bytes).unwrap();
    std::fs::write(format!("{dir}/{name}.lastblock"), last.to_string()).unwrap();
    // The outside checker reads every file back and compares its size and SHA-256.
    use sha2::{Digest, Sha256};
    let mut json = format!("{{\n  \"name\": \"{name}\",\n  \"format\": \"udf\",\n  \"files\": [\n");
    let rows: Vec<String> = files
        .iter()
        .map(|(path, d)| {
            let mut buf = vec![0u8; d.len as usize];
            d.fill(0, &mut buf);
            let sum: String = Sha256::digest(&buf)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            format!(
                "    {{ \"path\": \"{path}\", \"size\": {}, \"sha256\": \"{sum}\" }}",
                d.len
            )
        })
        .collect();
    json.push_str(&rows.join(",\n"));
    json.push_str("\n  ]\n}\n");
    std::fs::write(format!("{dir}/{name}.expect.json"), json).unwrap();
}

#[test]
fn a_new_volume_and_an_appended_session_burn_and_read_back_on_every_blank_media() {
    for (media, blank_media) in [
        (Media::CdR, BlankMedia::CdR),
        (Media::DvdR, BlankMedia::DvdR),
        (Media::DvdPlusR, BlankMedia::DvdR),
        (Media::BdR, BlankMedia::BdR),
    ] {
        let unit = u64::from(media.blocking());
        let emu = Arc::new(EmulatedDrive::new(media, BLOCKS).unwrap());
        let drive = Drive::new(emu.clone());
        drive.wait_ready(Duration::from_secs(1)).unwrap();
        let state = drive.state().unwrap();
        assert!(state.label().starts_with("Blank"), "{}", state.label());

        // First burn: the new volume and its files in one plan.
        let blank = new_volume(&NewVolume::new(blank_media, "BURN", BLOCKS)).unwrap();
        let mut a = blank.open().unwrap();
        let root = a.volume().root();
        let times = NewTimes::default();
        let sub = a.create_dir(root, "atlas", &times).unwrap();
        for (parent, name, len, seed) in [
            (sub, "one.txt", 3000u64, 1u64),
            (sub, "mid.bin", 300_000, 2),
            (root, "tiny", 100, 3),
            (root, "empty", 0, 4),
        ] {
            let data = Data { len, seed };
            a.create_file(parent, name, Arc::new(DataSource(data)), len, &times)
                .unwrap();
        }
        let first = blank.plan.clone().then(a.plan().unwrap()).unwrap();
        assert_eq!(first.end_sector % unit, 0, "{media:?}");
        burn_plan(&drive, &first).unwrap_or_else(|e| panic!("{media:?}: {e}"));
        assert!(!emu.tray_locked());

        let last = u64::from(drive.capacity().unwrap().last_lba);
        assert_eq!(last, first.end_sector - 1, "{media:?}: the VAT is last");
        let source: Arc<dyn BlockSource> = Arc::new(drive.source().unwrap());
        let udf = mount_recorded(source.clone(), last).unwrap();
        let diffs = ops::verify(&udf, &tree().after(), false, &[]);
        assert!(diffs.is_empty(), "{media:?}: {diffs:?}");
        let report = check_append(source, last).unwrap();
        assert!(report.is_clean(), "{media:?}: {:?}", report.problems);
        let mut listed = vec![
            ("atlas/one.txt", Data { len: 3000, seed: 1 }),
            (
                "atlas/mid.bin",
                Data {
                    len: 300_000,
                    seed: 2,
                },
            ),
            ("tiny", Data { len: 100, seed: 3 }),
            ("empty", Data { len: 0, seed: 4 }),
        ];
        dump(
            &format!("{media:?}-first").to_lowercase(),
            &emu,
            &drive,
            &listed,
        );

        // Second burn: the disc is appendable, its next address is the drive's to say.
        let state = drive.state().unwrap();
        assert!(state.label().ends_with("appendable"), "{}", state.label());
        let next = u64::from(state.track.unwrap().next_writable.unwrap());
        if media == Media::CdR {
            assert_eq!(next, last + 1 + 150, "the pre-gap");
        }
        let source: Arc<dyn BlockSource> = Arc::new(drive.source().unwrap());
        let mut b = mount_append(source, last, next, BLOCKS)
            .unwrap()
            .with_write_unit(media.blocking());
        let root = b.volume().root();
        b.create_dir(root, "more", &times).unwrap();
        let data = Data { len: 5000, seed: 9 };
        b.create_file(root, "later.bin", Arc::new(DataSource(data)), 5000, &times)
            .unwrap();
        let second = b.plan().unwrap();
        assert_eq!(second.first_sector, next, "{media:?}");
        burn_plan(&drive, &second).unwrap_or_else(|e| panic!("{media:?}: second: {e}"));

        let last2 = u64::from(drive.capacity().unwrap().last_lba);
        assert_eq!(last2, second.end_sector - 1, "{media:?}");
        let source: Arc<dyn BlockSource> = Arc::new(drive.source().unwrap());
        let udf = mount_recorded(source.clone(), last2).unwrap();
        let root = udf.root();
        assert!(
            udf.lookup(root, "later.bin").unwrap().is_some(),
            "{media:?}"
        );
        assert!(udf.lookup(root, "more").unwrap().is_some(), "{media:?}");
        let diffs = ops::verify(&udf, &tree().after(), false, &[]);
        assert!(diffs.is_empty(), "{media:?}: after the append: {diffs:?}");
        let report = check_append(source, last2).unwrap();
        assert!(report.is_clean(), "{media:?}: {:?}", report.problems);
        listed.push(("later.bin", Data { len: 5000, seed: 9 }));
        dump(
            &format!("{media:?}-second").to_lowercase(),
            &emu,
            &drive,
            &listed,
        );
        let _ = SECTOR;
    }
}

const MEDIA: [(Media, BlankMedia); 4] = [
    (Media::CdR, BlankMedia::CdR),
    (Media::DvdR, BlankMedia::DvdR),
    (Media::DvdPlusR, BlankMedia::DvdR),
    (Media::BdR, BlankMedia::BdR),
];

fn fresh(media: Media) -> (Arc<EmulatedDrive>, Drive) {
    let emu = Arc::new(EmulatedDrive::new(media, BLOCKS).unwrap());
    let drive = Drive::new(emu.clone());
    drive.wait_ready(Duration::from_secs(1)).unwrap();
    (emu, drive)
}

fn first_plan(blank_media: BlankMedia) -> AppendPlan {
    let blank = new_volume(&NewVolume::new(blank_media, "CUT", BLOCKS)).unwrap();
    let mut a = blank.open().unwrap();
    let root = a.volume().root();
    let times = NewTimes::default();
    let sub = a.create_dir(root, "atlas", &times).unwrap();
    for (parent, name, len, seed) in [
        (sub, "one.txt", 3000u64, 1u64),
        (sub, "mid.bin", 300_000, 2),
        (root, "tiny", 100, 3),
        (root, "empty", 0, 4),
    ] {
        let data = Data { len, seed };
        a.create_file(parent, name, Arc::new(DataSource(data)), len, &times)
            .unwrap();
    }
    blank.plan.clone().then(a.plan().unwrap()).unwrap()
}

fn second_plan(drive: &Drive, media: Media) -> AppendPlan {
    let last = u64::from(drive.capacity().unwrap().last_lba);
    let next = u64::from(drive.state().unwrap().track.unwrap().next_writable.unwrap());
    let source: Arc<dyn BlockSource> = Arc::new(drive.source().unwrap());
    let mut b = mount_append(source, last, next, BLOCKS)
        .unwrap()
        .with_write_unit(media.blocking());
    let root = b.volume().root();
    let times = NewTimes::default();
    b.create_dir(root, "more", &times).unwrap();
    let data = Data { len: 5000, seed: 9 };
    b.create_file(root, "later.bin", Arc::new(DataSource(data)), 5000, &times)
        .unwrap();
    b.plan().unwrap()
}

fn tree_with_second() -> Op {
    let mut op = tree();
    op.steps.push(Step::Folder("more".into()));
    op.steps.push(Step::Create(
        "later.bin".into(),
        Data { len: 5000, seed: 9 },
    ));
    op
}

/// What a disc shows after power came back: nothing written, an unfinished disc, or a volume that
/// opens: its tree is the whole first burn, or (second burn) the first tree or the whole of both.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Blank,
    Unfinished,
    /// A cut so early that the volume's anchor (sector 256) was not written: the disc holds some
    /// blocks and nothing that says UDF yet. The app can only call it an incomplete burn.
    NoVolume,
    /// The new volume of the first burn, committed before its files (a cut between the two parts of
    /// the plan): it opens, empty.
    Empty,
    First,
    Both,
}

fn look(drive: &Drive, media: Media, label: &str) -> Seen {
    let last = match drive.capacity() {
        Ok(c) => u64::from(c.last_lba),
        Err(_) => return Seen::Blank,
    };
    let source: Arc<dyn BlockSource> = Arc::new(drive.source().unwrap());
    match mount_recorded(source.clone(), last) {
        Ok(udf) => {
            let root = udf.root();
            let later = udf.lookup(root, "later.bin").unwrap().is_some();
            if udf.lookup(root, "tiny").unwrap().is_none() && !later {
                // Nothing of the first burn's files: the volume must be empty, not part-filled.
                assert!(
                    udf.lookup(root, "atlas").unwrap().is_none(),
                    "{media:?} {label}"
                );
                assert!(
                    udf.lookup(root, "empty").unwrap().is_none(),
                    "{media:?} {label}"
                );
                let report = check_append(source, last).unwrap();
                assert!(
                    report.is_clean(),
                    "{media:?} {label}: {:?}",
                    report.problems
                );
                return Seen::Empty;
            }
            let want = if later { tree_with_second() } else { tree() };
            let diffs = ops::verify(&udf, &want.after(), false, &[]);
            assert!(diffs.is_empty(), "{media:?} {label}: {diffs:?}");
            let report = check_append(source, last).unwrap();
            assert!(
                report.is_clean(),
                "{media:?} {label}: {:?}",
                report.problems
            );
            if later { Seen::Both } else { Seen::First }
        }
        Err(e) if atlas_udf::is_unfinished_disc(&e) => Seen::Unfinished,
        Err(e) if last < 257 && e.to_string().contains("no UDF anchor") => Seen::NoVolume,
        Err(e) => panic!("{media:?} {label}: the disc does not open and is not unfinished: {e}"),
    }
}

const FATES: [Survive; 4] = [
    Survive::None,
    Survive::All,
    Survive::Prefix(3),
    Survive::Prefix(21),
];

/// Power fails before every command of the first burn: the disc is blank, reported unfinished, or a
/// complete volume; never a volume with files missing. The reader has to find its way back across
/// blocks the drive reports as medium errors (half-written units, the CD-R pre-gap).
#[test]
fn a_cut_first_burn_leaves_a_blank_an_unfinished_or_a_whole_disc() {
    for (media, blank_media) in MEDIA {
        let plan = first_plan(blank_media);
        let total = {
            let (emu, drive) = fresh(media);
            let before = emu.commands();
            burn_plan(&drive, &plan).unwrap();
            emu.commands() - before
        };
        let mut seen = std::collections::BTreeMap::new();
        for survive in FATES {
            for cut in 0..=total {
                let (emu, drive) = fresh(media);
                emu.plan_cut(cut, survive);
                let outcome = burn_plan(&drive, &plan);
                emu.power_on();
                drive.wait_ready(Duration::from_secs(1)).unwrap();
                let s = look(&drive, media, &format!("cut {cut} {survive:?}"));
                if outcome.is_ok() {
                    assert_eq!(s, Seen::First, "{media:?} cut {cut}: the burn finished");
                }
                *seen.entry(format!("{s:?}")).or_insert(0u32) += 1;
            }
        }
        assert!(seen.contains_key("First"), "{media:?}: {seen:?}");
        eprintln!("{media:?} first burn, {total} commands: {seen:?}");
    }
}

/// Power fails before every command of an appended session: the first session's volume still
/// opens, with the old tree, or the new session is whole.
#[test]
fn a_cut_second_burn_leaves_the_old_volume_or_the_new_one() {
    for (media, blank_media) in MEDIA {
        let plan = first_plan(blank_media);
        let burn_first = |drive: &Drive| burn_plan(drive, &plan).unwrap();
        let total = {
            let (emu, drive) = fresh(media);
            burn_first(&drive);
            let second = second_plan(&drive, media);
            let before = emu.commands();
            burn_plan(&drive, &second).unwrap();
            emu.commands() - before
        };
        let mut seen = std::collections::BTreeMap::new();
        for survive in FATES {
            for cut in 0..=total {
                let (emu, drive) = fresh(media);
                burn_first(&drive);
                let second = second_plan(&drive, media);
                emu.plan_cut(cut, survive);
                let outcome = burn_plan(&drive, &second);
                emu.power_on();
                drive.wait_ready(Duration::from_secs(1)).unwrap();
                let s = look(&drive, media, &format!("second, cut {cut} {survive:?}"));
                assert!(
                    matches!(s, Seen::First | Seen::Both),
                    "{media:?} cut {cut} {survive:?}: {s:?}"
                );
                if outcome.is_ok() {
                    assert_eq!(s, Seen::Both, "{media:?} cut {cut}: the burn finished");
                }
                *seen.entry(format!("{s:?}")).or_insert(0u32) += 1;
            }
        }
        assert!(seen.contains_key("Both") && seen.contains_key("First"));
        eprintln!("{media:?} second burn, {total} commands: {seen:?}");
    }
}

/// Every operation kind through a burn: the appended session overwrites a file, renames one,
/// moves one into a folder, removes one and creates a file and a folder, then the disc opens at
/// its new last block with exactly that tree. The image is dumped for `udfinfo` and a kernel mount
/// (`ATLAS_OPTICAL_DUMP`).
#[test]
fn an_appended_session_of_every_operation_kind_burns_and_reads_back() {
    for (media, blank_media) in MEDIA {
        let (emu, drive) = fresh(media);
        burn_plan(&drive, &first_plan(blank_media)).unwrap();
        let last = u64::from(drive.capacity().unwrap().last_lba);
        let next = u64::from(drive.state().unwrap().track.unwrap().next_writable.unwrap());
        let source: Arc<dyn BlockSource> = Arc::new(drive.source().unwrap());
        let mut b = mount_append(source, last, next, BLOCKS)
            .unwrap()
            .with_write_unit(media.blocking());
        let root = b.volume().root();
        let times = NewTimes::default();
        let atlas = b.volume().lookup(root, "atlas").unwrap().unwrap();
        let one = b.volume().lookup(atlas, "one.txt").unwrap().unwrap();
        let new_one = Data {
            len: 7000,
            seed: 11,
        };
        b.overwrite(one, Arc::new(DataSource(new_one)), new_one.len, &times)
            .unwrap();
        b.remove(atlas, "mid.bin").unwrap();
        b.rename(root, "tiny", root, "tiny.renamed").unwrap();
        b.rename(root, "empty", atlas, "empty").unwrap();
        let fresh_file = Data {
            len: 20_000,
            seed: 12,
        };
        b.create_file(
            atlas,
            "new.bin",
            Arc::new(DataSource(fresh_file)),
            fresh_file.len,
            &times,
        )
        .unwrap();
        b.create_dir(root, "more", &times).unwrap();
        let plan = b.plan().unwrap();
        assert_eq!(plan.first_sector, next, "{media:?}");
        burn_plan(&drive, &plan).unwrap_or_else(|e| panic!("{media:?}: {e}"));

        let last2 = u64::from(drive.capacity().unwrap().last_lba);
        let source: Arc<dyn BlockSource> = Arc::new(drive.source().unwrap());
        let udf = mount_recorded(source.clone(), last2).unwrap();
        let want = Op {
            name: "every kind",
            setup: vec![],
            steps: vec![
                Step::Folder("atlas".into()),
                Step::Create("atlas/one.txt".into(), new_one),
                Step::Create("atlas/empty".into(), Data { len: 0, seed: 4 }),
                Step::Create("atlas/new.bin".into(), fresh_file),
                Step::Create("tiny.renamed".into(), Data { len: 100, seed: 3 }),
                Step::Folder("more".into()),
            ],
            heavy: false,
        };
        let diffs = ops::verify(&udf, &want.after(), false, &[]);
        assert!(diffs.is_empty(), "{media:?}: {diffs:?}");
        let report = check_append(source, last2).unwrap();
        assert!(report.is_clean(), "{media:?}: {:?}", report.problems);
        dump(
            &format!("{media:?}-ops").to_lowercase(),
            &emu,
            &drive,
            &[
                ("atlas/one.txt", new_one),
                ("atlas/empty", Data { len: 0, seed: 4 }),
                ("atlas/new.bin", fresh_file),
                ("tiny.renamed", Data { len: 100, seed: 3 }),
            ],
        );
    }
}
