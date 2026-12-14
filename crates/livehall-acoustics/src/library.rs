//! Venues as data: venue packs and the venue library.
//!
//! A *venue pack* is one JSON file that describes a venue and the PA in it:
//! the room (box, cut planes, materials), the rig and, if needed, its own
//! materials. Nothing has to be compiled to add one:
//!
//! ```json
//! {
//!   "format": "livehall-venue",
//!   "version": 1,
//!   "id": "my_room",
//!   "title": "My rehearsal room",
//!   "materials": {
//!     "carpet": { "absorption": [0.02, 0.04, 0.08, 0.2, 0.35, 0.4, 0.4, 0.4],
//!                 "scattering": [0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1] }
//!   },
//!   "venue": { "…": "as in a scene" },
//!   "rig": { "…": "as in a scene" }
//! }
//! ```
//!
//! Wherever the venue names a material, a name defined under `materials`
//! refers to that definition; all other names are looked up in the built-in
//! material library. A pack is checked completely when it is loaded (geometry,
//! materials, rig, tuning), so a venue that loads also simulates.
//!
//! The [`VenueLibrary`] holds packs by id: the built-in venues (five defined
//! in code, the others shipped as packs in `venues/`) plus whatever is added
//! from files or directories at run time.

use crate::air::Atmosphere;
use crate::error::{ensure, SceneError};
use crate::geometry::Venue;
use crate::material::Material;
use crate::presets;
use crate::receiver::ReceiverKind;
use crate::rig::Rig;
use crate::scene::{Listener, Mix, Quality, Scene};
use crate::simulate::preflight;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Value of a pack's `format` field.
pub const PACK_FORMAT: &str = "livehall-venue";
/// Newest pack version this library reads and the one it writes.
pub const PACK_VERSION: u32 = 1;

/// The packs shipped with the library (besides the venues defined in code).
const EMBEDDED: [&str; 13] = [
    include_str!("../venues/livehouse.json"),
    include_str!("../venues/theater.json"),
    include_str!("../venues/church.json"),
    include_str!("../venues/stadium.json"),
    include_str!("../venues/jazz-club.json"),
    include_str!("../venues/gym.json"),
    include_str!("../venues/concert-hall.json"),
    include_str!("../venues/warehouse.json"),
    include_str!("../venues/octagon.json"),
    include_str!("../venues/expo.json"),
    include_str!("../venues/tent.json"),
    include_str!("../venues/amphitheatre.json"),
    include_str!("../venues/cinema.json"),
];

/// A material defined by a pack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackMaterial {
    /// Absorption coefficient in the octave bands 63 Hz … 8 kHz.
    pub absorption: [f64; 8],
    /// Scattering coefficient in the same bands.
    pub scattering: [f64; 8],
    #[serde(default, skip_serializing_if = "crate::strict::empty_str")]
    pub description: String,
    /// For a material that stands for people: what is left when they are
    /// gone (see `Venue::occupancy`) — the name of a built-in material, of
    /// another material of the pack, or `"bare"` for the surface underneath.
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub empty: Option<String>,
}

/// A venue with its PA, as data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VenuePack {
    pub format: String,
    pub version: u32,
    /// Short name used to select the venue: lower-case letters, digits, `_`
    /// and `-`.
    pub id: String,
    /// One line for listings.
    pub title: String,
    #[serde(default, skip_serializing_if = "crate::strict::empty_str")]
    pub description: String,
    /// Materials of this pack (kept for reference; in `venue` they are
    /// already filled in).
    #[serde(default, skip_serializing_if = "crate::strict::empty_map")]
    pub materials: BTreeMap<String, PackMaterial>,
    pub venue: Venue,
    pub rig: Rig,
    #[serde(default)]
    pub atmosphere: Atmosphere,
}

/// Replace `"material": "<name>"` by the pack's definition of `<name>`.
fn fill_in_materials(value: &mut serde_json::Value, materials: &BTreeMap<String, PackMaterial>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                let named = v.as_str().and_then(|name| materials.get(name));
                match named {
                    Some(m) if key == "material" => {
                        *v = match &m.empty {
                            None => serde_json::json!({
                                "absorption": m.absorption,
                                "scattering": m.scattering,
                            }),
                            Some(empty) => {
                                let empty = match materials.get(empty) {
                                    Some(e) => serde_json::json!({
                                        "absorption": e.absorption,
                                        "scattering": e.scattering,
                                    }),
                                    None => serde_json::json!(empty),
                                };
                                serde_json::json!({
                                    "absorption": m.absorption,
                                    "scattering": m.scattering,
                                    "empty": empty,
                                })
                            }
                        };
                    }
                    _ => fill_in_materials(v, materials),
                }
            }
        }
        serde_json::Value::Array(items) => {
            for v in items {
                fill_in_materials(v, materials);
            }
        }
        _ => {}
    }
}

impl VenuePack {
    /// Parse and check a pack.
    pub fn from_json(json: &str) -> Result<VenuePack, SceneError> {
        let bad = |m: String| SceneError::new(format!("venue pack: {m}"));
        let mut value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| bad(format!("JSON: {e}")))?;
        let format = value.get("format").and_then(|v| v.as_str()).unwrap_or("");
        ensure!(
            format == PACK_FORMAT,
            "venue pack: \"format\" must be \"{PACK_FORMAT}\""
        );
        let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        ensure!(
            (1..=PACK_VERSION as u64).contains(&version),
            "venue pack: version {version} is not supported (this library reads up to {PACK_VERSION})"
        );
        let materials: BTreeMap<String, PackMaterial> = match value.get("materials") {
            Some(m) => {
                serde_json::from_value(m.clone()).map_err(|e| bad(format!("materials: {e}")))?
            }
            None => BTreeMap::new(),
        };
        for (name, m) in &materials {
            // A pack may use the name of a built-in material: inside the
            // pack its own definition counts (the library grows, and a pack
            // written for an older version must go on loading and sounding
            // as it did).
            ensure!(
                Material::new(m.absorption, m.scattering).is_valid(),
                "venue pack: material '{name}': coefficients must be in [0, 1]"
            );
            if let Some(empty) = &m.empty {
                let known = empty == "bare"
                    || Material::named(empty).is_some()
                    || materials.get(empty).is_some_and(|e| e.empty.is_none());
                ensure!(
                    known,
                    "venue pack: material '{name}': \"empty\" must be \"bare\", a built-in material or another material of the pack (one that has no \"empty\" itself)"
                );
            }
        }
        if let Some(venue) = value.get_mut("venue") {
            fill_in_materials(venue, &materials);
        }
        let pack: VenuePack =
            serde_json::from_value(value.clone()).map_err(|e| bad(e.to_string()))?;
        // A misspelt or misplaced key would silently be ignored — a venue
        // without its stands still "works".
        let mut unknown = Vec::new();
        let written = crate::strict::full_value(&pack).map_err(|e| bad(e.to_string()))?;
        crate::strict::unknown_keys(&value, &written, "", &mut unknown);
        ensure!(
            unknown.is_empty(),
            "venue pack '{}': unknown field(s): {}",
            pack.id,
            unknown.join(", ")
        );
        pack.check()?;
        Ok(pack)
    }

    fn check(&self) -> Result<(), SceneError> {
        let id_ok = !self.id.is_empty()
            && self.id.len() <= 32
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        ensure!(
            id_ok,
            "venue pack: id '{}' must be 1…32 characters of a–z, 0–9, _ and -",
            self.id
        );
        ensure!(
            !self.title.trim().is_empty(),
            "venue pack '{}': a title is required",
            self.id
        );
        let wrap = |e: SceneError| SceneError::new(format!("venue pack '{}': {}", self.id, e.0));
        self.check_layout().map_err(wrap)?;
        let scene = self.scene().map_err(wrap)?;
        // Everything up to the tuning of the PA: a pack that loads simulates.
        preflight(&scene, 48000.0).map_err(wrap)
    }

    /// What the tuning and the seats rely on: the audience area is a flat
    /// piece of floor inside the room, in front of the stage, and the mixing
    /// position stands in it, in front of the PA.
    fn check_layout(&self) -> Result<(), SceneError> {
        let v = &self.venue;
        let a = &v.audience;
        ensure!(
            a.y[0] < a.y[1] && a.y[0] >= v.stage_depth && a.y[1] <= v.depth,
            "the audience area must lie between the stage edge and the rear wall"
        );
        ensure!(
            a.half_width > 0.0 && a.half_width <= v.width / 2.0,
            "the audience area is wider than the room"
        );
        ensure!(
            v.foh.y > self.rig.main.y + 1.0 && v.foh.y >= a.y[0] && v.foh.y <= a.y[1],
            "the mixing position must be in the audience area, in front of the PA"
        );
        let room = crate::geometry::Room::from_venue(v)?;
        let (x, y0, y1) = (a.half_width - 0.01, a.y[0] + 0.01, a.y[1] - 0.01);
        for (px, py) in [(-x, y0), (x, y0), (-x, y1), (x, y1), (0.0, 0.5 * (y0 + y1))] {
            ensure!(
                room.floor_height(px, py) < 0.05,
                "the audience area must be flat floor; model stands as cut planes outside it \
                 (the floor rises at x = {px:.1}, y = {py:.1})"
            );
        }
        Ok(())
    }

    /// The pack as JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("pack serialises")
    }

    /// A pack from a scene (the listener, mix and quality are not part of a
    /// venue).
    pub fn from_scene(id: &str, title: &str, scene: &Scene) -> VenuePack {
        VenuePack {
            format: PACK_FORMAT.into(),
            version: PACK_VERSION,
            id: id.into(),
            title: title.into(),
            description: String::new(),
            materials: BTreeMap::new(),
            venue: scene.venue.clone(),
            rig: scene.rig.clone(),
            atmosphere: scene.atmosphere,
        }
    }

    /// A scene in this venue: a binaural listener at the mixing position,
    /// default mix, standard quality.
    pub fn scene(&self) -> Result<Scene, SceneError> {
        let mut scene = Scene {
            listener: Listener {
                position: self.venue.foh,
                yaw_deg: 0.0,
                receiver: ReceiverKind::binaural(),
            },
            venue: self.venue.clone(),
            rig: self.rig.clone(),
            atmosphere: self.atmosphere,
            mix: Mix::default(),
            quality: Quality::Standard,
            seed: 0x11FE_4A11,
            wave_bass: true,
        };
        if let Some(p) = presets::seat_position(&scene, "foh") {
            let mut at_seat = scene.clone();
            at_seat.listener.position = p;
            if at_seat.validate().is_ok() {
                scene = at_seat;
            }
        }
        scene.validate()?;
        Ok(scene)
    }
}

/// Venues by id.
#[derive(Clone, Debug, Default)]
pub struct VenueLibrary {
    packs: Vec<VenuePack>,
}

impl VenueLibrary {
    /// An empty library.
    pub fn new() -> VenueLibrary {
        VenueLibrary::default()
    }

    /// The built-in venues.
    pub fn builtin() -> VenueLibrary {
        // Checking the shipped packs takes a moment: do it once per process.
        static BUILTIN: std::sync::OnceLock<VenueLibrary> = std::sync::OnceLock::new();
        BUILTIN.get_or_init(VenueLibrary::build_builtin).clone()
    }

    fn build_builtin() -> VenueLibrary {
        let mut lib = VenueLibrary::new();
        for name in presets::PRESETS {
            let scene = presets::preset(name).expect("built-in preset");
            let title = presets::description(name).unwrap_or_default();
            lib.packs.push(VenuePack::from_scene(name, &title, &scene));
        }
        for json in EMBEDDED {
            lib.packs
                .push(VenuePack::from_json(json).expect("shipped venue pack is valid"));
        }
        lib
    }

    /// All packs, in the order they were added.
    pub fn packs(&self) -> &[VenuePack] {
        &self.packs
    }

    pub fn ids(&self) -> Vec<&str> {
        self.packs.iter().map(|p| p.id.as_str()).collect()
    }

    pub fn get(&self, id: &str) -> Option<&VenuePack> {
        self.packs.iter().find(|p| p.id == id)
    }

    /// A scene in venue `id` (listener at the mixing position).
    pub fn scene(&self, id: &str) -> Option<Scene> {
        self.get(id).and_then(|p| p.scene().ok())
    }

    /// Add a pack; a pack with the same id is replaced. Returns true if it
    /// replaced one.
    pub fn add(&mut self, pack: VenuePack) -> bool {
        match self.packs.iter_mut().find(|p| p.id == pack.id) {
            Some(slot) => {
                *slot = pack;
                true
            }
            None => {
                self.packs.push(pack);
                false
            }
        }
    }

    /// Parse, check and add a pack; returns its id.
    pub fn add_json(&mut self, json: &str) -> Result<String, SceneError> {
        let pack = VenuePack::from_json(json)?;
        let id = pack.id.clone();
        self.add(pack);
        Ok(id)
    }

    /// Add the pack in `path`; returns its id.
    pub fn load_file(&mut self, path: &Path) -> Result<String, SceneError> {
        let wrap = |m: String| SceneError::new(format!("{}: {m}", path.display()));
        let json = std::fs::read_to_string(path).map_err(|e| wrap(e.to_string()))?;
        self.add_json(&json).map_err(|e| wrap(e.0))
    }

    /// Add every `*.json` pack in `dir` (in file-name order); returns their
    /// ids. Stops at the first file that is not a valid pack and names it.
    pub fn load_dir(&mut self, dir: &Path) -> Result<Vec<String>, SceneError> {
        let wrap = |e: std::io::Error| SceneError::new(format!("{}: {e}", dir.display()));
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .map_err(wrap)?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        let mut ids = Vec::new();
        for file in &files {
            // A directory may hold rig packs next to the venue packs.
            let other = std::fs::read_to_string(file)
                .ok()
                .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
                .and_then(|v| {
                    v.get("format")
                        .and_then(|f| f.as_str())
                        .map(|f| f == crate::rigs::RIG_FORMAT)
                })
                .unwrap_or(false);
            if !other {
                ids.push(self.load_file(file)?);
            }
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As for rig packs: every key written out, also those left out at
    /// their default, is read back as the same pack.
    #[test]
    fn a_pack_written_in_full_is_read_back_as_the_same_pack() {
        let lib = VenueLibrary::builtin();
        let mut optional = 0;
        for id in lib.ids() {
            let pack = lib.get(id).unwrap();
            let full = crate::strict::full_value(pack).unwrap();
            let short = serde_json::to_value(pack).unwrap();
            let count = |v: &serde_json::Value| v.to_string().matches("\":").count();
            optional += count(&full) - count(&short);
            let back =
                VenuePack::from_json(&full.to_string()).unwrap_or_else(|e| panic!("{id}: {}", e.0));
            assert_eq!(&back, pack, "{id}");
        }
        assert!(optional > 30, "{optional}");
    }

    /// A venue pack may carry a rig with the parts new in 0.4.
    #[test]
    fn a_venue_pack_with_a_fitted_rig_is_read_back() {
        let lib = VenueLibrary::builtin();
        for rig in ["arena-270", "festival", "frontal-5"] {
            let mut scene = lib.scene("stadium").unwrap();
            crate::RigLibrary::builtin()
                .get(rig)
                .unwrap()
                .apply(&mut scene)
                .unwrap();
            let pack = VenuePack::from_scene("stadium_2", "Stadium with another PA", &scene);
            for json in [
                pack.to_json(),
                crate::strict::full_value(&pack).unwrap().to_string(),
            ] {
                let back = VenuePack::from_json(&json).unwrap_or_else(|e| panic!("{rig}: {}", e.0));
                assert_eq!(back.rig, scene.rig, "{rig}");
            }
        }
    }
}
