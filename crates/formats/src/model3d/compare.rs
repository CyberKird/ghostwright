//! Judge a rebuilt model against the original from two reports: counts, proportions after
//! normalising scale, material and texture sets, feature presence and a heuristic shape
//! descriptor, folded into one `similarity` with its parts shown.

use super::{Bounds, Model3dReport};
use serde::Serialize;
use std::collections::BTreeSet;

/// One part of the similarity.
#[derive(Debug, Clone, Serialize)]
pub struct Part {
    pub name: &'static str,
    /// 0 (nothing alike) to 1 (the same).
    pub score: f64,
    pub weight: f64,
    pub heuristic: bool,
    pub detail: String,
}

/// The result of comparing two reports.
#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    /// Weighted mean of the parts, 0 to 1.
    pub similarity: f64,
    pub parts: Vec<Part>,
    /// Rebuilt size over original size (bounding-box diagonal), before normalising.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale_ratio: Option<f64>,
    /// How the bounds were made comparable.
    pub normalisation: &'static str,
    pub differences: Vec<String>,
    /// What this comparison can't judge.
    pub cannot_judge: Vec<&'static str>,
}

const NORMALISATION: &str = "Each model's bounding box is divided by its own largest side, so a uniformly scaled copy has identical proportions; axes are compared as stored (no rotation is tried; a Z-up versus Y-up export differs here, see proportions_any_axis).";

const CANNOT_JUDGE: &[&str] = &[
    "Shape fidelity beyond bounds, counts and the distance histogram: two different shapes can share all three.",
    "Texture content and pixels (only counts, sizes and names are compared).",
    "How materials look under light (only their names and texture slots are compared).",
    "Animation motion, skin weights and morph target shapes (only their presence and counts).",
    "UV layout quality, edge flow and topology style.",
];

fn ratio(a: f64, b: f64) -> f64 {
    if a <= 0.0 && b <= 0.0 {
        1.0
    } else if a <= 0.0 || b <= 0.0 {
        0.0
    } else {
        a.min(b) / a.max(b)
    }
}

fn proportions(b: &Bounds) -> Option<[f64; 3]> {
    let m = b.size[0].max(b.size[1]).max(b.size[2]);
    (m > 0.0 && m.is_finite()).then(|| [b.size[0] / m, b.size[1] / m, b.size[2] / m])
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 { 1.0 } else { a.intersection(b).count() as f64 / union as f64 }
}

fn names(r: &Model3dReport) -> BTreeSet<String> {
    r.materials.iter().map(|m| m.name.trim().to_lowercase()).collect()
}

fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Compare `original` with `rebuilt`.
pub fn compare(original: &Model3dReport, rebuilt: &Model3dReport) -> Comparison {
    let (o, n) = (original, rebuilt);
    let mut parts = Vec::new();
    let mut differences = Vec::new();

    // Proportions after normalising scale.
    let (po, pn) = (o.bounds.as_ref().and_then(proportions), n.bounds.as_ref().and_then(proportions));
    let bounds_score = match (po, pn) {
        (Some(a), Some(b)) => {
            let d = (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f64>() / 3.0;
            let mut sa = a;
            let mut sb = b;
            sa.sort_by(f64::total_cmp);
            sb.sort_by(f64::total_cmp);
            let any = 1.0 - (0..3).map(|k| (sa[k] - sb[k]).abs()).sum::<f64>() / 3.0;
            if any - (1.0 - d) > 0.1 {
                differences.push(format!(
                    "Proportions match much better with axes reordered ({:.2} vs {:.2}): the rebuilt model is probably rotated (for example Z-up versus Y-up).",
                    any,
                    1.0 - d
                ));
            }
            parts.push(Part {
                name: "proportions_any_axis",
                score: round(any),
                weight: 0.0,
                heuristic: false,
                detail: "Sorted side ratios (orientation ignored); shown only, not weighted.".into(),
            });
            1.0 - d
        }
        (None, None) => 1.0,
        _ => 0.0,
    };
    parts.push(Part {
        name: "proportions",
        score: round(bounds_score),
        weight: 0.25,
        heuristic: false,
        detail: format!("Side ratios after normalising: original {:?}, rebuilt {:?}.", po.map(|p| p.map(round)), pn.map(|p| p.map(round))),
    });

    let tri = ratio(o.counts.triangles as f64, n.counts.triangles as f64);
    parts.push(Part {
        name: "triangles",
        score: round(tri),
        weight: 0.15,
        heuristic: false,
        detail: format!("{} vs {} triangles.", o.counts.triangles, n.counts.triangles),
    });
    if o.counts.triangles != n.counts.triangles {
        differences.push(format!("Triangles: {} in the original, {} rebuilt.", o.counts.triangles, n.counts.triangles));
    }

    let shape = match (o.shape_histogram.as_slice(), n.shape_histogram.as_slice()) {
        (a, b) if a.len() == b.len() && !a.is_empty() => a.iter().zip(b).map(|(x, y)| x.min(*y)).sum::<f64>().clamp(0.0, 1.0),
        ([], []) => 1.0,
        _ => 0.0,
    };
    parts.push(Part {
        name: "shape_histogram",
        score: round(shape),
        weight: 0.2,
        heuristic: true,
        detail: "Overlap of the area-weighted distance-to-centroid histograms (scale-free, rotation-free, blind to detail).".into(),
    });

    let (mo, mn) = (names(o), names(n));
    let mats = 0.5 * jaccard(&mo, &mn) + 0.5 * ratio(mo.len() as f64, mn.len() as f64);
    parts.push(Part {
        name: "materials",
        score: round(mats),
        weight: 0.15,
        heuristic: false,
        detail: format!("{} vs {} materials; names compared case-insensitively.", mo.len(), mn.len()),
    });
    for m in mo.difference(&mn) {
        differences.push(format!("Material missing from the rebuilt model: {m}."));
    }
    for m in mn.difference(&mo) {
        differences.push(format!("Material only in the rebuilt model: {m}."));
    }

    let side = |r: &Model3dReport| r.images.iter().filter_map(|i| Some(i.width?.max(i.height?))).max().unwrap_or(0) as f64;
    let tex = 0.7 * ratio(o.images.len() as f64, n.images.len() as f64) + 0.3 * ratio(side(o), side(n));
    parts.push(Part {
        name: "textures",
        score: round(tex),
        weight: 0.1,
        heuristic: false,
        detail: format!("{} vs {} images; largest sides {} vs {} px.", o.images.len(), n.images.len(), side(o), side(n)),
    });
    if o.images.len() != n.images.len() {
        differences.push(format!("Images: {} in the original, {} rebuilt.", o.images.len(), n.images.len()));
    }

    let features: [(&str, bool, bool); 6] = [
        ("UVs", o.attributes.uv_sets > 0, n.attributes.uv_sets > 0),
        ("normals", o.attributes.normals, n.attributes.normals),
        ("vertex colours", o.attributes.vertex_colors, n.attributes.vertex_colors),
        ("skin", !o.skins.is_empty(), !n.skins.is_empty()),
        ("animation", !o.animations.is_empty(), !n.animations.is_empty()),
        ("morph targets", o.morph_targets > 0, n.morph_targets > 0),
    ];
    let same = features.iter().filter(|(_, a, b)| a == b).count();
    for (name, a, b) in &features {
        if a != b {
            differences.push(format!("{name}: {} in the original, {} rebuilt.", if *a { "present" } else { "absent" }, if *b { "present" } else { "absent" }));
        }
    }
    parts.push(Part {
        name: "features",
        score: round(same as f64 / features.len() as f64),
        weight: 0.15,
        heuristic: false,
        detail: "UVs, normals, vertex colours, skin, animation and morph targets present in both or absent in both.".into(),
    });

    let total: f64 = parts.iter().map(|p| p.weight).sum();
    let similarity = if total > 0.0 { parts.iter().map(|p| p.score * p.weight).sum::<f64>() / total } else { 0.0 };
    let scale_ratio = match (o.bounds, n.bounds) {
        (Some(a), Some(b)) if a.diagonal > 0.0 && b.diagonal.is_finite() => Some(round(b.diagonal / a.diagonal)),
        _ => None,
    };
    if let Some(s) = scale_ratio.filter(|s| (*s - 1.0).abs() > 0.01) {
        differences.push(format!("The rebuilt model is {s} times the original's size (not counted in the similarity)."));
    }
    Comparison {
        similarity: round(similarity.clamp(0.0, 1.0)),
        parts,
        scale_ratio,
        normalisation: NORMALISATION,
        differences,
        cannot_judge: CANNOT_JUDGE.to_vec(),
    }
}
