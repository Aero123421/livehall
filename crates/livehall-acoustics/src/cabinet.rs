//! Loudspeaker cabinet models and a catalogue of generic cabinet classes.
//!
//! A cabinet is described by a handful of acoustic parameters: how its
//! wavefront is shaped vertically (a flat line-array element, a
//! constant-curvature element or a point source with a horn), its horizontal
//! coverage (optionally asymmetric), how directional it is at low frequencies
//! and where its pass band ends. The catalogue holds typical values for the
//! classes of cabinets found in current touring and installation systems.
//! They are archetypes — no entry models a particular product.

use crate::error::{ensure, SceneError};
use serde::{Deserialize, Deserializer, Serialize};

/// How a cabinet radiates in the vertical plane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CabinetKind {
    /// Line-array element: a flat (isophasic) wavefront over the radiating
    /// height. Elements are splayed against each other to shape the coverage.
    #[default]
    Line,
    /// Constant-curvature element: the wavefront is an arc of `vertical_deg`.
    /// Cabinets hang at that fixed angle to each other and form one arc.
    Curved,
    /// Point source: a horn of `vertical_deg` nominal vertical coverage.
    Point,
}

/// Acoustic model of one loudspeaker cabinet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CabinetModel {
    /// Catalogue id this model was taken from (empty for a custom model).
    #[serde(skip_serializing_if = "crate::strict::empty_str")]
    pub name: String,
    pub kind: CabinetKind,
    /// Height of one cabinet (m).
    pub height: f64,
    /// Fraction of the height that radiates a flat wavefront (WST "fill
    /// factor"; line and constant-curvature elements).
    pub fill: f64,
    /// Horizontal coverage (−6 dB full angle) of the waveguide, degrees.
    pub coverage_deg: f64,
    /// Asymmetric horizontal coverage: the −6 dB point lies at
    /// `coverage/2 + asymmetry` on the side facing away from the centre line
    /// of the venue and at `coverage/2 − asymmetry` on the side facing it.
    pub asymmetry_deg: f64,
    /// Nominal vertical coverage, degrees: the arc of a constant-curvature
    /// element or the horn of a point source (unused for line elements).
    pub vertical_deg: f64,
    /// Frequency above which the horizontal coverage is constant, Hz.
    pub cd_freq: f64,
    /// Low-frequency directivity `(1 − a) + a·cos φ`: 0 = omnidirectional,
    /// 0.25 = the mild front bias of a conventional cabinet, 0.5 = cardioid
    /// (cabinets with rear- or side-firing drivers).
    pub lf_cardioid: f64,
    /// Lower corner frequency of the cabinet (fourth order), Hz; 0 = not
    /// modelled (the system crossover alone limits the low end).
    pub lf_corner_hz: f64,
    /// Upper corner frequency of the HF section, Hz.
    pub hf_corner_hz: f64,
    /// Largest angle to the cabinet above that the rigging allows, degrees.
    pub max_splay_deg: f64,
}

impl Default for CabinetModel {
    fn default() -> Self {
        CabinetModel {
            name: String::new(),
            kind: CabinetKind::Line,
            height: 0.35,
            fill: 0.85,
            coverage_deg: 100.0,
            asymmetry_deg: 0.0,
            vertical_deg: 0.0,
            cd_freq: 800.0,
            lf_cardioid: 0.25,
            lf_corner_hz: 0.0,
            hf_corner_hz: 18000.0,
            max_splay_deg: 20.0,
        }
    }
}

/// One catalogue entry.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CatalogueEntry {
    pub id: &'static str,
    pub description: &'static str,
    pub model: CabinetModel,
}

#[allow(clippy::too_many_arguments)]
fn entry(
    id: &'static str,
    description: &'static str,
    kind: CabinetKind,
    height: f64,
    fill: f64,
    coverage_deg: f64,
    asymmetry_deg: f64,
    vertical_deg: f64,
    cd_freq: f64,
    lf_cardioid: f64,
    lf_corner_hz: f64,
    hf_corner_hz: f64,
    max_splay_deg: f64,
) -> CatalogueEntry {
    CatalogueEntry {
        id,
        description,
        model: CabinetModel {
            name: id.to_string(),
            kind,
            height,
            fill,
            coverage_deg,
            asymmetry_deg,
            vertical_deg,
            cd_freq,
            lf_cardioid,
            lf_corner_hz,
            hf_corner_hz,
            max_splay_deg,
        },
    }
}

/// The built-in cabinet classes.
pub fn catalogue() -> Vec<CatalogueEntry> {
    use CabinetKind::{Curved, Line, Point};
    vec![
        entry(
            "large-line",
            "Large-format line-array element (2 x 15 in class, three-way), 90° horizontal, for long throws",
            Line, 0.44, 0.90, 90.0, 0.0, 0.0, 500.0, 0.25, 40.0, 18000.0, 5.0,
        ),
        entry(
            "large-line-cardioid",
            "Large-format element with cardioid low-frequency radiation (rear/side drivers), 80° horizontal",
            Line, 0.44, 0.90, 80.0, 0.0, 0.0, 450.0, 0.5, 45.0, 18000.0, 7.0,
        ),
        entry(
            "large-line-wide",
            "Wide large-format element (120° horizontal) for the lower, near-field part of a hang",
            Line, 0.44, 0.90, 120.0, 0.0, 0.0, 500.0, 0.25, 40.0, 18000.0, 10.0,
        ),
        entry(
            "medium-line",
            "Medium-format line-array element (2 x 10 in class), 110° horizontal",
            Line, 0.34, 0.88, 110.0, 0.0, 0.0, 700.0, 0.25, 55.0, 19000.0, 10.0,
        ),
        entry(
            "medium-line-asym",
            "Medium-format element with asymmetric waveguide: 35° towards the centre, 55° outwards",
            Line, 0.34, 0.88, 90.0, 10.0, 0.0, 700.0, 0.25, 55.0, 19000.0, 10.0,
        ),
        entry(
            "compact-line",
            "Compact line-array element (2 x 6.5 in class), 110° horizontal, for theatres and small halls",
            Line, 0.24, 0.85, 110.0, 0.0, 0.0, 900.0, 0.25, 70.0, 19000.0, 12.0,
        ),
        entry(
            "curved-15",
            "Constant-curvature element, 100° x 15° (2 x 10 in class): two to six form an arc",
            Curved, 0.42, 0.90, 100.0, 0.0, 15.0, 700.0, 0.25, 60.0, 18000.0, 15.0,
        ),
        entry(
            "curved-20",
            "Compact constant-curvature element, 110° x 20° (2 x 8 in class)",
            Curved, 0.34, 0.90, 110.0, 0.0, 20.0, 900.0, 0.25, 70.0, 18500.0, 20.0,
        ),
        entry(
            "point-15",
            "15 in two-way point source, 60° x 40° horn: narrow, for longer throws from a stack or pole",
            Point, 0.70, 1.0, 60.0, 0.0, 40.0, 900.0, 0.2, 50.0, 18000.0, 20.0,
        ),
        entry(
            "point-12",
            "12 in two-way point source, 90° x 50° horn: the classic club and bar top",
            Point, 0.58, 1.0, 90.0, 0.0, 50.0, 1100.0, 0.15, 60.0, 18000.0, 20.0,
        ),
        entry(
            "fill-8",
            "8 in coaxial fill speaker, 100° conical: front fills and small delays",
            Point, 0.28, 1.0, 100.0, 0.0, 100.0, 1500.0, 0.1, 80.0, 19000.0, 20.0,
        ),
        entry(
            "column",
            "Element of a straight column array (3.5 in driver): hang 8 to 24 for a narrow vertical beam, 130° horizontal",
            Line, 0.105, 0.80, 130.0, 0.0, 0.0, 1500.0, 0.1, 140.0, 17000.0, 0.0,
        ),
    ]
}

/// A catalogue model by id.
pub fn named(id: &str) -> Option<CabinetModel> {
    catalogue()
        .into_iter()
        .find(|e| e.id == id)
        .map(|e| e.model)
}

impl CabinetModel {
    /// A catalogue model by id (see [`catalogue`]).
    pub fn named(id: &str) -> Option<CabinetModel> {
        named(id)
    }

    /// Radiating height of the flat (or curved) wavefront.
    pub fn radiating_height(&self) -> f64 {
        self.height * self.fill
    }

    /// Whether two models radiate alike: every acoustic parameter is the
    /// same (the name and the rigging limit are not acoustic).
    pub fn same_sound(&self, other: &CabinetModel) -> bool {
        let acoustic = |m: &CabinetModel| CabinetModel {
            name: String::new(),
            max_splay_deg: 0.0,
            ..m.clone()
        };
        acoustic(self) == acoustic(other)
    }

    /// Check the parameters; `what` names the system in error messages.
    pub fn validate(&self, what: &str) -> Result<(), SceneError> {
        ensure!(
            self.height.is_finite() && (0.1..=1.5).contains(&self.height),
            "{what}: cabinet height must be 0.1…1.5 m"
        );
        ensure!(
            self.fill.is_finite() && (0.1..=1.0).contains(&self.fill),
            "{what}: cabinet fill must be 0.1…1"
        );
        ensure!(
            self.coverage_deg.is_finite() && (30.0..=180.0).contains(&self.coverage_deg),
            "{what}: coverage must be 30…180°"
        );
        ensure!(
            self.asymmetry_deg.is_finite()
                && self.asymmetry_deg.abs() <= 40.0
                && self.coverage_deg / 2.0 - self.asymmetry_deg.abs() >= 15.0
                && self.coverage_deg / 2.0 + self.asymmetry_deg.abs() <= 90.0,
            "{what}: asymmetry must leave 15…90° on either side"
        );
        if self.kind != CabinetKind::Line {
            ensure!(
                self.vertical_deg.is_finite() && (5.0..=120.0).contains(&self.vertical_deg),
                "{what}: vertical coverage must be 5…120°"
            );
        }
        if self.kind == CabinetKind::Curved {
            ensure!(
                self.vertical_deg <= 30.0,
                "{what}: a constant-curvature element covers at most 30° vertically"
            );
        }
        ensure!(
            self.cd_freq.is_finite() && (100.0..=5000.0).contains(&self.cd_freq),
            "{what}: cd_freq must be 100…5000 Hz"
        );
        ensure!(
            self.lf_cardioid.is_finite() && (0.0..=0.5).contains(&self.lf_cardioid),
            "{what}: lf_cardioid must be 0…0.5"
        );
        ensure!(
            self.lf_corner_hz.is_finite() && (0.0..=400.0).contains(&self.lf_corner_hz),
            "{what}: lf_corner_hz must be 0…400 Hz"
        );
        ensure!(
            self.hf_corner_hz.is_finite() && self.hf_corner_hz > 2000.0,
            "{what}: hf_corner_hz must be > 2 kHz"
        );
        ensure!(
            self.max_splay_deg.is_finite() && (0.0..=20.0).contains(&self.max_splay_deg),
            "{what}: max_splay_deg must be 0…20°"
        );
        Ok(())
    }

    /// Magnitude of the cabinet's own band limits at `f` (fourth-order
    /// low corner, second-order high corner), 1 inside the pass band.
    pub fn band_magnitude(&self, f: f64) -> f64 {
        let hp = if self.lf_corner_hz > 0.0 {
            let x = (f / self.lf_corner_hz).powi(4);
            x / (1.0 + x * x).sqrt()
        } else {
            1.0
        };
        hp * self.hf_magnitude(f)
    }

    /// Magnitude of the second-order HF roll-off alone.
    pub fn hf_magnitude(&self, f: f64) -> f64 {
        1.0 / (1.0 + (f / self.hf_corner_hz).powi(4)).sqrt()
    }
}

/// Deserialise a cabinet given as a catalogue id (`"large-line"`), as a full
/// model, or as a catalogue id with overrides
/// (`{"name": "large-line", "coverage_deg": 70}`).
pub fn cabinet_or_name<'de, D: Deserializer<'de>>(d: D) -> Result<CabinetModel, D::Error> {
    use serde::de::Error;
    let value = serde_json::Value::deserialize(d)?;
    from_value(value).map_err(D::Error::custom)
}

/// Serialise a cabinet as its catalogue id if it is exactly that catalogue
/// model, and in full otherwise (for rig packs, which stay short that way).
pub fn cabinet_as_name<S: serde::Serializer>(
    cabinet: &CabinetModel,
    s: S,
) -> Result<S::Ok, S::Error> {
    match named(&cabinet.name) {
        Some(model) if model == *cabinet => s.serialize_str(&cabinet.name),
        _ => cabinet.serialize(s),
    }
}

fn from_value(value: serde_json::Value) -> Result<CabinetModel, String> {
    use serde_json::Value;
    let unknown = |n: &str| {
        let ids: Vec<&str> = catalogue().iter().map(|e| e.id).collect();
        format!("unknown cabinet '{n}' (catalogue: {})", ids.join(", "))
    };
    match value {
        Value::String(n) => named(&n).ok_or_else(|| unknown(&n)),
        Value::Object(map) => {
            // A misspelt key would silently keep its default.
            let known = serde_json::to_value(CabinetModel {
                name: "x".into(),
                ..CabinetModel::default()
            })
            .map_err(|e| e.to_string())?;
            let known = known.as_object().expect("a model is an object");
            if let Some(key) = map.keys().find(|k| !known.contains_key(*k)) {
                let keys: Vec<&str> = known.keys().map(String::as_str).collect();
                return Err(format!(
                    "cabinet: unknown key '{key}' (a cabinet has: {})",
                    keys.join(", ")
                ));
            }
            let base = match map.get("name").and_then(Value::as_str) {
                Some(n) if !n.is_empty() => match named(n) {
                    Some(m) => serde_json::to_value(m).map_err(|e| e.to_string())?,
                    // A custom model may carry any name of its own, but it
                    // has to say at least how tall and how wide it is: a
                    // name alone, or a name with a few overrides, is a
                    // misspelt catalogue id.
                    None if map.contains_key("height") && map.contains_key("coverage_deg") => {
                        Value::Object(Default::default())
                    }
                    None => {
                        return Err(format!(
                            "{}; a cabinet of your own needs at least height and coverage_deg",
                            unknown(n)
                        ))
                    }
                },
                _ => Value::Object(Default::default()),
            };
            let mut merged = match base {
                Value::Object(m) => m,
                _ => Default::default(),
            };
            for (k, v) in map {
                merged.insert(k, v);
            }
            serde_json::from_value::<CabinetModel>(Value::Object(merged))
                .map_err(|e| format!("cabinet: {e}"))
        }
        other => Err(format!(
            "a cabinet is a catalogue id or an object, not {other}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Holder {
        #[serde(deserialize_with = "cabinet_or_name")]
        cabinet: CabinetModel,
    }

    #[test]
    fn catalogue_entries_are_valid_and_unique() {
        let cat = catalogue();
        assert!(cat.len() >= 10);
        for (i, e) in cat.iter().enumerate() {
            e.model.validate(e.id).unwrap();
            assert_eq!(e.model.name, e.id);
            assert!(!e.description.is_empty());
            assert!(cat[..i].iter().all(|o| o.id != e.id), "duplicate {}", e.id);
        }
    }

    #[test]
    fn a_cabinet_is_given_by_name_by_model_or_by_name_with_overrides() {
        let h: Holder = serde_json::from_str(r#"{"cabinet": "medium-line"}"#).unwrap();
        assert_eq!(h.cabinet, named("medium-line").unwrap());

        let h: Holder =
            serde_json::from_str(r#"{"cabinet": {"name": "medium-line", "coverage_deg": 80}}"#)
                .unwrap();
        assert_eq!(h.cabinet.coverage_deg, 80.0);
        assert_eq!(h.cabinet.height, named("medium-line").unwrap().height);

        // A plain object keeps the defaults of earlier versions.
        let h: Holder = serde_json::from_str(r#"{"cabinet": {"height": 0.3}}"#).unwrap();
        assert_eq!(
            h.cabinet,
            CabinetModel {
                height: 0.3,
                ..CabinetModel::default()
            }
        );

        let e = serde_json::from_str::<Holder>(r#"{"cabinet": "no-such-box"}"#)
            .err()
            .unwrap()
            .to_string();
        assert!(
            e.contains("unknown cabinet") && e.contains("large-line"),
            "{e}"
        );
        assert!(serde_json::from_str::<Holder>(r#"{"cabinet": 3}"#).is_err());
        assert!(serde_json::from_str::<Holder>(r#"{"cabinet": {"height": "tall"}}"#).is_err());
    }

    #[test]
    fn a_misspelt_key_or_name_is_not_a_default_cabinet() {
        let err = |json: &str| {
            serde_json::from_str::<Holder>(json)
                .err()
                .unwrap_or_else(|| panic!("accepted: {json}"))
                .to_string()
        };
        // 0.4.0 read these three as "medium-line", unchanged, and as the
        // default line element under the name "medum-line".
        let e = err(r#"{"cabinet": {"name": "medium-line", "coverge_deg": 60}}"#);
        assert!(
            e.contains("unknown key 'coverge_deg'") && e.contains("coverage_deg"),
            "{e}"
        );
        let e = err(r#"{"cabinet": {"height": 0.3, "colour": "black"}}"#);
        assert!(e.contains("unknown key 'colour'"), "{e}");
        let e = err(r#"{"cabinet": {"name": "medum-line"}}"#);
        assert!(
            e.contains("unknown cabinet 'medum-line'") && e.contains("medium-line"),
            "{e}"
        );
        assert!(e.contains("needs at least height and coverage_deg"), "{e}");
        // A cabinet of one's own: any name, with its size and coverage.
        let h: Holder = serde_json::from_str(
            r#"{"cabinet": {"name": "my-box", "height": 0.5, "coverage_deg": 75, "kind": "point",
                "vertical_deg": 50}}"#,
        )
        .unwrap();
        assert_eq!(h.cabinet.name, "my-box");
        assert_eq!(h.cabinet.kind, CabinetKind::Point);
        // What 0.3.0 wrote (no name, five fields) is read as before.
        let h: Holder = serde_json::from_str(
            r#"{"cabinet": {"height": 0.35, "fill": 0.85, "coverage_deg": 100.0,
                "cd_freq": 800.0, "hf_corner_hz": 18000.0}}"#,
        )
        .unwrap();
        assert_eq!(h.cabinet, CabinetModel::default());
    }

    #[test]
    fn the_same_sound_is_a_matter_of_the_acoustic_parameters() {
        let a = named("medium-line").unwrap();
        let mut b = a.clone();
        b.name = "rental".into();
        b.max_splay_deg = 7.0;
        assert!(a.same_sound(&b) && a != b);
        b.coverage_deg = 90.0;
        assert!(!a.same_sound(&b));
        assert!(!a.same_sound(&named("medium-line-asym").unwrap()));
    }

    #[test]
    fn a_model_survives_a_json_round_trip() {
        for e in catalogue() {
            let json = serde_json::to_string(&e.model).unwrap();
            let back = from_value(serde_json::from_str(&json).unwrap()).unwrap();
            assert_eq!(back, e.model);
        }
    }

    #[test]
    fn band_magnitude_is_flat_in_the_pass_band() {
        let m = named("compact-line").unwrap();
        assert!((m.band_magnitude(1000.0) - 1.0).abs() < 1e-3);
        // −3 dB at the low corner, 24 dB per octave below it.
        let at = 20.0 * m.band_magnitude(m.lf_corner_hz).log10();
        assert!((at + 3.01).abs() < 0.05, "{at}");
        let below = 20.0 * m.band_magnitude(m.lf_corner_hz / 4.0).log10();
        assert!((below + 48.2).abs() < 0.5, "{below}");
        assert_eq!(CabinetModel::default().band_magnitude(20.0), {
            CabinetModel::default().hf_magnitude(20.0)
        });
    }
}
