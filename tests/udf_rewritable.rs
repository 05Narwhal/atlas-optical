// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! UDF written in place on rewritable discs: `atlas-udf`'s `mount_writable` over the emulated drive's
//! [`DriveTarget`] (whole units read, changed and written by the target), one test volume per media
//! and one operation per kind. The sparable CD-RW and DVD-RW volumes are `mkudffs`' own, made by lane
//! X (`atlas-udf/fixtures`, unpacked into `ATLAS_OPTICAL_UDF_FIXTURES`), so this test is `ignore`d
//! until that folder is given:
//!
//! `ATLAS_OPTICAL_UDF_FIXTURES=<dir with cdrw-empty.img and dvdrw-empty.img> cargo test --release
//! --features testkit --test udf_rewritable -- --ignored`
//!
//! `ATLAS_OPTICAL_DUMP` also writes each media's disc after the combined operations, for `udfinfo` and a
//! kernel mount in WSL.

#![cfg(feature = "testkit")]

use std::sync::Arc;
use std::time::Duration;

use atlas_fs_core::fs::FileSystemWrite;
use atlas_fs_core::io::block::BlockTarget;
use atlas_fs_core::testkit::ops::{self, Data, Op, Step};
use atlas_optical::emu::EmulatedDrive;
use atlas_optical::{Drive, Media};
use atlas_udf::{mount_recorded, mount_writable};

const BLOCKS: u64 = 32768;

fn d(len: u64, seed: u64) -> Data {
    Data { len, seed }
}

/// Media with the fixture that goes on each (the DVD-RW volume serves DVD+RW and BD-RE too: a
/// sparable volume is valid on any rewritable disc, and the media's own rules are the drive's).
const DISCS: [(Media, &str); 4] = [
    (Media::CdRw, "cdrw-empty.img"),
    (Media::DvdRw, "dvdrw-empty.img"),
    (Media::DvdPlusRw, "dvdrw-empty.img"),
    (Media::BdRe, "dvdrw-empty.img"),
];

fn disc(media: Media, fixture: &str) -> (Arc<EmulatedDrive>, Drive, Arc<dyn BlockTarget>) {
    let dir = std::env::var("ATLAS_OPTICAL_UDF_FIXTURES")
        .expect("ATLAS_OPTICAL_UDF_FIXTURES names the folder with the unpacked fixtures");
    let image = std::fs::read(format!("{dir}/{fixture}")).unwrap();
    assert_eq!(image.len() as u64, BLOCKS * 2048);
    let emu = Arc::new(EmulatedDrive::new(media, BLOCKS).unwrap());
    let drive = Drive::new(emu.clone());
    drive.wait_ready(Duration::from_secs(1)).unwrap();
    let target = drive.target().unwrap();
    // The image goes onto the disc a megabyte at a time (a mastering step, not the test).
    for (i, chunk) in image.chunks(1 << 20).enumerate() {
        if chunk.iter().any(|&b| b != 0) {
            target.write_at((i as u64) << 20, chunk).unwrap();
        }
    }
    target.flush().unwrap();
    (emu, drive, Arc::new(target))
}

/// The operation kinds, each with the files it needs before it.
fn kinds() -> Vec<Op> {
    vec![
        Op {
            name: "create file",
            setup: vec![],
            steps: vec![
                Step::Create("a.bin".into(), d(70_000, 1)),
                Step::Create("empty".into(), d(0, 2)),
            ],
            heavy: false,
        },
        Op {
            name: "create folder",
            setup: vec![],
            steps: vec![
                Step::Folder("f".into()),
                Step::Folder("f/g".into()),
                Step::Create("f/g/x.txt".into(), d(100, 3)),
            ],
            heavy: false,
        },
        Op {
            name: "overwrite",
            setup: vec![Step::Create("o.bin".into(), d(50_000, 4))],
            steps: vec![Step::Overwrite("o.bin".into(), d(120_000, 5))],
            heavy: false,
        },
        Op {
            name: "rename and move",
            setup: vec![
                Step::Folder("dir".into()),
                Step::Create("r.txt".into(), d(3000, 6)),
            ],
            steps: vec![
                Step::Rename("r.txt".into(), "r2.txt".into()),
                Step::Rename("r2.txt".into(), "dir/r3.txt".into()),
            ],
            heavy: false,
        },
        Op {
            name: "remove",
            setup: vec![
                Step::Create("gone.bin".into(), d(90_000, 7)),
                Step::Create("kept.bin".into(), d(10, 8)),
            ],
            steps: vec![Step::Remove("gone.bin".into())],
            heavy: false,
        },
    ]
}

fn run_kind(media: Media, fixture: &str, op: &Op) {
    let (_emu, drive, target) = disc(media, fixture);
    let volume = mount_writable(target).unwrap();
    op.prepare(&volume).unwrap();
    op.run(&volume).unwrap();
    let report = volume.check().unwrap();
    assert!(
        report.is_clean(),
        "{media:?} {}: {:?}",
        op.name,
        report.problems
    );
    volume.close().unwrap();
    // The disc, read through the drive by a fresh reader, holds exactly the tree.
    let source: Arc<dyn atlas_fs_core::io::block::BlockSource> = Arc::new(drive.source().unwrap());
    let last = u64::from(drive.capacity().unwrap().last_lba);
    let reread = mount_recorded(source, last).unwrap();
    let diffs = ops::verify(&reread, &op.after(), false, &[]);
    assert!(diffs.is_empty(), "{media:?} {}: {diffs:?}", op.name);
}

#[test]
#[ignore = "needs ATLAS_OPTICAL_UDF_FIXTURES"]
fn every_operation_kind_on_every_rewritable_disc() {
    for (media, fixture) in DISCS {
        for op in kinds() {
            run_kind(media, fixture, &op);
        }
    }
}

/// All the kinds in one session on each media, dumped for the outside checkers.
#[test]
#[ignore = "needs ATLAS_OPTICAL_UDF_FIXTURES"]
fn all_kinds_in_one_session_then_the_outside_checkers() {
    let mut steps = Vec::new();
    let mut setup = Vec::new();
    for op in kinds() {
        setup.extend(op.setup.clone());
        steps.extend(op.steps.clone());
    }
    let all = Op {
        name: "all kinds",
        setup,
        steps,
        heavy: false,
    };
    for (media, fixture) in DISCS {
        let (emu, drive, target) = disc(media, fixture);
        let volume = mount_writable(target).unwrap();
        all.prepare(&volume).unwrap();
        all.run(&volume).unwrap();
        assert!(volume.check().unwrap().is_clean(), "{media:?}");
        volume.close().unwrap();
        if let Ok(dir) = std::env::var("ATLAS_OPTICAL_DUMP") {
            let bytes = emu.durable(0, BLOCKS as usize);
            ops::dump(
                std::path::Path::new(&dir),
                &format!("{media:?}-rw").to_lowercase(),
                "udf",
                &bytes,
                &all.after(),
                &["gone.bin".to_owned(), "r.txt".to_owned()],
            )
            .unwrap();
        }
        let _ = drive;
    }
}
