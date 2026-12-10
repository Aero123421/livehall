//! Image-source method.
//!
//! * Rectangular rooms use the lattice of Allen & Berkley (1979): all images
//!   up to any order at negligible cost.
//! * Rooms with cut planes (convex polyhedra) use the general method of
//!   Borish (1984): images are mirrored recursively across the bounding
//!   planes; a path is valid if every reflection point lies inside its face.
//!   In a convex room no occlusion test is needed.
//!
//! In both cases every reflection point is reconstructed exactly, so the
//! material found *at that point* (audience area on the floor, a stage roof
//! under an open sky, …) is applied to the path.

use crate::geometry::{Plane, Room, Surface};
use crate::math::Vec3;

/// Highest supported reflection order.
pub const MAX_ORDER: usize = 8;

/// One specular path from a source to the receiver.
#[derive(Clone, Copy, Debug)]
pub struct ImagePath {
    /// Index of the source in the list passed to [`trace`].
    pub source: u32,
    /// Identifier of the reflection sequence (the same for every source), so
    /// that the elements of an array can be summed coherently per image.
    pub image: u32,
    pub order: u8,
    /// Total path length (m).
    pub dist: f64,
    /// Direction in which the real source emits this path (unit).
    pub emit: Vec3,
    /// Direction from the receiver towards the (image) source (unit).
    pub arrive: Vec3,
    pub n_hits: u8,
    /// Material index at each reflection.
    pub hits: [u16; MAX_ORDER],
}

/// All lattice indices `(nx, ny, nz)` with `|nx|+|ny|+|nz| ≤ max_order`,
/// sorted by order.
pub fn image_indices(max_order: usize) -> Vec<[i32; 3]> {
    let n = max_order.min(MAX_ORDER) as i32;
    let mut v = Vec::new();
    for nx in -n..=n {
        for ny in -n..=n {
            for nz in -n..=n {
                if nx.abs() + ny.abs() + nz.abs() <= n {
                    v.push([nx, ny, nz]);
                }
            }
        }
    }
    v.sort_by_key(|i| (i[0].abs() + i[1].abs() + i[2].abs(), *i));
    v
}

#[inline]
fn image_coord(lo: f64, len: f64, s: f64, n: i32) -> f64 {
    let u = s - lo;
    if n % 2 == 0 {
        lo + n as f64 * len + u
    } else {
        lo + (n + 1) as f64 * len - u
    }
}

#[inline]
fn fold(u: f64, len: f64) -> f64 {
    let m = u.rem_euclid(2.0 * len);
    if m <= len {
        m
    } else {
        2.0 * len - m
    }
}

/// Reflection points of the lattice path from image `img` to receiver `r`
/// (unordered): `(parameter along the path, surface, point)`.
fn reflections(room: &Room, img: Vec3, n: [i32; 3], r: Vec3, out: &mut Vec<(f64, Surface, Vec3)>) {
    out.clear();
    let size = room.size();
    for a in 0..3 {
        let na = n[a];
        if na == 0 {
            continue;
        }
        let len = size.get(a);
        let lo = room.min.get(a);
        let ur = r.get(a) - lo;
        let us = img.get(a) - lo;
        let (k0, k1) = if na > 0 { (1, na) } else { (na + 1, 0) };
        for k in k0..=k1 {
            let t = (k as f64 * len - ur) / (us - ur);
            let p = r + (img - r) * t;
            let mut q = Vec3::ZERO;
            for b in 0..3 {
                let lb = size.get(b);
                let lob = room.min.get(b);
                q.set(b, lob + fold(p.get(b) - lob, lb));
            }
            let max_side = k.rem_euclid(2) == 1;
            q.set(
                a,
                if max_side {
                    room.max.get(a)
                } else {
                    room.min.get(a)
                },
            );
            out.push((t, Surface::from_axis(a, max_side), q));
        }
    }
}

/// Trace all image paths up to `order` and `max_dist` from each source to the
/// receiver. Paths that touch a fully absorbing ("open") surface are dropped.
pub fn trace(
    room: &Room,
    sources: &[Vec3],
    receiver: Vec3,
    order: usize,
    max_dist: f64,
    out: &mut Vec<ImagePath>,
) {
    if room.is_box() {
        trace_box(room, sources, receiver, order, max_dist, out);
    } else {
        trace_convex(room, sources, receiver, order, max_dist, out);
    }
}

fn trace_box(
    room: &Room,
    sources: &[Vec3],
    receiver: Vec3,
    order: usize,
    max_dist: f64,
    out: &mut Vec<ImagePath>,
) {
    let lattice = image_indices(order);
    let size = room.size();
    let open: Vec<bool> = room.materials.iter().map(|m| m.is_open()).collect();
    let mut refl = Vec::with_capacity(MAX_ORDER);
    for (si, &s) in sources.iter().enumerate() {
        for (ii, n) in lattice.iter().enumerate() {
            let img = Vec3::new(
                image_coord(room.min.x, size.x, s.x, n[0]),
                image_coord(room.min.y, size.y, s.y, n[1]),
                image_coord(room.min.z, size.z, s.z, n[2]),
            );
            let v = receiver - img;
            let dist = v.norm();
            if dist > max_dist || dist < 1e-6 {
                continue;
            }
            let order = (n[0].abs() + n[1].abs() + n[2].abs()) as usize;
            let mut hits = [0u16; MAX_ORDER];
            let mut blocked = false;
            if order > 0 {
                reflections(room, img, *n, receiver, &mut refl);
                for (h, (_, surf, q)) in refl.iter().enumerate() {
                    let m = room.material_at(*surf, *q);
                    if open[m] {
                        blocked = true;
                        break;
                    }
                    hits[h] = m as u16;
                }
            }
            if blocked {
                continue;
            }
            let d = v / dist;
            let par = |k: i32| if k % 2 == 0 { 1.0 } else { -1.0 };
            out.push(ImagePath {
                source: si as u32,
                image: ii as u32,
                order: order as u8,
                dist,
                emit: Vec3::new(d.x * par(n[0]), d.y * par(n[1]), d.z * par(n[2])),
                arrive: -d,
                n_hits: order as u8,
                hits,
            });
        }
    }
}

struct Convex<'a> {
    room: &'a Room,
    planes: &'a [Plane],
    open: &'a [bool],
    receiver: Vec3,
    max_dist: f64,
    order: usize,
    base: u32,
}

impl Convex<'_> {
    #[allow(clippy::too_many_arguments)]
    fn recurse(
        &self,
        src: Vec3,
        si: u32,
        depth: usize,
        img: Vec3,
        id: u32,
        seq: &mut [usize; MAX_ORDER],
        imgs: &mut [Vec3; MAX_ORDER],
        out: &mut Vec<ImagePath>,
    ) {
        for (j, &(_, n, d)) in self.planes.iter().enumerate() {
            if depth > 0 && seq[depth - 1] == j {
                continue;
            }
            // Only mirror an image that lies in front of the plane.
            let h = img.dot(n) - d;
            if h <= 1e-9 {
                continue;
            }
            let new_img = img - n * (2.0 * h);
            // Mirroring an image in front of a plane moves it away from every
            // point of the room, so the whole subtree can be pruned.
            let dist = (self.receiver - new_img).norm();
            if dist > self.max_dist {
                continue;
            }
            seq[depth] = j;
            imgs[depth] = new_img;
            let new_id = id * self.base + j as u32 + 1;
            if let Some(p) = self.validate(src, si, depth + 1, seq, imgs, new_id, dist) {
                out.push(p);
            }
            if depth + 1 < self.order {
                self.recurse(src, si, depth + 1, new_img, new_id, seq, imgs, out);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn validate(
        &self,
        src: Vec3,
        si: u32,
        k: usize,
        seq: &[usize; MAX_ORDER],
        imgs: &[Vec3; MAX_ORDER],
        id: u32,
        dist: f64,
    ) -> Option<ImagePath> {
        let mut point = self.receiver;
        let mut hits = [0u16; MAX_ORDER];
        for i in (0..k).rev() {
            let (face, n, d) = self.planes[seq[i]];
            let target = imgs[i];
            let dp = point.dot(n) - d;
            let dt = target.dot(n) - d;
            if dp <= 1e-9 || dt >= -1e-9 {
                return None;
            }
            let q = point + (target - point) * (dp / (dp - dt));
            for (j, &(_, nj, dj)) in self.planes.iter().enumerate() {
                if j != seq[i] && q.dot(nj) - dj < -1e-7 {
                    return None;
                }
            }
            let m = self.room.material_on(face, q);
            if self.open[m] {
                return None;
            }
            hits[k - 1 - i] = m as u16;
            point = q;
        }
        // `point` is now the reflection nearest to the source.
        let last = imgs[k - 1];
        Some(ImagePath {
            source: si,
            image: id,
            order: k as u8,
            dist,
            emit: (point - src).normalized(),
            arrive: (last - self.receiver) / dist,
            n_hits: k as u8,
            hits,
        })
    }
}

/// Highest order whose sequence identifiers fit into 32 bits for `faces` planes.
pub fn max_convex_order(faces: usize) -> usize {
    let base = faces as u64 + 1;
    let mut order = 0;
    let mut v = 1u64;
    while order < MAX_ORDER && v * base <= u32::MAX as u64 {
        v *= base;
        order += 1;
    }
    order
}

fn trace_convex(
    room: &Room,
    sources: &[Vec3],
    receiver: Vec3,
    order: usize,
    max_dist: f64,
    out: &mut Vec<ImagePath>,
) {
    let planes = room.planes();
    let open: Vec<bool> = room.materials.iter().map(|m| m.is_open()).collect();
    let ctx = Convex {
        room,
        planes: &planes,
        open: &open,
        receiver,
        max_dist,
        order: order.min(max_convex_order(planes.len())),
        base: planes.len() as u32 + 1,
    };
    let mut seq = [0usize; MAX_ORDER];
    let mut imgs = [Vec3::ZERO; MAX_ORDER];
    for (si, &s) in sources.iter().enumerate() {
        let v = receiver - s;
        let dist = v.norm();
        if dist <= max_dist && dist >= 1e-6 {
            out.push(ImagePath {
                source: si as u32,
                image: 0,
                order: 0,
                dist,
                emit: v / dist,
                arrive: -v / dist,
                n_hits: 0,
                hits: [0; MAX_ORDER],
            });
        }
        if ctx.order > 0 {
            ctx.recurse(s, si as u32, 0, s, 0, &mut seq, &mut imgs, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::tests::box_venue;
    use crate::geometry::{CutSpec, SurfaceSpec};
    use crate::material::Material;

    fn room(floor_region: bool) -> Room {
        let mut v = box_venue(17.0, 29.0, 11.0, "concrete_painted");
        if floor_region {
            v.surfaces.floor = SurfaceSpec::plain("concrete_painted").with_region(
                [-50.0, 50.0],
                [10.0, 40.0],
                "audience_standing",
            );
        }
        v.surfaces.house_right = SurfaceSpec::plain("open");
        Room::from_venue(&v).unwrap()
    }

    #[test]
    fn lattice_counts() {
        let l = image_indices(3);
        let count = |o: i32| {
            l.iter()
                .filter(|i| i[0].abs() + i[1].abs() + i[2].abs() == o)
                .count()
        };
        assert_eq!((count(0), count(1), count(2), count(3)), (1, 6, 18, 38));
    }

    #[test]
    fn path_geometry_is_exact() {
        let r = room(true);
        let s = Vec3::new(-3.0, 3.0, 8.0);
        let rx = Vec3::new(2.5, 18.0, 1.6);
        let lattice = image_indices(4);
        let mut paths = Vec::new();
        trace(&r, &[s], rx, 4, 1e9, &mut paths);
        let mut refl = Vec::new();
        for p in &paths {
            let n = lattice[p.image as usize];
            let size = r.size();
            let img = Vec3::new(
                image_coord(r.min.x, size.x, s.x, n[0]),
                image_coord(r.min.y, size.y, s.y, n[1]),
                image_coord(r.min.z, size.z, s.z, n[2]),
            );
            reflections(&r, img, n, rx, &mut refl);
            // Order the reflection points from the source to the receiver.
            refl.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            let mut pts = vec![s];
            pts.extend(refl.iter().map(|x| x.2));
            pts.push(rx);
            let len: f64 = pts.windows(2).map(|w| (w[1] - w[0]).norm()).sum();
            assert!((len - p.dist).abs() < 1e-9 * p.dist.max(1.0), "{n:?}");
            // Every reflection point lies on its wall and inside the room.
            for (_, surf, q) in &refl {
                assert!(r.contains(*q, -1e-9));
                let a = surf.axis();
                let wall = if surf.is_max() {
                    r.max.get(a)
                } else {
                    r.min.get(a)
                };
                assert!((q.get(a) - wall).abs() < 1e-9);
            }
            // The emission direction points at the first reflection point.
            let first = (pts[1] - s).normalized();
            assert!((first - p.emit).norm() < 1e-9, "{n:?}");
            // The arrival direction points back along the last segment.
            let last = (pts[pts.len() - 2] - rx).normalized();
            assert!((last - p.arrive).norm() < 1e-9);
        }
        // The house-right wall is open: every path that touches it is gone,
        // which leaves exactly the lattice columns nx = 0 and nx = -1.
        assert!(paths
            .iter()
            .all(|p| matches!(lattice[p.image as usize][0], 0 | -1)));
        assert!(paths.iter().any(|p| lattice[p.image as usize][0] == -1));
    }

    #[test]
    fn region_material_is_used() {
        let r = room(true);
        let lattice = image_indices(1);
        let mut paths = Vec::new();
        // Floor reflection between two points above the audience region.
        trace(
            &r,
            &[Vec3::new(0.0, 15.0, 3.0)],
            Vec3::new(0.0, 25.0, 1.6),
            1,
            1e9,
            &mut paths,
        );
        let floor = paths
            .iter()
            .find(|p| lattice[p.image as usize] == [0, 0, -1])
            .unwrap();
        let mat = r.materials[floor.hits[0] as usize];
        assert_eq!(mat, Material::named("audience_standing").unwrap());
    }

    /// Sorted `(length, material product id)` signature of a set of paths.
    fn signature(room: &Room, paths: &[ImagePath]) -> Vec<(f64, f64)> {
        let mut v: Vec<(f64, f64)> = paths
            .iter()
            .map(|p| {
                let prod: f64 = p.hits[..p.n_hits as usize]
                    .iter()
                    .map(|&m| room.materials[m as usize].specular_reflection(1000.0))
                    .product();
                (p.dist, prod)
            })
            .collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v
    }

    #[test]
    fn convex_method_equals_lattice_method_for_a_box() {
        // The same room described twice: as a 17 x 29 x 11 box, and as a
        // taller box whose ceiling is a cut plane. The general (Borish)
        // algorithm must find exactly the paths of the lattice algorithm.
        let mut va = box_venue(17.0, 29.0, 11.0, "concrete_painted");
        va.surfaces.floor = SurfaceSpec::plain("wood_stage").with_region(
            [-4.0, 8.0],
            [10.0, 25.0],
            "audience_standing",
        );
        va.surfaces.ceiling = SurfaceSpec::plain("acoustic_ceiling");
        let mut vb = va.clone();
        vb.height = 15.0;
        vb.cuts.push(CutSpec::new(
            "ceiling",
            Vec3::new(0.0, 0.0, 11.0),
            Vec3::new(0.0, 0.0, -1.0),
            "acoustic_ceiling",
        ));
        let (ra, rb) = (
            Room::from_venue(&va).unwrap(),
            Room::from_venue(&vb).unwrap(),
        );
        assert!((ra.volume() - rb.volume()).abs() < 1e-6);
        let sources = [Vec3::new(-3.0, 3.0, 8.0), Vec3::new(5.0, 6.0, 0.5)];
        let rx = Vec3::new(2.5, 18.0, 1.6);
        for order in 0..=4 {
            let (mut pa, mut pb) = (Vec::new(), Vec::new());
            trace(&ra, &sources, rx, order, 1e9, &mut pa);
            trace(&rb, &sources, rx, order, 1e9, &mut pb);
            assert_eq!(pa.len(), pb.len(), "order {order}");
            let (sa, sb) = (signature(&ra, &pa), signature(&rb, &pb));
            for (a, b) in sa.iter().zip(&sb) {
                assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-12);
            }
        }
        // Distance pruning gives the same subset as filtering afterwards.
        let (mut all, mut near) = (Vec::new(), Vec::new());
        trace(&rb, &sources, rx, 4, 1e9, &mut all);
        trace(&rb, &sources, rx, 4, 40.0, &mut near);
        assert_eq!(near.len(), all.iter().filter(|p| p.dist <= 40.0).count());
    }

    #[test]
    fn convex_paths_obey_the_law_of_reflection() {
        // A hall with a raked floor and a sloped roof.
        let mut v = box_venue(24.0, 40.0, 14.0, "concrete_painted");
        v.cuts.push(CutSpec::new(
            "rake",
            Vec3::new(0.0, 22.0, 0.0),
            Vec3::new(0.0, -6.0, 18.0),
            "audience_seated",
        ));
        v.cuts.push(CutSpec::new(
            "roof",
            Vec3::new(12.0, 0.0, 9.0),
            Vec3::new(-5.0, 0.0, -12.0),
            "plasterboard",
        ));
        let room = Room::from_venue(&v).unwrap();
        let planes = room.planes();
        let src = Vec3::new(-4.0, 5.0, 7.0);
        let rx = Vec3::new(3.0, 30.0, room.floor_height(3.0, 30.0) + 1.2);
        let mut paths = Vec::new();
        trace(&room, &[src], rx, 3, 1e9, &mut paths);
        assert!(paths.iter().filter(|p| p.order == 1).count() >= 5);
        assert!(paths.iter().any(|p| p.order == 3));
        let base = planes.len() as u32 + 1;
        for p in &paths {
            // Decode the plane sequence from the identifier and re-walk the
            // path from the source by mirror reflections.
            let mut seq = Vec::new();
            let mut id = p.image;
            while id > 0 {
                seq.push((id % base - 1) as usize);
                id /= base;
            }
            seq.reverse();
            assert_eq!(seq.len(), p.order as usize);
            let mut pos = src;
            let mut dir = p.emit;
            let mut len = 0.0;
            for &j in &seq {
                let (_, n, d) = planes[j];
                let t = (d - pos.dot(n)) / dir.dot(n);
                assert!(t > 0.0);
                pos += dir * t;
                len += t;
                assert!(room.contains(pos, -1e-6), "reflection point outside");
                dir = dir - n * (2.0 * dir.dot(n));
            }
            // After the last reflection the ray passes through the receiver.
            let to_rx = rx - pos;
            len += to_rx.norm();
            assert!((to_rx.normalized() - dir).norm() < 1e-7);
            assert!((len - p.dist).abs() < 1e-7);
            assert!((p.arrive + dir).norm() < 1e-7);
        }
    }
}
