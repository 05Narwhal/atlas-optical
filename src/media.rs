// SPDX-License-Identifier: MPL-2.0
// Copyright (C) 2026 Julian A. Loy.
// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0.
// If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The kinds of disc, and the rules of each that the writer has to follow.

use crate::mmc::Profile;

/// A kind of writable disc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Media {
    /// CD-R: write once, sequential.
    CdR,
    /// CD-RW: rewritable in fixed 32-block packets.
    CdRw,
    /// DVD-R (sequential): write once.
    DvdR,
    /// DVD-RW in restricted overwrite: rewritable in 16-block ECC blocks.
    DvdRw,
    /// DVD-RAM: rewritable.
    DvdRam,
    /// DVD+R: write once, sequential, in 16-block ECC blocks.
    DvdPlusR,
    /// DVD+RW: rewritable in 16-block ECC blocks.
    DvdPlusRw,
    /// BD-R (sequential recording): write once, in 32-block clusters.
    BdR,
    /// BD-RE: rewritable in 32-block clusters.
    BdRe,
}

/// How a disc takes writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteModel {
    /// At the next writable address only; what is written stays (CD-R, DVD±R, BD-R).
    Sequential,
    /// At any block-aligned address, any number of times.
    Overwrite,
}

impl Media {
    /// The medium a current profile means, `None` for ROM media and profiles this layer does not write.
    pub fn from_profile(p: Profile) -> Option<Self> {
        Some(match p {
            Profile::CD_R => Self::CdR,
            Profile::CD_RW => Self::CdRw,
            Profile::DVD_R => Self::DvdR,
            Profile::DVD_RW_RO => Self::DvdRw,
            Profile::DVD_RAM => Self::DvdRam,
            Profile::DVD_PLUS_R => Self::DvdPlusR,
            Profile::DVD_PLUS_RW => Self::DvdPlusRw,
            Profile::BD_R => Self::BdR,
            Profile::BD_RE => Self::BdRe,
            _ => return None,
        })
    }

    /// The profile the drive reports for this medium.
    pub fn profile(self) -> Profile {
        match self {
            Self::CdR => Profile::CD_R,
            Self::CdRw => Profile::CD_RW,
            Self::DvdR => Profile::DVD_R,
            Self::DvdRw => Profile::DVD_RW_RO,
            Self::DvdRam => Profile::DVD_RAM,
            Self::DvdPlusR => Profile::DVD_PLUS_R,
            Self::DvdPlusRw => Profile::DVD_PLUS_RW,
            Self::BdR => Profile::BD_R,
            Self::BdRe => Profile::BD_RE,
        }
    }

    /// The name on the disc.
    pub fn name(self) -> &'static str {
        match self {
            Self::CdR => "CD-R",
            Self::CdRw => "CD-RW",
            Self::DvdR => "DVD-R",
            Self::DvdRw => "DVD-RW",
            Self::DvdRam => "DVD-RAM",
            Self::DvdPlusR => "DVD+R",
            Self::DvdPlusRw => "DVD+RW",
            Self::BdR => "BD-R",
            Self::BdRe => "BD-RE",
        }
    }

    /// How the disc takes writes.
    pub fn model(self) -> WriteModel {
        match self {
            Self::CdR | Self::DvdR | Self::DvdPlusR | Self::BdR => WriteModel::Sequential,
            Self::CdRw | Self::DvdRw | Self::DvdRam | Self::DvdPlusRw | Self::BdRe => {
                WriteModel::Overwrite
            }
        }
    }

    /// True when what is written cannot be written again (the space is used for good).
    pub fn is_write_once(self) -> bool {
        self.model() == WriteModel::Sequential
    }

    /// Blocks per write unit: a CD-RW packet, a DVD ECC block, a BD cluster. A write on overwrite
    /// media starts and ends on one; on sequential media the drive pads the last unit when it
    /// closes the write.
    pub fn blocking(self) -> u32 {
        match self {
            Self::CdR => 1,
            Self::CdRw | Self::BdR | Self::BdRe => 32,
            Self::DvdR | Self::DvdRw | Self::DvdRam | Self::DvdPlusR | Self::DvdPlusRw => 16,
        }
    }

    /// Blocks on a standard disc of this kind (a single layer; a CD of 80 minutes).
    pub fn standard_blocks(self) -> u64 {
        match self {
            Self::CdR | Self::CdRw => 359_849,
            Self::DvdR => 2_298_496,
            Self::DvdRw | Self::DvdPlusR | Self::DvdPlusRw => 2_295_104,
            Self::DvdRam => 2_236_704,
            Self::BdR | Self::BdRe => 12_219_392,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_media_round_trips_through_its_profile() {
        for m in [
            Media::CdR,
            Media::CdRw,
            Media::DvdR,
            Media::DvdRw,
            Media::DvdRam,
            Media::DvdPlusR,
            Media::DvdPlusRw,
            Media::BdR,
            Media::BdRe,
        ] {
            assert_eq!(Media::from_profile(m.profile()), Some(m));
            assert!(m.profile().name().is_some());
        }
        assert_eq!(Media::from_profile(Profile::DVD_ROM), None);
        assert!(Media::DvdPlusR.is_write_once() && !Media::BdRe.is_write_once());
    }
}
