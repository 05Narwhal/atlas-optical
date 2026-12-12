# atlas-optical

Talk to CD, DVD and Blu-ray drives with MMC commands over SCSI pass-through, and burn discs through them.

| | Built | Notes |
|---|---|---|
| Command blocks and answer parsers (INQUIRY, GET CONFIGURATION, READ DISC / TRACK INFORMATION, READ CAPACITY, GET EVENT STATUS, MODE SENSE / SELECT write parameters, SET SPEED, SET STREAMING, CLOSE TRACK SESSION, ...) | yes | Every answer is hostile: a parser sees only the bytes the drive moved and clamps each length to them. Fuzzed (`fuzz/mmc_parse`). |
| `Drive`: state (blank, appendable, finalized, free space), read as a block source, write whole blocks, sync, close, lock the tray, eject | yes | `DriveState::label()` gives "Blank DVD+R", "DVD+R, 1.2 GB free, appendable". |
| Burner detection from the **write** features, not the profile list | yes | A ROM drive lists CD-R and DVD-R among the media it recognises. |
| Emulated drive (`testkit`): DVD+R, DVD+RW, DVD-RW, DVD-RAM, BD-RE with a volatile write cache, padding of the last unit, power cuts | yes | CD-R, CD-RW, DVD-R and BD-R are refused until their rules are modelled. |
| Windows (`IOCTL_SCSI_PASS_THROUGH_DIRECT`), Linux (`SG_IO`), macOS (IOKit) transports | not yet | |

Writing is only ever a call to `Drive::write`; opening a drive and reading its state sends read-only commands.

```rust,ignore
let drive = atlas_optical::Drive::new(transport);
let state = drive.state()?;
println!("{}", state.label());
```

Part of [Disk Atlas](https://disk-atlas.julianloy.com). GPL-3.0-or-later.
