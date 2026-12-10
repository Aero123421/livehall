//! Venue geometry: a rectangular hall that can be cut by additional planes
//! into any convex polyhedron — raked seating, bowl-shaped stands, sloped or
//! faceted roofs. The six box surfaces can carry rectangular material regions
//! (audience area on the floor, a stage roof under an open sky, …); every cut
//! plane has its own material.
//!
//! A floor that kinks upwards (flat floor, then a rake) is convex as seen from
//! the room, so stands of an arena are exactly representable. Balconies and
//! other overhangs are not (they are not convex).

use crate::error::{ensure, SceneError};
use crate::material::Material;
use crate::math::Vec3;
use serde::{Deserialize, Serialize};

/// A material given either by library name or explicitly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MaterialSpec {
    Named(String),
    /// People on a surface, with what is left when they are gone (see
    /// `Venue::occupancy`): `empty` is another material, or the name
    /// `"bare"` for the surface underneath.
    Occupied {
        absorption: [f64; 8],
        scattering: [f64; 8],
        empty: Box<MaterialSpec>,
    },
    Custom(Material),
}

impl MaterialSpec {
    pub fn named(n: &str) -> Self {
        MaterialSpec::Named(n.to_string())
    }

    /// As [`MaterialSpec::resolve`] in a venue filled to `occupancy`: a
    /// material that stands for people (some library materials, and
    /// [`MaterialSpec::Occupied`]) is mixed with what is left when they
    /// are gone (`bare`: the surface underneath).
    pub fn resolve_occupied(
        &self,
        occupancy: f64,
        bare: Option<&Material>,
    ) -> Result<Material, SceneError> {
        let full = self.resolve()?;
        if occupancy >= 1.0 {
            return Ok(full);
        }
        let floor = || match bare {
            Some(m) => *m,
            None => Material::named("concrete_painted").expect("library material"),
        };
        let empty = match self {
            MaterialSpec::Custom(_) => return Ok(full),
            MaterialSpec::Occupied { empty, .. } => match empty.as_ref() {
                MaterialSpec::Named(n) if n == "bare" => floor(),
                other => other.resolve()?,
            },
            MaterialSpec::Named(name) => match crate::material::emptied(name) {
                None => return Ok(full),
                Some(crate::material::Emptied::Material(n)) => {
                    Material::named(n).expect("library material")
                }
                Some(crate::material::Emptied::Bare) => floor(),
            },
        };
        Ok(full.occupied(&empty, occupancy))
    }

    pub fn resolve(&self) -> Result<Material, SceneError> {
        match self {
            MaterialSpec::Named(n) => {
                Material::named(n).ok_or_else(|| SceneError::new(format!("unknown material '{n}'")))
            }
            MaterialSpec::Custom(m) => {
                ensure!(
                    m.is_valid(),
                    "custom material coefficients must be in [0, 1]"
                );
                Ok(*m)
            }
            MaterialSpec::Occupied {
                absorption,
                scattering,
                empty,
            } => {
                let m = Material::new(*absorption, *scattering);
                ensure!(
                    m.is_valid(),
                    "custom material coefficients must be in [0, 1]"
                );
                // The empty counterpart has to exist too (one level deep).
                match empty.as_ref() {
                    MaterialSpec::Named(n) if n == "bare" => {}
                    MaterialSpec::Occupied { .. } => {
                        return Err(SceneError::new(
                            "the empty counterpart of a material cannot have one of its own",
                        ))
                    }
                    other => {
                        other.resolve()?;
                    }
                }
                Ok(m)
            }
        }
    }
}

/// Rectangle on a surface in the surface's own coordinates `(u, v)`:
/// side walls use `(y, z)`, stage/rear walls `(x, z)`, floor/ceiling `(x, y)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub u: [f64; 2],
    pub v: [f64; 2],
    pub material: MaterialSpec,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceSpec {
    pub material: MaterialSpec,
    #[serde(default, skip_serializing_if = "crate::strict::empty_vec")]
    pub regions: Vec<Region>,
}

impl SurfaceSpec {
    pub fn plain(name: &str) -> Self {
        SurfaceSpec {
            material: MaterialSpec::named(name),
            regions: Vec::new(),
        }
    }

    pub fn with_region(mut self, u: [f64; 2], v: [f64; 2], name: &str) -> Self {
        self.regions.push(Region {
            u,
            v,
            material: MaterialSpec::named(name),
        });
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Surfaces {
    pub floor: SurfaceSpec,
    pub ceiling: SurfaceSpec,
    /// Wall behind the stage (`y = 0`).
    pub stage_wall: SurfaceSpec,
    /// Rear wall of the room (`y = depth`).
    pub rear_wall: SurfaceSpec,
    /// Side wall on the audience's left (`x = -width/2`).
    pub house_left: SurfaceSpec,
    /// Side wall on the audience's right (`x = +width/2`).
    pub house_right: SurfaceSpec,
}

/// An additional boundary plane cutting the box: the room is the part of the
/// box on the side the normal points to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CutSpec {
    #[serde(default, skip_serializing_if = "crate::strict::empty_str")]
    pub name: String,
    /// Any point on the plane.
    pub point: Vec3,
    /// Normal pointing into the room (any length).
    pub normal: Vec3,
    pub material: MaterialSpec,
}

impl CutSpec {
    pub fn new(name: &str, point: Vec3, normal: Vec3, material: &str) -> Self {
        CutSpec {
            name: name.to_string(),
            point,
            normal,
            material: MaterialSpec::named(material),
        }
    }
}

/// Where the floor audience is (used for line-array aiming and named seats).
/// Raked seating defined by cut planes counts as audience automatically.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudienceArea {
    /// Front and back edge of the floor audience, metres from the stage wall.
    pub y: [f64; 2],
    /// Half of the floor audience width.
    pub half_width: f64,
    /// Ear height above the floor or the rake (standing ≈ 1.6 m).
    pub ear_height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Venue {
    pub name: String,
    pub width: f64,
    pub depth: f64,
    pub height: f64,
    /// Depth of the stage measured from the stage wall (`y = 0`).
    pub stage_depth: f64,
    pub audience: AudienceArea,
    /// Front-of-house mix position (system tuning and level calibration point).
    pub foh: Vec3,
    pub surfaces: Surfaces,
    /// Equivalent scattering of everything the model leaves out (lighting
    /// trusses, balcony fronts, columns, the crowd's heads and shoulders):
    /// every surface's scattering becomes `s + diffusion·(1 − s)`. 0 = an
    /// empty room with perfectly flat surfaces.
    #[serde(default = "default_diffusion")]
    pub diffusion: f64,
    /// Planes that cut the box into a convex polyhedron (at most 16).
    #[serde(default, skip_serializing_if = "crate::strict::empty_vec")]
    pub cuts: Vec<CutSpec>,
    /// Share of the audience that is there, 0 (the empty venue, as at a
    /// sound check and as room acoustics are measured) … 1 (full, the
    /// default). It applies to the library materials that stand for people:
    /// a standing audience leaves the bare floor, a seated one its seats.
    #[serde(default = "full_house", skip_serializing_if = "crate::strict::one")]
    pub occupancy: f64,
}

fn full_house() -> f64 {
    1.0
}

pub fn default_diffusion() -> f64 {
    0.5
}

/// One of the six planes of the box. Index = `2·axis + (max side ? 1 : 0)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Surface {
    HouseLeft = 0,
    HouseRight = 1,
    StageWall = 2,
    RearWall = 3,
    Floor = 4,
    Ceiling = 5,
}

pub const SURFACES: [Surface; 6] = [
    Surface::HouseLeft,
    Surface::HouseRight,
    Surface::StageWall,
    Surface::RearWall,
    Surface::Floor,
    Surface::Ceiling,
];

impl Surface {
    #[inline]
    pub fn from_axis(axis: usize, max_side: bool) -> Surface {
        SURFACES[2 * axis + max_side as usize]
    }

    #[inline]
    pub fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub fn axis(self) -> usize {
        self as usize / 2
    }

    #[inline]
    pub fn is_max(self) -> bool {
        self as usize % 2 == 1
    }

    /// Unit normal pointing into the room.
    pub fn inward_normal(self) -> Vec3 {
        let mut n = Vec3::ZERO;
        n.set(self.axis(), if self.is_max() { -1.0 } else { 1.0 });
        n
    }

    /// The two in-plane axes `(u, v)`.
    #[inline]
    pub fn uv_axes(self) -> (usize, usize) {
        match self.axis() {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Surface::HouseLeft => "house left wall",
            Surface::HouseRight => "house right wall",
            Surface::StageWall => "stage wall",
            Surface::RearWall => "rear wall",
            Surface::Floor => "floor",
            Surface::Ceiling => "ceiling",
        }
    }
}

/// A boundary face of the room: a box surface or a cut plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Box(Surface),
    Cut(u8),
}

/// Maximum number of cut planes.
pub const MAX_CUTS: usize = 16;

#[derive(Clone, Debug)]
struct ResolvedRegion {
    u: [f64; 2],
    v: [f64; 2],
    mat: usize,
}

/// A resolved cut plane: the room satisfies `n·p ≥ d`.
#[derive(Clone, Debug)]
pub struct Cut {
    pub n: Vec3,
    pub d: f64,
    pub mat: usize,
    pub name: String,
}

/// A bounding plane `(face, inward unit normal n, offset d)`; inside is `n·p ≥ d`.
pub type Plane = (Face, Vec3, f64);

/// Resolved room used by the propagation algorithms.
#[derive(Clone, Debug)]
pub struct Room {
    pub min: Vec3,
    pub max: Vec3,
    /// Distinct materials referenced by the surfaces.
    pub materials: Vec<Material>,
    default_mat: [usize; 6],
    regions: [Vec<ResolvedRegion>; 6],
    pub cuts: Vec<Cut>,
    polygons: Vec<(Face, Vec<Vec3>)>,
    volume: f64,
    area: f64,
}

fn clip(poly: &[Vec3], n: Vec3, d: f64) -> Vec<Vec3> {
    let mut out = Vec::with_capacity(poly.len() + 2);
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let da = a.dot(n) - d;
        let db = b.dot(n) - d;
        if da >= 0.0 {
            out.push(a);
        }
        if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
            out.push(a + (b - a) * (da / (da - db)));
        }
    }
    out
}

fn polygon_area(p: &[Vec3]) -> f64 {
    let mut acc = Vec3::ZERO;
    for i in 1..p.len().saturating_sub(1) {
        acc += (p[i] - p[0]).cross(p[i + 1] - p[0]);
    }
    0.5 * acc.norm()
}

/// Orthonormal tangent basis of a plane with unit normal `n`.
#[inline]
pub fn tangent_basis(n: Vec3) -> (Vec3, Vec3) {
    let h = if n.x.abs() < 0.9 {
        Vec3::new(1.0, 0.0, 0.0)
    } else {
        Vec3::new(0.0, 1.0, 0.0)
    };
    let t1 = n.cross(h).normalized();
    (t1, n.cross(t1))
}

impl Room {
    pub fn from_venue(v: &Venue) -> Result<Room, SceneError> {
        for (name, x) in [("width", v.width), ("depth", v.depth), ("height", v.height)] {
            ensure!(
                x.is_finite() && (2.0..=2000.0).contains(&x),
                "venue {name} must be within 2…2000 m"
            );
        }
        ensure!(
            v.stage_depth.is_finite() && v.stage_depth >= 0.0 && v.stage_depth < v.depth,
            "stage_depth must be within the room"
        );
        ensure!(
            v.diffusion.is_finite() && (0.0..=1.0).contains(&v.diffusion),
            "diffusion must be within 0…1"
        );
        ensure!(v.cuts.len() <= MAX_CUTS, "at most {MAX_CUTS} cut planes");
        ensure!(
            v.occupancy.is_finite() && (0.0..=1.0).contains(&v.occupancy),
            "occupancy must be within 0…1"
        );
        let occupancy = v.occupancy;
        let min = Vec3::new(-v.width / 2.0, 0.0, 0.0);
        let max = Vec3::new(v.width / 2.0, v.depth, v.height);
        let mut materials: Vec<Material> = Vec::new();
        let diffusion = v.diffusion;
        let mut intern = |mut m: Material| -> usize {
            if !m.is_open() {
                for s in m.scattering.iter_mut() {
                    *s += diffusion * (1.0 - *s);
                }
            }
            if let Some(i) = materials.iter().position(|x| *x == m) {
                i
            } else {
                materials.push(m);
                materials.len() - 1
            }
        };
        let specs = [
            &v.surfaces.house_left,
            &v.surfaces.house_right,
            &v.surfaces.stage_wall,
            &v.surfaces.rear_wall,
            &v.surfaces.floor,
            &v.surfaces.ceiling,
        ];
        let mut default_mat = [0usize; 6];
        let mut regions: [Vec<ResolvedRegion>; 6] = Default::default();
        for (i, spec) in specs.iter().enumerate() {
            let base = spec.material.resolve_occupied(occupancy, None)?;
            default_mat[i] = intern(base);
            for r in &spec.regions {
                ensure!(
                    r.u.iter().chain(r.v.iter()).all(|x| x.is_finite())
                        && r.u[0] < r.u[1]
                        && r.v[0] < r.v[1],
                    "region on {} must have increasing finite bounds",
                    SURFACES[i].label()
                );
                regions[i].push(ResolvedRegion {
                    u: r.u,
                    v: r.v,
                    mat: intern(r.material.resolve_occupied(occupancy, Some(&base))?),
                });
            }
        }
        let mut cuts = Vec::with_capacity(v.cuts.len());
        for (i, c) in v.cuts.iter().enumerate() {
            ensure!(
                c.point.is_finite() && c.normal.is_finite() && c.normal.norm() > 1e-9,
                "cut plane {i} needs a finite point and a non-zero normal"
            );
            let n = c.normal.normalized();
            cuts.push(Cut {
                n,
                d: n.dot(c.point),
                mat: intern(c.material.resolve_occupied(occupancy, None)?),
                name: c.name.clone(),
            });
        }
        let mut room = Room {
            min,
            max,
            materials,
            default_mat,
            regions,
            cuts,
            polygons: Vec::new(),
            volume: 0.0,
            area: 0.0,
        };
        room.build_polygons();
        ensure!(
            room.volume > 1.0 && room.polygons.len() >= 4,
            "the cut planes leave no room volume"
        );
        Ok(room)
    }

    /// True if the room is a plain box (no cut planes).
    pub fn is_box(&self) -> bool {
        self.cuts.is_empty()
    }

    /// True if any surface is fully absorbing (open air).
    pub fn has_open(&self) -> bool {
        self.materials.iter().any(|m| m.is_open())
    }

    /// All bounding planes: the six box planes, then the cuts.
    pub fn planes(&self) -> Vec<Plane> {
        let mut v = Vec::with_capacity(6 + self.cuts.len());
        for s in SURFACES {
            let n = s.inward_normal();
            let a = s.axis();
            let wall = if s.is_max() {
                self.max.get(a)
            } else {
                self.min.get(a)
            };
            v.push((Face::Box(s), n, n.get(a) * wall));
        }
        for (i, c) in self.cuts.iter().enumerate() {
            v.push((Face::Cut(i as u8), c.n, c.d));
        }
        v
    }

    fn build_polygons(&mut self) {
        let planes = self.planes();
        let centre = (self.min + self.max) * 0.5;
        let r = 4.0 * (self.max - self.min).norm();
        let mut polys = Vec::new();
        for (i, &(face, n, d)) in planes.iter().enumerate() {
            let c = centre - n * (centre.dot(n) - d);
            let (t1, t2) = tangent_basis(n);
            let mut poly = vec![
                c + t1 * r + t2 * r,
                c - t1 * r + t2 * r,
                c - t1 * r - t2 * r,
                c + t1 * r - t2 * r,
            ];
            for (j, &(_, nj, dj)) in planes.iter().enumerate() {
                if j != i {
                    poly = clip(&poly, nj, dj);
                    if poly.len() < 3 {
                        break;
                    }
                }
            }
            if poly.len() >= 3 && polygon_area(&poly) > 1e-9 {
                polys.push((face, poly));
            }
        }
        let mut sum = Vec3::ZERO;
        let mut count = 0.0;
        for (_, p) in &polys {
            for v in p {
                sum += *v;
                count += 1.0;
            }
        }
        let inside = if count > 0.0 { sum / count } else { centre };
        let mut area = 0.0;
        let mut volume = 0.0;
        for (face, p) in &polys {
            let a = polygon_area(p);
            let (n, d) = self.plane_of(*face);
            area += a;
            volume += a * (inside.dot(n) - d) / 3.0;
        }
        self.polygons = polys;
        self.area = area;
        self.volume = volume;
    }

    fn plane_of(&self, f: Face) -> (Vec3, f64) {
        match f {
            Face::Box(s) => {
                let n = s.inward_normal();
                let a = s.axis();
                let wall = if s.is_max() {
                    self.max.get(a)
                } else {
                    self.min.get(a)
                };
                (n, n.get(a) * wall)
            }
            Face::Cut(i) => {
                let c = &self.cuts[i as usize];
                (c.n, c.d)
            }
        }
    }

    /// The boundary polygons of the room.
    pub fn polygons(&self) -> &[(Face, Vec<Vec3>)] {
        &self.polygons
    }

    /// Size of the bounding box.
    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    pub fn surface_area(&self) -> f64 {
        self.area
    }

    /// True if `p` lies inside the room with at least `margin` metres clearance.
    pub fn contains(&self, p: Vec3, margin: f64) -> bool {
        p.is_finite()
            && (0..3).all(|a| {
                p.get(a) >= self.min.get(a) + margin && p.get(a) <= self.max.get(a) - margin
            })
            && self.cuts.iter().all(|c| p.dot(c.n) - c.d >= margin)
    }

    /// First boundary hit of the ray `p + t·dir` from inside the room.
    #[inline]
    pub fn hit(&self, p: Vec3, dir: Vec3) -> (f64, Face) {
        let mut best = f64::INFINITY;
        let mut face = Face::Box(Surface::Floor);
        for a in 0..3 {
            let da = dir.get(a);
            if da > 1e-12 {
                let t = (self.max.get(a) - p.get(a)) / da;
                if t < best {
                    best = t;
                    face = Face::Box(Surface::from_axis(a, true));
                }
            } else if da < -1e-12 {
                let t = (self.min.get(a) - p.get(a)) / da;
                if t < best {
                    best = t;
                    face = Face::Box(Surface::from_axis(a, false));
                }
            }
        }
        for (i, c) in self.cuts.iter().enumerate() {
            let dn = dir.dot(c.n);
            if dn < -1e-12 {
                let t = (c.d - p.dot(c.n)) / dn;
                if t < best {
                    best = t;
                    face = Face::Cut(i as u8);
                }
            }
        }
        (best.max(0.0), face)
    }

    /// Unit normal of a face, pointing into the room.
    #[inline]
    pub fn normal(&self, f: Face) -> Vec3 {
        match f {
            Face::Box(s) => s.inward_normal(),
            Face::Cut(i) => self.cuts[i as usize].n,
        }
    }

    /// Project `p` exactly onto the plane of face `f`.
    #[inline]
    pub fn snap(&self, f: Face, mut p: Vec3) -> Vec3 {
        match f {
            Face::Box(s) => {
                let a = s.axis();
                p.set(
                    a,
                    if s.is_max() {
                        self.max.get(a)
                    } else {
                        self.min.get(a)
                    },
                );
                p
            }
            Face::Cut(i) => {
                let c = &self.cuts[i as usize];
                p - c.n * (p.dot(c.n) - c.d)
            }
        }
    }

    /// Material index at point `p` on box surface `s` (last matching region wins).
    #[inline]
    pub fn material_at(&self, s: Surface, p: Vec3) -> usize {
        let i = s.index();
        let (ua, va) = s.uv_axes();
        let (u, v) = (p.get(ua), p.get(va));
        let mut m = self.default_mat[i];
        for r in &self.regions[i] {
            if u >= r.u[0] && u <= r.u[1] && v >= r.v[0] && v <= r.v[1] {
                m = r.mat;
            }
        }
        m
    }

    /// Material index at point `p` on face `f`.
    #[inline]
    pub fn material_on(&self, f: Face, p: Vec3) -> usize {
        match f {
            Face::Box(s) => self.material_at(s, p),
            Face::Cut(i) => self.cuts[i as usize].mat,
        }
    }

    /// Height of the floor (or the rake) below the plan position `(x, y)`.
    pub fn floor_height(&self, x: f64, y: f64) -> f64 {
        let mut z = self.min.z;
        for c in &self.cuts {
            if c.n.z > 0.05 {
                z = z.max((c.d - c.n.x * x - c.n.y * y) / c.n.z);
            }
        }
        z
    }

    /// Height of the ceiling (or a roof facet) above `(x, y)`.
    pub fn ceiling_height(&self, x: f64, y: f64) -> f64 {
        let mut z = self.max.z;
        for c in &self.cuts {
            if c.n.z < -0.05 {
                z = z.min((c.d - c.n.x * x - c.n.y * y) / c.n.z);
            }
        }
        z
    }

    /// Eyring reverberation time (with air absorption) at frequency `f`, s.
    pub fn eyring_time(&self, atm: &crate::air::Atmosphere, f: f64) -> f64 {
        let a = self.mean_absorption(f).min(0.999);
        let (s, v) = (self.surface_area(), self.volume());
        let m = atm.energy_attenuation_per_m(f);
        24.0 * 10f64.ln() * v / (atm.speed_of_sound() * (-s * (1.0 - a).ln() + 4.0 * m * v))
    }

    /// Area-weighted mean absorption at frequency `f` (for statistics only).
    pub fn mean_absorption(&self, f: f64) -> f64 {
        let alphas: Vec<f64> = self.materials.iter().map(|m| m.alpha(f)).collect();
        let mut sum = 0.0;
        let mut area = 0.0;
        const N: usize = 96;
        for (face, poly) in &self.polygons {
            for i in 1..poly.len() - 1 {
                let (a, b, c) = (poly[0], poly[i], poly[i + 1]);
                let ta = 0.5 * (b - a).cross(c - a).norm();
                if ta <= 0.0 {
                    continue;
                }
                let mut acc = 0.0;
                for k in 0..N {
                    // Halton (2, 3) points mapped uniformly onto the triangle.
                    let (mut u, mut fr, mut kk) = (0.0, 0.5, k + 1);
                    while kk > 0 {
                        u += fr * (kk & 1) as f64;
                        kk >>= 1;
                        fr *= 0.5;
                    }
                    let (mut w, mut fr, mut kk) = (0.0, 1.0 / 3.0, k + 1);
                    while kk > 0 {
                        w += fr * (kk % 3) as f64;
                        kk /= 3;
                        fr /= 3.0;
                    }
                    let su = u.sqrt();
                    let p = a * (1.0 - su) + b * (su * (1.0 - w)) + c * (su * w);
                    acc += alphas[self.material_on(*face, p)];
                }
                sum += ta * acc / N as f64;
                area += ta;
            }
        }
        if area > 0.0 {
            sum / area
        } else {
            0.0
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn box_venue(w: f64, d: f64, h: f64, material: &str) -> Venue {
        let s = SurfaceSpec::plain(material);
        Venue {
            name: "box".into(),
            width: w,
            depth: d,
            height: h,
            stage_depth: 1.0,
            audience: AudienceArea {
                y: [2.0, d - 1.0],
                half_width: w / 2.0 - 1.0,
                ear_height: 1.6,
            },
            foh: Vec3::new(0.0, d / 2.0, 1.6),
            diffusion: 0.0,
            occupancy: 1.0,
            cuts: Vec::new(),
            surfaces: Surfaces {
                floor: s.clone(),
                ceiling: s.clone(),
                stage_wall: s.clone(),
                rear_wall: s.clone(),
                house_left: s.clone(),
                house_right: s,
            },
        }
    }

    fn venue() -> Venue {
        let mut v = box_venue(20.0, 30.0, 10.0, "concrete_painted");
        v.stage_depth = 5.0;
        v.foh = Vec3::new(0.0, 20.0, 1.6);
        v.surfaces.floor = SurfaceSpec::plain("wood_stage").with_region(
            [-10.0, 10.0],
            [6.0, 30.0],
            "audience_standing",
        );
        v.surfaces.stage_wall = SurfaceSpec::plain("drape_velour");
        v
    }

    #[test]
    fn regions_and_normals() {
        let r = Room::from_venue(&venue()).unwrap();
        let stage = r.material_at(Surface::Floor, Vec3::new(0.0, 2.0, 0.0));
        let aud = r.material_at(Surface::Floor, Vec3::new(0.0, 12.0, 0.0));
        assert_ne!(stage, aud);
        assert_eq!(
            r.materials[aud],
            Material::named("audience_standing").unwrap()
        );
        let mut v = venue();
        v.diffusion = 0.5;
        let r2 = Room::from_venue(&v).unwrap();
        let aud2 = r2.material_at(Surface::Floor, Vec3::new(0.0, 12.0, 0.0));
        let base = Material::named("audience_standing").unwrap();
        assert!(
            (r2.materials[aud2].scattering[3]
                - (base.scattering[3] + 0.5 * (1.0 - base.scattering[3])))
                .abs()
                < 1e-12
        );
        assert_eq!(Surface::Ceiling.inward_normal(), Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(Surface::from_axis(1, true), Surface::RearWall);
        assert!((r.volume() - 6000.0).abs() < 1e-6);
        assert!((r.surface_area() - 2200.0).abs() < 1e-6);
        assert!(r.contains(Vec3::new(0.0, 10.0, 1.6), 0.5));
        assert!(!r.contains(Vec3::new(11.0, 10.0, 1.6), 0.0));
        assert!(r.is_box() && !r.has_open());
    }

    #[test]
    fn rejects_bad_venues() {
        let mut v = venue();
        v.width = f64::NAN;
        assert!(Room::from_venue(&v).is_err());
        let mut v = venue();
        v.surfaces.floor.material = MaterialSpec::named("unobtainium");
        assert!(Room::from_venue(&v).is_err());
        let mut v = venue();
        // A cut that removes the whole room.
        v.cuts.push(CutSpec::new(
            "nothing",
            Vec3::new(0.0, 0.0, 50.0),
            Vec3::new(0.0, 0.0, 1.0),
            "concrete_painted",
        ));
        assert!(Room::from_venue(&v).is_err());
    }

    #[test]
    fn raked_room_volume_area_and_heights() {
        // 20 x 30 x 10 box with a rake rising from y = 20 (z = 0) to the rear
        // wall (z = 5): the removed prism has volume 20·(10·5/2) = 500.
        let mut v = venue();
        v.cuts.push(CutSpec::new(
            "rear rake",
            Vec3::new(0.0, 20.0, 0.0),
            Vec3::new(0.0, -5.0, 10.0),
            "audience_seated",
        ));
        let r = Room::from_venue(&v).unwrap();
        assert!((r.volume() - 5500.0).abs() < 1e-6, "{}", r.volume());
        // Area: floor 20·20, ceiling 600, stage wall 200, rear wall 20·5,
        // side walls 2·(300 − 25), rake 20·√125.
        let want = 400.0 + 600.0 + 200.0 + 100.0 + 550.0 + 20.0 * 125f64.sqrt();
        assert!((r.surface_area() - want).abs() < 1e-6);
        assert!((r.floor_height(0.0, 26.0) - 3.0).abs() < 1e-9);
        assert_eq!(r.floor_height(0.0, 10.0), 0.0);
        assert!(r.contains(Vec3::new(0.0, 26.0, 4.2), 0.3));
        assert!(!r.contains(Vec3::new(0.0, 26.0, 2.9), 0.0));
        // A ray travelling towards the rear hits the rake, not the wall.
        let (t, face) = r.hit(Vec3::new(0.0, 10.0, 1.0), Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(face, Face::Cut(0));
        assert!((t - 12.0).abs() < 1e-9);
        let n = r.normal(face);
        assert!(n.z > 0.0 && n.y < 0.0 && (n.norm() - 1.0).abs() < 1e-12);
        // Mean absorption lies between the hard walls and the rake material.
        let a = r.mean_absorption(1000.0);
        assert!(a > 0.05 && a < 0.6);
    }
}
