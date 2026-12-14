// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Windows only: times READ (10) through the pass-through with a 4096-aligned buffer (no copy) and
//! with an unaligned one (the transport's bounce copy), on a mounted ISO's virtual drive:
//! `align_bench \\.\CdRom0`. Read commands only; the handle is opened with write access because
//! SPTD needs it. Used to decide whether the copy is worth avoiding (rule 5: measure first).

#![allow(clippy::print_stdout, clippy::print_stderr)]

#[cfg(windows)]
fn main() {
    use atlas_optical::transport::windows::WindowsTransport;
    use atlas_optical::{Data, Transport};
    use std::time::{Duration, Instant};

    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: align_bench <\\\\.\\CdRomN>");
        std::process::exit(2);
    };
    let transport = match WindowsTransport::open(&path, true) {
        Ok(t) => t,
        Err(e) => {
            println!("open {path}: {e}");
            std::process::exit(1);
        }
    };
    for blocks in [32usize, 256] {
        let len = blocks * 2048;
        let mut cdb = [0u8; 10];
        cdb[0] = 0x28;
        cdb[7..9].copy_from_slice(&(blocks as u16).to_be_bytes());
        let mut backing = vec![0u8; len + 8192];
        let aligned_at = (4096 - backing.as_ptr() as usize % 4096) % 4096;
        // The two paths must hand back the same bytes.
        let mut copies = Vec::new();
        for at in [aligned_at, aligned_at + 512] {
            backing[at..at + len].fill(0xA5);
            let done = transport
                .execute(
                    &cdb,
                    Data::In(&mut backing[at..at + len]),
                    Duration::from_secs(10),
                )
                .expect("READ (10)");
            assert_eq!(done.transferred, len);
            copies.push(backing[at..at + len].to_vec());
        }
        assert!(copies[0] == copies[1], "bounce copy differs");
        for (name, at) in [("aligned", aligned_at), ("unaligned", aligned_at + 512)] {
            let runs = 2000;
            let mut best = Duration::MAX;
            let mut total = Duration::ZERO;
            for _ in 0..runs {
                let started = Instant::now();
                let done = transport
                    .execute(
                        &cdb,
                        Data::In(&mut backing[at..at + len]),
                        Duration::from_secs(10),
                    )
                    .expect("READ (10)");
                let took = started.elapsed();
                assert_eq!(done.status, 0, "{done:?}");
                best = best.min(took);
                total += took;
            }
            println!(
                "{blocks:>4} blocks {name:>9}: mean {:?}, best {:?}",
                total / runs,
                best
            );
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}
