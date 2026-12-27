//! The adjustable options of every modifier, saved with a project.

use serde::{Deserialize, Serialize};

use crate::prep::hollow::HollowOptions;
use crate::prep::orient::OrientWeights;
use crate::prep::repair::RepairOptions;
use crate::prep::split::SplitSettings;
use crate::slice::SliceOptions;
use crate::support::{Preset, SupportParams};

/// Missing values (older projects) take their defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub preset: Preset,
    pub support: SupportParams,
    pub hollow: HollowOptions,
    pub repair: RepairOptions,
    pub split: SplitSettings,
    pub orient: OrientWeights,
    /// Space between parts when arranging (mm).
    pub arrange_gap_mm: f32,
    pub slice: SliceOptions,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            preset: Preset::default(),
            support: SupportParams::default(),
            hollow: HollowOptions::default(),
            repair: RepairOptions::default(),
            split: SplitSettings::default(),
            orient: OrientWeights::default(),
            arrange_gap_mm: 5.0,
            slice: SliceOptions::default(),
        }
    }
}

impl Settings {
    /// Checks every section, returning a clear message for bad input.
    pub fn validate(&self) -> Result<(), String> {
        self.support.validate()?;
        self.hollow.validate()?;
        self.repair.validate()?;
        self.split.validate()?;
        self.orient.validate()?;
        if !(0.0..=100.0).contains(&self.arrange_gap_mm) {
            return Err("arrange gap must be between 0 and 100 mm".into());
        }
        if !matches!(self.slice.antialias, 1 | 2 | 4 | 8) {
            return Err("antialias must be 1, 2, 4 or 8".into());
        }
        Ok(())
    }
}
