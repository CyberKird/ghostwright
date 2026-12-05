//! Geometry shared by every format: the examined vertices and triangles, and the checks run on
//! them (bounds, non-finite values, welding, duplicates, edges, winding, normals, shape).

use super::{Bounds, Format, HUGE_TRIANGLES, MAX_TEXTURE_SIDE, MAX_TOPOLOGY_TRIANGLES, MAX_TRIANGLES, MAX_VERTICES, Model3dReport, Severity, UnitGuess};
use std::collections::HashMap;

/// Bins in the shape histogram.
pub const SHAPE_BINS: usize = 16;

/// Vertices and triangles collected by a parser, within the limits.
#[derive(Debug, Default)]
pub struct Geom {
    pub pos: Vec<[f32; 3]>,
    pub tris: Vec<[u32; 3]>,
    /// Normals referenced by `tri_nrm` (per corner); empty when the file has none.
    pub nrm: Vec<[f32; 3]>,
    /// Per triangle, the normal of each corner (indices into `nrm`); empty or as long as `tris`.
    pub tri_nrm: Vec<[u32; 3]>,
    /// Per vertex, a hash of its other attributes (normal, UV), for the duplicate check; empty
    /// for formats that store unindexed corners (STL), where repeats are the format's nature.
    pub attr_key: Vec<u64>,
    /// Indices that pointed past the vertex list (their triangles were skipped).
    pub bad_indices: u64,
    /// glTF accessor bounds, used when the vertex data couldn't be read.
    pub declared: Option<([f64; 3], [f64; 3])>,
    /// A vertex or triangle limit stopped collection.
    pub truncated: bool,
}

impl Geom {
    /// Room for `n` more vertices; sets `truncated` when there isn't.
    pub fn room_for(&mut self, n: usize) -> bool {
        let ok = self.pos.len().saturating_add(n) <= MAX_VERTICES;
        self.truncated |= !ok;
        ok
    }

    /// Room for one more triangle; sets `truncated` when there isn't.
    pub fn tri_room(&mut self) -> bool {
        let ok = self.tris.len() < MAX_TRIANGLES;
        self.truncated |= !ok;
        ok
    }

    /// Add a triangle with optional corner normals, checking its indices.
    pub fn push_tri(&mut self, t: [u32; 3], n: Option<[u32; 3]>) {
        let nv = self.pos.len();
        if t.iter().any(|&i| i as usize >= nv) {
            self.bad_indices += 1;
            return;
        }
        if !self.tri_room() {
            return;
        }
        match n {
            Some(n) if self.tri_nrm.len() == self.tris.len() && n.iter().all(|&i| (i as usize) < self.nrm.len()) => self.tri_nrm.push(n),
            _ => self.tri_nrm.clear(),
        }
        self.tris.push(t);
        if self.tri_nrm.len() != self.tris.len() {
            self.tri_nrm.clear();
        }
    }
}

/// FNV-1a over a few floats, rounded so that tiny export noise doesn't count as a difference.
pub fn attr_hash(values: &[f32]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in values {
        let q = if v.is_finite() { (f64::from(*v) * 1e4).round() as i64 } else { i64::MIN };
        for b in q.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
fn f64v(p: [f32; 3]) -> [f64; 3] {
    [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]
}
fn finite(p: [f32; 3]) -> bool {
    p.iter().all(|v| v.is_finite())
}

/// Bounds of the finite positions.
fn bounds_of(pos: &[[f32; 3]]) -> Option<([f64; 3], [f64; 3])> {
    let mut it = pos.iter().copied().filter(|p| finite(*p)).map(f64v);
    let first = it.next()?;
    Some(it.fold((first, first), |(mut lo, mut hi), p| {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
        (lo, hi)
    }))
}

pub fn make_bounds(lo: [f64; 3], hi: [f64; 3], source: &'static str) -> Bounds {
    let size = sub(hi, lo);
    Bounds { min: lo, max: hi, size, center: [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0], diagonal: len(size), source }
}

/// Run every geometry check and fill the report's bounds, topology, shape, coverage and issues.
pub fn finish(r: &mut Model3dReport, g: &Geom) {
    r.coverage.vertices_examined = g.pos.len() as u64;
    r.coverage.triangles_examined = g.tris.len() as u64;
    r.coverage.vertices_total = r.counts.vertices.max(g.pos.len() as u64);
    r.coverage.triangles_total = r.counts.triangles.max(g.tris.len() as u64);
    r.truncated |= g.truncated;
    if g.truncated {
        r.note(format!(
            "Geometry checks examined {} of {} vertices and {} of {} triangles (limits reached).",
            g.pos.len(),
            r.coverage.vertices_total,
            g.tris.len(),
            r.coverage.triangles_total
        ));
    }

    let non_finite = g.pos.iter().filter(|p| !finite(**p)).count() as u64;
    if non_finite > 0 {
        r.issue(
            Severity::Error,
            "non_finite_positions",
            "Some vertex positions are NaN or infinite; renderers and exporters treat these as broken geometry.",
            Some(non_finite),
            false,
        );
    }
    if g.bad_indices > 0 {
        r.issue(Severity::Error, "index_out_of_range", "Some faces point to vertices that don't exist; those faces were skipped.", Some(g.bad_indices), false);
    }

    let bounds = match bounds_of(&g.pos) {
        Some((lo, hi)) => Some(make_bounds(lo, hi, "geometry")),
        None => g.declared.map(|(lo, hi)| make_bounds(lo, hi, "declared")),
    };
    r.bounds = bounds;
    r.unit_guess = unit_guess(r.format, bounds.as_ref());

    topology(r, g, bounds.as_ref());
    normals(r, g);
    r.shape_histogram = shape(g);
    file_level_issues(r);
}

fn unit_guess(format: Format, b: Option<&Bounds>) -> UnitGuess {
    let largest = b.map(|b| b.size[0].max(b.size[1]).max(b.size[2])).unwrap_or(0.0);
    let fmt = |unit: &'static str, basis: String| UnitGuess { unit, basis, is_guess: true };
    if matches!(format, Format::Gltf | Format::Glb) {
        let mut basis = "The glTF specification fixes one unit as one metre.".to_string();
        if largest > 500.0 {
            basis.push_str(&format!(" The largest side is {largest:.1} units, very large for metres: the source may have been exported in centimetres or millimetres without scaling."));
        } else if largest > 0.0 && largest < 0.005 {
            basis.push_str(&format!(" The largest side is {largest:.5} units, very small for metres: the export scale may be wrong."));
        }
        return UnitGuess { unit: "metre", basis, is_guess: largest > 500.0 || (largest > 0.0 && largest < 0.005) };
    }
    if largest <= 0.0 || !largest.is_finite() {
        return fmt("unknown", "No measurable geometry.".into());
    }
    let stl = matches!(format, Format::StlAscii | Format::StlBinary);
    let (unit, why) = if stl && (5.0..=2000.0).contains(&largest) {
        ("millimetre", "STL files for 3D printing are usually in millimetres, and the size fits")
    } else if largest < 20.0 {
        ("metre", "a largest side under 20 units reads as an object in metres")
    } else if largest <= 2000.0 {
        ("centimetre or millimetre", "a largest side of 20 to 2000 units is too big for most objects in metres")
    } else {
        ("millimetre", "a largest side over 2000 units fits millimetres best")
    };
    fmt(unit, format!("The format stores no unit; guessed from the largest side ({largest:.3} units): {why}."))
}

/// Weld, then count edges, degenerates, duplicates, winding and signed volume.
fn topology(r: &mut Model3dReport, g: &Geom, b: Option<&Bounds>) {
    let diag = b.map(|b| b.diagonal).filter(|d| *d > 0.0 && d.is_finite()).unwrap_or(1.0);
    let lo = b.map(|b| b.min).unwrap_or([0.0; 3]);
    let cell = diag * 1e-6;
    let mut weld: HashMap<[i64; 3], u32> = HashMap::new();
    let mut welded = Vec::with_capacity(g.pos.len());
    for p in &g.pos {
        let key = if finite(*p) {
            let q = f64v(*p);
            [((q[0] - lo[0]) / cell).round() as i64, ((q[1] - lo[1]) / cell).round() as i64, ((q[2] - lo[2]) / cell).round() as i64]
        } else {
            [i64::MIN; 3]
        };
        let next = weld.len() as u32;
        welded.push(*weld.entry(key).or_insert(next));
    }
    let t = &mut r.topology;
    t.welded_vertices = weld.len() as u64;

    if !g.attr_key.is_empty() && g.attr_key.len() == g.pos.len() && !g.pos.is_empty() {
        let mut seen: HashMap<(u32, u64), ()> = HashMap::new();
        for (w, k) in welded.iter().zip(&g.attr_key) {
            seen.insert((*w, *k), ());
        }
        t.duplicate_vertex_ratio = Some((g.pos.len() - seen.len()) as f64 / g.pos.len() as f64);
    }

    let limit = g.tris.len().min(MAX_TOPOLOGY_TRIANGLES);
    t.triangles_examined = limit as u64;
    let area_floor = (diag * 1e-7) * (diag * 1e-7);
    let mut edges: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
    let mut volume = 0.0;
    let center = b.map(|b| b.center).unwrap_or([0.0; 3]);
    for tri in g.tris.iter().take(limit) {
        let w = [welded.get(tri[0] as usize), welded.get(tri[1] as usize), welded.get(tri[2] as usize)];
        let (Some(&a), Some(&bb), Some(&c)) = (w[0], w[1], w[2]) else { continue };
        let p = [pos_at(g, tri[0]), pos_at(g, tri[1]), pos_at(g, tri[2])];
        let area2 = len(cross(sub(p[1], p[0]), sub(p[2], p[0])));
        if a == bb || bb == c || a == c || area2 / 2.0 <= area_floor || area2.is_nan() {
            t.degenerate_triangles += 1;
            continue;
        }
        volume += dot(sub(p[0], center), cross(sub(p[1], center), sub(p[2], center))) / 6.0;
        for (u, v) in [(a, bb), (bb, c), (c, a)] {
            let e = edges.entry((u.min(v), u.max(v))).or_insert((0, 0));
            if u < v { e.0 += 1 } else { e.1 += 1 }
        }
    }
    for (fwd, back) in edges.values() {
        let uses = fwd + back;
        if uses == 1 {
            t.boundary_edges += 1;
        } else if uses > 2 {
            t.non_manifold_edges += 1;
        } else if *fwd == 2 || *back == 2 {
            t.inconsistent_winding_edges += 1;
        }
    }
    t.closed = limit > 0 && t.boundary_edges == 0 && t.non_manifold_edges == 0;
    if t.closed && limit == g.tris.len() {
        t.signed_volume = Some(volume);
    }
    let t = r.topology.clone();
    let partial = if limit < g.tris.len() { format!(" (first {limit} triangles)") } else { String::new() };
    if t.degenerate_triangles > 0 {
        r.issue(
            Severity::Warning,
            "degenerate_triangles",
            format!("Triangles with no area (repeated or collinear corners){partial}."),
            Some(t.degenerate_triangles),
            false,
        );
    }
    if t.non_manifold_edges > 0 {
        r.issue(
            Severity::Warning,
            "non_manifold_edges",
            format!("Edges shared by more than two triangles{partial}: the surface isn't a clean shell (a problem for printing, booleans and some exporters)."),
            Some(t.non_manifold_edges),
            false,
        );
    }
    if t.boundary_edges > 0 && t.non_manifold_edges == 0 {
        r.issue(
            Severity::Info,
            "open_boundary",
            format!(
                "Edges used by only one triangle{partial}: the surface has holes or open borders (normal for planes and cloth, a problem for 3D printing)."
            ),
            Some(t.boundary_edges),
            false,
        );
    }
    if t.inconsistent_winding_edges > 0 {
        r.issue(
            Severity::Warning,
            "inconsistent_winding",
            format!("Neighbouring triangles face opposite ways across some edges{partial}; some faces are probably flipped."),
            Some(t.inconsistent_winding_edges),
            true,
        );
    }
    if t.signed_volume.is_some_and(|v| v < 0.0) {
        r.issue(Severity::Warning, "inside_out", "The closed surface has negative volume: its faces point inward (inside out).", None, true);
    }
    if let Some(ratio) = t.duplicate_vertex_ratio.filter(|r| *r > 0.01) {
        let sev = if ratio > 0.25 { Severity::Warning } else { Severity::Info };
        r.issue(
            sev,
            "duplicate_vertices",
            format!("{:.1}% of vertices repeat another vertex exactly (position and attributes); merging them would save memory.", ratio * 100.0),
            None,
            false,
        );
    }
}

fn pos_at(g: &Geom, i: u32) -> [f64; 3] {
    g.pos.get(i as usize).copied().map(f64v).unwrap_or([0.0; 3])
}

/// Compare each triangle's winding normal with its stored corner normals.
fn normals(r: &mut Model3dReport, g: &Geom) {
    if g.tri_nrm.len() != g.tris.len() || g.tris.is_empty() {
        return;
    }
    let (mut zero, mut flipped, mut judged) = (0u64, 0u64, 0u64);
    for (tri, nt) in g.tris.iter().zip(&g.tri_nrm) {
        let p = [pos_at(g, tri[0]), pos_at(g, tri[1]), pos_at(g, tri[2])];
        let geo = cross(sub(p[1], p[0]), sub(p[2], p[0]));
        let ns: Vec<[f64; 3]> = nt.iter().map(|&i| g.nrm.get(i as usize).copied().map(f64v).unwrap_or([0.0; 3])).collect();
        if ns.iter().any(|n| len(*n) <= 1e-6 || len(*n).is_nan()) {
            zero += 1;
            continue;
        }
        if len(geo) <= 0.0 || len(geo).is_nan() {
            continue;
        }
        judged += 1;
        let avg = ns.iter().fold([0.0; 3], |a, n| [a[0] + n[0], a[1] + n[1], a[2] + n[2]]);
        if dot(geo, avg) < 0.0 {
            flipped += 1;
        }
    }
    if zero > 0 {
        r.issue(
            Severity::Warning,
            "zero_normals",
            "Some triangles have a zero-length or invalid stored normal; lighting on them is undefined.",
            Some(zero),
            false,
        );
    }
    if judged > 0 && flipped * 100 > judged {
        r.issue(
            Severity::Warning,
            "flipped_normals",
            format!("{flipped} of {judged} triangles have stored normals pointing against their winding; they will look dark or inside out under lighting and back-face culling."),
            Some(flipped),
            true,
        );
    }
}

/// Area-weighted distance-to-centroid histogram of triangle centres (or of vertices when there
/// are no triangles), normalised so the bins sum to one.
fn shape(g: &Geom) -> Vec<f64> {
    let mut samples: Vec<([f64; 3], f64)> = Vec::new();
    for tri in g.tris.iter().take(MAX_TOPOLOGY_TRIANGLES) {
        let p = [pos_at(g, tri[0]), pos_at(g, tri[1]), pos_at(g, tri[2])];
        if p.iter().flatten().any(|v| !v.is_finite()) {
            continue;
        }
        let area = len(cross(sub(p[1], p[0]), sub(p[2], p[0]))) / 2.0;
        if area > 0.0 && area.is_finite() {
            samples.push(([(p[0][0] + p[1][0] + p[2][0]) / 3.0, (p[0][1] + p[1][1] + p[2][1]) / 3.0, (p[0][2] + p[1][2] + p[2][2]) / 3.0], area));
        }
    }
    if samples.is_empty() {
        samples = g.pos.iter().take(MAX_TOPOLOGY_TRIANGLES).filter(|p| finite(**p)).map(|p| (f64v(*p), 1.0)).collect();
    }
    let total: f64 = samples.iter().map(|s| s.1).sum();
    if samples.is_empty() || total <= 0.0 || !total.is_finite() {
        return Vec::new();
    }
    let c = samples.iter().fold([0.0; 3], |a, (p, w)| [a[0] + p[0] * w, a[1] + p[1] * w, a[2] + p[2] * w]);
    let c = [c[0] / total, c[1] / total, c[2] / total];
    let far = samples.iter().map(|(p, _)| len(sub(*p, c))).fold(0.0, f64::max);
    let mut bins = [0.0; SHAPE_BINS];
    for (p, w) in &samples {
        let d = if far > 0.0 { len(sub(*p, c)) / far } else { 0.0 };
        let i = ((d * SHAPE_BINS as f64) as usize).min(SHAPE_BINS - 1);
        if let Some(b) = bins.get_mut(i) {
            *b += w / total;
        }
    }
    bins.iter().map(|v| (v * 1e4).round() / 1e4).collect()
}

/// Checks on materials, textures and counts rather than vertices.
fn file_level_issues(r: &mut Model3dReport) {
    if r.counts.triangles > HUGE_TRIANGLES {
        r.issue(
            Severity::Warning,
            "huge_triangle_count",
            format!("{} triangles: heavy for real-time use (games, the web, phones); consider a lower-detail version.", r.counts.triangles),
            Some(r.counts.triangles),
            true,
        );
    }
    let big: Vec<String> =
        r.images.iter().filter(|i| i.width.unwrap_or(0) > MAX_TEXTURE_SIDE || i.height.unwrap_or(0) > MAX_TEXTURE_SIDE).map(|i| i.name.clone()).collect();
    if !big.is_empty() {
        r.issue(
            Severity::Warning,
            "texture_too_large",
            format!("Textures wider or taller than {MAX_TEXTURE_SIDE} pixels, which many GPUs and engines refuse: {}.", big.join(", ")),
            Some(big.len() as u64),
            false,
        );
    }
    let unused: Vec<String> = r.materials.iter().filter(|m| !m.used).map(|m| m.name.clone()).collect();
    if !unused.is_empty() {
        r.issue(Severity::Info, "unused_materials", format!("Materials no face uses: {}.", unused.join(", ")), Some(unused.len() as u64), false);
    }
    let missing: Vec<String> = r.external_files.iter().filter(|e| !e.read).map(|e| e.uri.clone()).collect();
    if !missing.is_empty() {
        r.issue(
            Severity::Warning,
            "external_not_read",
            format!("Files the model refers to that weren't read (missing, outside the model's folder, or no resolver): {}.", missing.join(", ")),
            Some(missing.len() as u64),
            false,
        );
    }
}
