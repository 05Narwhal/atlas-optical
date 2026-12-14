# Changelog

## 26.1.1-a

- Licence: MPL-2.0 (was GPL-3.0-or-later). The version moves to 26.1.1-a so the new licence is on crates.io; earlier releases keep theirs.

## 26.1.0-a

First release (in progress).

- MMC command blocks and answer parsers; `Drive` with state, reading, writing, syncing and closing; the emulated drive (feature `testkit`) for DVD+R, DVD+RW, DVD-RW, DVD-RAM and BD-RE.
- The emulated drive models all nine media; urn streams a plan to the drive and refuses a commit the drive would move; Drive::target() for overwrite discs.
- Transports: Windows (SPTD), Linux (`SG_IO`), and a macOS stub that answers `Unsupported`; `examples/probe` sends read-only commands on Windows and Linux.
- The Windows transport keeps its bounce buffer between commands (an unaligned transfer cost 46 µs more per 64 KB and 110 µs more per 512 KB on a virtual drive, now 12 and 26 µs); `examples/align_bench`.
