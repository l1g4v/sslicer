//! Support parameters and the Light / Medium / Heavy presets (spec 3.3).

use serde::{Deserialize, Serialize};

use crate::profile::Film;

/// Support size preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    Light,
    #[default]
    Medium,
    Heavy,
}

/// Which structure carries the tips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Lattice where at least 12 contacts are high enough, tree below (spec 3.5).
    #[default]
    Auto,
    /// Tango "smart support": crossed-diamond scaffold.
    Lattice,
    /// Merged bar supports.
    Tree,
    /// One shaft per tip, braced (Tango "bar support").
    Bar,
    /// Comparison baseline: 2 mm grid, plain bars, no bracing, no load pass.
    Grid,
}

/// Bracing pattern between bar shafts (names from Tango, meanings inferred).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cross {
    #[default]
    Mst,
    Min2,
    Border,
    Off,
}

/// A "support script": every editable number. Lengths in mm, angles in degrees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SupportParams {
    pub mode: Mode,
    pub cross: Cross,
    pub critical_angle_deg: f32,
    pub anchor_distance_mm: f32,
    pub border_anchor_distance_mm: f32,
    pub lowest_anchor_distance_mm: f32,
    pub reinforce_height_mm: f32,
    pub tip_diameter_mm: f32,
    pub tip_depth_mm: f32,
    pub tip_length_mm: f32,
    pub tip_base_diameter_mm: f32,
    /// 0 = no contact ball.
    pub ball_diameter_mm: f32,
    pub strut_diameter_mm: f32,
    pub strut_sides: u32,
    pub diamond_width_mm: f32,
    pub diamond_angle_deg: f32,
    pub height_width_ratio: u32,
    pub max_extend: u32,
    /// Turns the lattice grid around the Z axis (Tango `rotateAngle`).
    pub lattice_rotate_deg: f32,
    /// Extra member thickness at the foot of the lattice (Tango cluster
    /// `bottomWidth`/`topWidth`): 0 = uniform, 1 = the bottom is twice the top.
    pub lattice_taper: f32,
    pub simplify_level: u32,
    pub foot_height_mm: f32,
    pub foot_radius_mm: f32,
    pub base_height_mm: f32,
    pub base_offset_mm: f32,
    pub base_slot_angle_deg: f32,
    pub z_lift_mm: f32,
    pub clearance_mm: f32,
    /// Contacts with no way to the plate, as inside a hollow, stand on the part.
    pub allow_part_landing: bool,
    /// Horizontal distance at which tree shafts merge and get braced.
    pub merge_distance_mm: f32,
    /// Longest a lattice tip branch may reach sideways to a node.
    pub branch_max_mm: f32,
    /// Tip branches shorter than this are avoided when a longer node fits
    /// (Tango `shortSupLength`: stubby contacts break off first).
    pub branch_min_mm: f32,
    /// How far a contact head may tilt from straight down.
    pub head_max_tilt_deg: f32,
    /// Peel stress of the film, kPa.
    pub sigma_film_kpa: f32,
    /// Tip holding stress, MPa.
    pub tau_tip_mpa: f32,
    pub safety_factor: f32,
    /// Detection slice height and raster cell.
    pub layer_height_mm: f32,
    pub cell_mm: f32,
}

impl Default for SupportParams {
    fn default() -> Self {
        SupportParams::preset(Preset::Medium)
    }
}

impl SupportParams {
    pub fn preset(p: Preset) -> Self {
        let medium = SupportParams {
            mode: Mode::Auto,
            cross: Cross::Mst,
            critical_angle_deg: 45.0,
            anchor_distance_mm: 2.0,
            border_anchor_distance_mm: 1.5,
            lowest_anchor_distance_mm: 1.0,
            reinforce_height_mm: 2.5,
            tip_diameter_mm: 0.30,
            tip_depth_mm: 0.15,
            tip_length_mm: 2.0,
            tip_base_diameter_mm: 0.8,
            ball_diameter_mm: 0.0,
            strut_diameter_mm: 1.0,
            strut_sides: 12,
            diamond_width_mm: 10.0,
            diamond_angle_deg: 45.0,
            height_width_ratio: 4,
            max_extend: 1,
            lattice_rotate_deg: 0.0,
            lattice_taper: 0.5,
            simplify_level: 2,
            foot_height_mm: 0.5,
            foot_radius_mm: 1.5,
            base_height_mm: 1.0,
            base_offset_mm: 2.0,
            base_slot_angle_deg: 45.0,
            z_lift_mm: 5.0,
            clearance_mm: 0.5,
            allow_part_landing: true,
            merge_distance_mm: 10.0,
            branch_max_mm: 10.0,
            branch_min_mm: 1.0,
            head_max_tilt_deg: 60.0,
            sigma_film_kpa: 25.0,
            tau_tip_mpa: 4.0,
            safety_factor: 1.0,
            layer_height_mm: 0.05,
            cell_mm: 0.05,
        };
        match p {
            Preset::Medium => medium,
            Preset::Light => SupportParams {
                anchor_distance_mm: 1.5,
                border_anchor_distance_mm: 1.2,
                reinforce_height_mm: 2.0,
                tip_diameter_mm: 0.20,
                tip_depth_mm: 0.10,
                tip_length_mm: 1.5,
                tip_base_diameter_mm: 0.6,
                strut_diameter_mm: 0.8,
                diamond_width_mm: 8.0,
                max_extend: 0,
                lattice_taper: 0.3,
                simplify_level: 3,
                foot_radius_mm: 1.0,
                base_height_mm: 0.8,
                ..medium
            },
            Preset::Heavy => SupportParams {
                reinforce_height_mm: 3.0,
                tip_diameter_mm: 0.40,
                tip_depth_mm: 0.20,
                tip_length_mm: 2.5,
                tip_base_diameter_mm: 1.0,
                ball_diameter_mm: 0.6,
                strut_diameter_mm: 1.4,
                height_width_ratio: 3,
                max_extend: 2,
                lattice_taper: 0.8,
                simplify_level: 1,
                foot_height_mm: 0.8,
                foot_radius_mm: 2.0,
                base_height_mm: 1.5,
                base_offset_mm: 3.0,
                z_lift_mm: 6.0,
                ..medium
            },
        }
    }

    /// Sets the film-dependent peel stress (pessimistic end of the spec band).
    pub fn with_film(mut self, film: Film) -> Self {
        self.sigma_film_kpa = match film {
            Film::Fep => 25.0,
            Film::Acf => 20.0,
        };
        self
    }

    /// Height of one lattice cell.
    pub fn cell_height_mm(&self) -> f32 {
        self.diamond_width_mm * self.diamond_angle_deg.to_radians().tan()
    }

    /// Raises the lift where [`Mode::Lattice`] needs it: one cell must fit under
    /// the part, or there is nothing to build and bars would take over.
    pub fn fit_lift(&mut self) {
        if self.mode == Mode::Lattice {
            let need = self.base_height_mm + self.cell_height_mm() + self.tip_length_mm;
            self.z_lift_mm = self.z_lift_mm.max(need.ceil());
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        // Outer limits keep typos and hostile input from exploding the work.
        for (name, v, lo, hi) in [
            ("critical_angle_deg", self.critical_angle_deg, 0.0, 89.0),
            ("anchor_distance_mm", self.anchor_distance_mm, 0.2, 100.0),
            (
                "border_anchor_distance_mm",
                self.border_anchor_distance_mm,
                0.2,
                100.0,
            ),
            (
                "lowest_anchor_distance_mm",
                self.lowest_anchor_distance_mm,
                0.2,
                100.0,
            ),
            ("reinforce_height_mm", self.reinforce_height_mm, 0.0, 100.0),
            ("tip_diameter_mm", self.tip_diameter_mm, 0.05, 10.0),
            ("tip_depth_mm", self.tip_depth_mm, 0.0, 5.0),
            ("tip_length_mm", self.tip_length_mm, 0.1, 50.0),
            ("ball_diameter_mm", self.ball_diameter_mm, 0.0, 10.0),
            ("strut_diameter_mm", self.strut_diameter_mm, 0.1, 20.0),
            ("diamond_width_mm", self.diamond_width_mm, 2.0, 100.0),
            ("lattice_rotate_deg", self.lattice_rotate_deg, 0.0, 360.0),
            ("lattice_taper", self.lattice_taper, 0.0, 2.0),
            ("branch_min_mm", self.branch_min_mm, 0.0, 50.0),
            ("foot_height_mm", self.foot_height_mm, 0.0, 20.0),
            ("foot_radius_mm", self.foot_radius_mm, 0.0, 20.0),
            ("base_height_mm", self.base_height_mm, 0.0, 20.0),
            ("base_offset_mm", self.base_offset_mm, 0.0, 50.0),
            ("base_slot_angle_deg", self.base_slot_angle_deg, 5.0, 90.0),
            ("z_lift_mm", self.z_lift_mm, 0.0, 200.0),
            ("clearance_mm", self.clearance_mm, 0.0, 10.0),
            ("merge_distance_mm", self.merge_distance_mm, 1.0, 100.0),
            ("branch_max_mm", self.branch_max_mm, 1.0, 100.0),
            ("head_max_tilt_deg", self.head_max_tilt_deg, 0.0, 90.0),
            ("sigma_film_kpa", self.sigma_film_kpa, 0.0, 1000.0),
            ("safety_factor", self.safety_factor, 0.0, 100.0),
            ("layer_height_mm", self.layer_height_mm, 0.01, 1.0),
            ("cell_mm", self.cell_mm, 0.02, 1.0),
        ] {
            if !(lo..=hi).contains(&v) {
                return Err(format!("{name} must be between {lo} and {hi}"));
            }
        }
        if self.max_extend > 20 || self.height_width_ratio > 100 {
            return Err("max_extend must be at most 20, height_width_ratio at most 100".into());
        }
        let positive = [
            ("anchor_distance_mm", self.anchor_distance_mm),
            ("border_anchor_distance_mm", self.border_anchor_distance_mm),
            ("lowest_anchor_distance_mm", self.lowest_anchor_distance_mm),
            ("tip_diameter_mm", self.tip_diameter_mm),
            ("tip_length_mm", self.tip_length_mm),
            ("diamond_width_mm", self.diamond_width_mm),
            ("layer_height_mm", self.layer_height_mm),
            ("cell_mm", self.cell_mm),
            ("tau_tip_mpa", self.tau_tip_mpa),
        ];
        for (name, v) in positive {
            if !(v.is_finite() && v > 0.0) {
                return Err(format!("{name} must be above 0"));
            }
        }
        if !(self.tip_diameter_mm < self.tip_base_diameter_mm
            && self.tip_base_diameter_mm <= self.strut_diameter_mm)
        {
            return Err("need tip_diameter < tip_base_diameter <= strut_diameter".into());
        }
        if !(30.0..=80.0).contains(&self.diamond_angle_deg) {
            return Err("diamond_angle_deg must be 30..=80".into());
        }
        if !(3..=64).contains(&self.strut_sides) || self.height_width_ratio == 0 {
            return Err("strut_sides must be 3..=64 and height_width_ratio above 0".into());
        }
        Ok(())
    }
}
