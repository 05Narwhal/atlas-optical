# atlas-optical

Talk to CD, DVD and Blu-ray drives with MMC commands over SCSI pass-through, and burn discs through them.

| | Built | Notes |
|---|---|---|
| Command blocks and answer parsers (INQUIRY, GET CONFIGURATION, READ DISC / TRACK INFORMATION, READ CAPACITY, GET EVENT STATUS, MODE SENSE / SELECT write parameters, SET SPEED, SET STREAMING, CLOSE TRACK SESSION, ...) | yes | Every answer is hostile: a parser sees only the bytes the drive moved and clamps each length to them. Fuzzed (`fuzz/mmc_parse`). |
| `Drive`: state (blank, appendable, finalized, free space), read as a block source, write whole blocks, sync, close, lock the tray, eject | yes | `DriveState::label()` gives "Blank DVD+R", "DVD+R, 1.2 GB free, appendable". |
| Burner detection from the **write** features, not the profile list | yes | A ROM drive lists CD-R and DVD-R among the media it recognises. |
| Emulated drive (`testkit`) for all nine media: CD-R (track pre-gap, session lead-out and lead-in), CD-RW (32-block packets), DVD-R (reserved tracks), DVD+R, DVD+RW, DVD-RW, DVD-RAM, BD-R, BD-RE, with a volatile write cache, padding of the last unit, power cuts | yes | Rules from the MMC-6 draft as read; not measured on a drive. |
| `burn`: lock the tray, speed, write parameters, reserve (DVD-R), chunks, flush and next-address check before the commit, close, unlock | yes | The next writable address is always the drive's: a plan that does not start there is refused. |
| `Drive::target()`: a `BlockTarget` for overwrite discs (whole write units, a part-written unit read first) | yes | |
| Windows transport (`IOCTL_SCSI_PASS_THROUGH_DIRECT` on `\\.\CdRomN` or a drive letter) | yes | Needs the handle opened with write access; no administrator rights for a mounted ISO's virtual drive. `examples/probe.rs` sends read-only commands. |
| Linux transport (`SG_IO` on `/dev/sr*` or any SCSI node) | yes | The node's own permissions decide who may open it (usually the `cdrom` group). Measured read-only on WSL's virtual SCSI disks; no real burner reached. |
| macOS transport (IOKit) | no | `MacTransport::open` answers `Unsupported`. |

Writing is only ever a call to `Drive::write`; opening a drive and reading its state sends read-only commands.

Part of [Disk Atlas](https://disk-atlas.julianloy.com). GPL-3.0-or-later.

## Quick start

```rust,no_run
use std::sync::Arc;
use atlas_optical::Drive;

// `\\.\CdRom0` or a drive letter on Windows, `/dev/sr0` on Linux; `false` opens it read-only.
#[cfg(windows)]
let transport = Arc::new(atlas_optical::transport::windows::WindowsTransport::open(r"\\.\CdRom0", false)?);
#[cfg(target_os = "linux")]
let transport = Arc::new(atlas_optical::transport::linux::LinuxTransport::open("/dev/sr0", false)?);

let drive = Drive::new(transport);
let state = drive.state()?; // read-only commands only
println!("{}", state.label());
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Install

```toml
[dependencies]
atlas-optical = "26.1.0-a"
```

Versions follow `26.MAJOR.MINOR-STAGE`: the year, the major and minor version, and a stage letter (`a` alpha, `b` beta, `s` stable). Cargo treats a stage suffix as a pre-release, so name the version exactly as above.

