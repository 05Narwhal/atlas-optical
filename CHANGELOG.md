# Changelog

## 26.1.0-a

First release (in progress).

- MMC command blocks and answer parsers; `Drive` with state, reading, writing, syncing and closing; the emulated drive (feature `testkit`) for DVD+R, DVD+RW, DVD-RW, DVD-RAM and BD-RE.
- The emulated drive models all nine media; urn streams a plan to the drive and refuses a commit the drive would move; Drive::target() for overwrite discs.
- Transports: Windows (SPTD), Linux (`SG_IO`), and a macOS stub that answers `Unsupported`; `examples/probe` sends read-only commands on Windows and Linux.
