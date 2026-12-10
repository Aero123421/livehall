//! Surface materials: random-incidence absorption and scattering coefficients
//! in octave bands 63 Hz … 8 kHz.
//!
//! The library values are representative figures of the kind found in common
//! room-acoustics tables (they are not measurements of a specific product).
//! Users can supply their own coefficients in scene files.
//!
//! The materials added with version 0.5 (marked "table" in their
//! description) carry the 125 Hz – 4 kHz values of one published table
//! entry each, which the description names. Such tables stop at 125 Hz. The
//! 63 Hz value is an extrapolation by one fixed rule: the 125 Hz value for
//! constructions that absorb as panels over a cavity (their resonance lies
//! around or below 125 Hz), half the 125 Hz value for porous absorbers,
//! seats and people (whose absorption falls with the wavelength), and the
//! 125 Hz value for massive surfaces. Where a table has no 8 kHz value, the
//! 4 kHz value is repeated.

use crate::bands::interp_logf;
use serde::{Deserialize, Serialize};

/// Octave-band centre frequencies at which material data are given.
pub const MAT_FREQS: [f64; 8] = [62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];

/// Absorption α and scattering s per octave band (63 Hz … 8 kHz).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Material {
    pub absorption: [f64; 8],
    pub scattering: [f64; 8],
}

impl Material {
    /// A fully absorbing, open boundary (sky, open side of a festival field).
    pub const OPEN: Material = Material {
        absorption: [1.0; 8],
        scattering: [0.0; 8],
    };

    pub fn new(absorption: [f64; 8], scattering: [f64; 8]) -> Self {
        Material {
            absorption,
            scattering,
        }
    }

    pub fn is_open(&self) -> bool {
        self.absorption.iter().all(|&a| a >= 1.0)
    }

    pub fn is_valid(&self) -> bool {
        self.absorption
            .iter()
            .chain(self.scattering.iter())
            .all(|&v| v.is_finite() && (0.0..=1.0).contains(&v))
    }

    /// Absorption at frequency `f` (log-frequency interpolation, clamped).
    pub fn alpha(&self, f: f64) -> f64 {
        interp_logf(&MAT_FREQS, &self.absorption, f).clamp(0.0, 1.0)
    }

    /// Scattering coefficient at frequency `f`.
    pub fn scattering_at(&self, f: f64) -> f64 {
        interp_logf(&MAT_FREQS, &self.scattering, f).clamp(0.0, 1.0)
    }

    /// Specular pressure reflection factor `sqrt((1-α)(1-s))` (energy that is
    /// absorbed or scattered leaves the specular path).
    pub fn specular_reflection(&self, f: f64) -> f64 {
        ((1.0 - self.alpha(f)) * (1.0 - self.scattering_at(f)))
            .max(0.0)
            .sqrt()
    }

    /// Look up a material of the built-in library by name.
    pub fn named(name: &str) -> Option<Material> {
        LIBRARY
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|(_, _, m)| *m)
    }
}

const fn m(a: [f64; 8], s: [f64; 8]) -> Material {
    Material {
        absorption: a,
        scattering: s,
    }
}

const SMOOTH: [f64; 8] = [0.05, 0.05, 0.05, 0.06, 0.07, 0.08, 0.10, 0.12];
const ROUGH: [f64; 8] = [0.10, 0.10, 0.12, 0.15, 0.20, 0.25, 0.30, 0.35];
const PEOPLE: [f64; 8] = [0.30, 0.40, 0.50, 0.60, 0.70, 0.70, 0.70, 0.70];

/// Built-in material library: `(name, description, material)`.
pub const LIBRARY: &[(&str, &str, Material)] = &[
    (
        "open",
        "Open boundary / sky (no reflection)",
        Material::OPEN,
    ),
    (
        "concrete_painted",
        "Painted concrete or block wall",
        m([0.01, 0.01, 0.01, 0.02, 0.02, 0.02, 0.02, 0.03], SMOOTH),
    ),
    (
        "concrete_rough",
        "Unpainted rough concrete",
        m([0.02, 0.02, 0.03, 0.03, 0.04, 0.05, 0.07, 0.08], ROUGH),
    ),
    (
        "brick",
        "Brick wall",
        m([0.02, 0.03, 0.03, 0.04, 0.05, 0.07, 0.07, 0.08], ROUGH),
    ),
    (
        "plasterboard",
        "Gypsum board on studs (panel absorption at low frequencies)",
        m([0.30, 0.29, 0.10, 0.05, 0.04, 0.07, 0.09, 0.09], SMOOTH),
    ),
    (
        "plywood",
        "Plywood / scaffold panelling",
        m([0.30, 0.28, 0.22, 0.17, 0.09, 0.10, 0.11, 0.11], SMOOTH),
    ),
    (
        "glass",
        "Large glazing",
        m([0.25, 0.30, 0.20, 0.15, 0.10, 0.06, 0.04, 0.03], SMOOTH),
    ),
    (
        "metal_panel",
        "Lightweight sheet-metal cladding (panel resonance at low frequencies)",
        m([0.30, 0.25, 0.15, 0.08, 0.05, 0.05, 0.05, 0.05], SMOOTH),
    ),
    (
        "wood_stage",
        "Wooden stage deck with backline and risers",
        m(
            [0.18, 0.15, 0.11, 0.10, 0.07, 0.06, 0.07, 0.07],
            [0.20, 0.30, 0.40, 0.50, 0.50, 0.50, 0.50, 0.50],
        ),
    ),
    (
        "audience_standing",
        "Densely packed standing audience (per floor area)",
        m([0.15, 0.30, 0.50, 0.70, 0.82, 0.86, 0.86, 0.82], PEOPLE),
    ),
    (
        "audience_seated",
        "Occupied upholstered seating",
        m([0.30, 0.55, 0.72, 0.85, 0.92, 0.92, 0.88, 0.82], PEOPLE),
    ),
    (
        "seats_empty_plastic",
        "Empty plastic stadium seats",
        m(
            [0.05, 0.06, 0.08, 0.10, 0.12, 0.13, 0.14, 0.14],
            [0.20, 0.30, 0.40, 0.50, 0.60, 0.60, 0.60, 0.60],
        ),
    ),
    (
        "acoustic_panel",
        "50 mm mineral-wool panel with air gap",
        m([0.20, 0.45, 0.85, 0.95, 0.95, 0.92, 0.90, 0.85], SMOOTH),
    ),
    (
        "acoustic_ceiling",
        "Suspended mineral-fibre ceiling tiles",
        m([0.30, 0.45, 0.60, 0.70, 0.80, 0.80, 0.75, 0.70], SMOOTH),
    ),
    (
        "drape_velour",
        "Heavy velour drape, gathered",
        m([0.04, 0.10, 0.35, 0.55, 0.70, 0.70, 0.65, 0.60], ROUGH),
    ),
    (
        "roof_deck_insulated",
        "Perforated steel roof deck with insulation (arena roof)",
        m([0.30, 0.50, 0.70, 0.80, 0.75, 0.65, 0.60, 0.55], ROUGH),
    ),
    (
        "membrane_roof",
        "Fabric membrane roof (dome); its low-frequency transparency counts as absorption",
        m([0.55, 0.45, 0.30, 0.18, 0.12, 0.10, 0.08, 0.08], SMOOTH),
    ),
    (
        "grass",
        "Lawn / festival field ground",
        m(
            [0.10, 0.11, 0.26, 0.60, 0.69, 0.92, 0.98, 0.98],
            [0.10, 0.10, 0.15, 0.20, 0.30, 0.40, 0.50, 0.50],
        ),
    ),
    (
        "asphalt",
        "Asphalt or sealed concrete ground",
        m([0.02, 0.02, 0.03, 0.03, 0.03, 0.04, 0.05, 0.05], SMOOTH),
    ),
    // ---- added with 0.5: one table entry each (see the module text) ----
    (
        "plasterboard_double",
        "Table: 2 x 13 mm plasterboard on steel frame, 50 mm mineral wool in the cavity",
        m([0.15, 0.15, 0.10, 0.06, 0.04, 0.04, 0.05, 0.05], SMOOTH),
    ),
    (
        "plasterboard_ceiling",
        "Table: plasterboard ceiling on battens with a large air space above",
        m([0.20, 0.20, 0.15, 0.10, 0.08, 0.04, 0.02, 0.02], SMOOTH),
    ),
    (
        "wood_lining",
        "Table: wooden lining, 12 mm, fixed on a frame",
        m([0.27, 0.27, 0.23, 0.22, 0.15, 0.10, 0.07, 0.06], SMOOTH),
    ),
    (
        "wood_floor",
        "Table: audience floor, 2 layers, 33 mm on sleepers over concrete",
        m([0.09, 0.09, 0.06, 0.05, 0.05, 0.05, 0.04, 0.04], SMOOTH),
    ),
    (
        "absorber_deep",
        "Table: 50 mm mineral wool (70 kg/m3) 300 mm in front of the wall",
        m([0.35, 0.70, 0.45, 0.65, 0.60, 0.75, 0.65, 0.65], SMOOTH),
    ),
    (
        "perforated_panel",
        "Table: perforated veneered chipboard, 150 mm cavity with 30 mm mineral wool",
        m([0.41, 0.41, 0.67, 0.58, 0.59, 0.68, 0.35, 0.35], SMOOTH),
    ),
    (
        "perforated_metal_ceiling",
        "Table: fibre absorber on perforated sheet metal, 200 mm cavity with 20 mm mineral wool",
        m([0.24, 0.48, 0.97, 1.00, 0.97, 1.00, 1.00, 1.00], SMOOTH),
    ),
    (
        "metal_panel_ceiling",
        "Table: metal panel ceiling backed by 20 mm acoustic tiles, 35 cm cavity",
        m([0.59, 0.59, 0.80, 0.82, 0.65, 0.27, 0.23, 0.23], SMOOTH),
    ),
    (
        "baffles",
        "Table: hanging absorber panels (foam), 400 mm deep, 700 mm apart",
        m([0.10, 0.20, 0.30, 0.60, 0.75, 0.70, 0.70, 0.70], ROUGH),
    ),
    (
        "curtain_folded",
        "Table: curtain fabric, folded, 15 cm from the wall",
        m([0.06, 0.12, 0.60, 0.98, 1.00, 1.00, 1.00, 1.00], ROUGH),
    ),
    (
        "carpet",
        "Table: 9 mm tufted pile carpet on felt underlay",
        m([0.04, 0.08, 0.08, 0.30, 0.60, 0.75, 0.80, 0.80], SMOOTH),
    ),
    (
        "crowd_standing",
        "Table: audience area, 2 persons per m2 (a standing crowd)",
        m([0.13, 0.26, 0.46, 0.87, 0.99, 0.99, 0.99, 0.99], PEOPLE),
    ),
    (
        "audience_hard_seats",
        "Table: audience on wooden chairs, 2 per m2 (occupied hard or plastic seats)",
        m([0.12, 0.24, 0.40, 0.78, 0.98, 0.96, 0.87, 0.87], PEOPLE),
    ),
    (
        "audience_upholstered",
        "Table: audience in moderately upholstered chairs (0.85 m x 0.63 m each)",
        m([0.36, 0.72, 0.82, 0.91, 0.93, 0.94, 0.87, 0.87], PEOPLE),
    ),
    (
        "seats_empty_upholstered",
        "Table: heavily upholstered seats, unoccupied",
        m(
            [0.35, 0.70, 0.76, 0.81, 0.84, 0.84, 0.81, 0.81],
            [0.20, 0.30, 0.40, 0.50, 0.60, 0.60, 0.60, 0.60],
        ),
    ),
    (
        "seats_empty",
        "Table: empty chairs, upholstered with cloth cover",
        m(
            [0.22, 0.44, 0.60, 0.77, 0.89, 0.82, 0.70, 0.70],
            [0.20, 0.30, 0.40, 0.50, 0.60, 0.60, 0.60, 0.60],
        ),
    ),
];

/// What a surface turns into when its audience has gone home.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Emptied {
    /// The surface underneath (a standing audience leaves the bare floor).
    Bare,
    /// Another library material (the empty seats).
    Material(&'static str),
}

/// The empty counterpart of a library material that stands for people, or
/// `None` for every other material (see `Venue::occupancy`).
pub fn emptied(name: &str) -> Option<Emptied> {
    match name {
        "audience_standing" | "crowd_standing" => Some(Emptied::Bare),
        "audience_seated" => Some(Emptied::Material("seats_empty")),
        "audience_upholstered" => Some(Emptied::Material("seats_empty_upholstered")),
        "audience_hard_seats" => Some(Emptied::Material("seats_empty_plastic")),
        _ => None,
    }
}

impl Material {
    /// `self` on the share `occupancy` of the area and `empty` on the rest.
    pub fn occupied(&self, empty: &Material, occupancy: f64) -> Material {
        let mix = |a: f64, b: f64| occupancy * a + (1.0 - occupancy) * b;
        Material {
            absorption: std::array::from_fn(|i| mix(self.absorption[i], empty.absorption[i])),
            scattering: std::array::from_fn(|i| mix(self.scattering[i], empty.scattering[i])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_is_valid_and_unique() {
        for (i, (n, _, mat)) in LIBRARY.iter().enumerate() {
            assert!(mat.is_valid(), "{n}");
            for (m2, _, _) in &LIBRARY[i + 1..] {
                assert_ne!(n, m2);
            }
        }
        assert!(Material::named("open").unwrap().is_open());
        assert!(Material::named("nope").is_none());
    }

    #[test]
    fn reflection_factor() {
        let c = Material::named("concrete_painted").unwrap();
        let r = c.specular_reflection(1000.0);
        assert!((r - ((1.0 - 0.02) * (1.0 - 0.07f64)).sqrt()).abs() < 1e-12);
        assert_eq!(Material::OPEN.specular_reflection(1000.0), 0.0);
    }
}
