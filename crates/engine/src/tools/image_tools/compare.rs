//! `image_compare`: how alike a rebuilt picture is to the original, measured several ways, where
//! they differ most, and a heatmap of the differences.

use super::common::{self, Rect, hex64, round};
use crate::tool::{Ctx, ToolOutput, parse_params};
use crate::tools::web_common::{Image, encode_png_within, perceptual_similarity, resize};
use craft_anything_evidence::{Confidence, Coverage, EvidenceBuilder, Limitation, Location, Subject, ToolError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The longer side both pictures are brought down to before pixels are compared.
const WORK: u32 = 1024;
/// Differences are grouped into regions on a grid of cells this many pixels wide.
const CELL: u32 = 8;
/// The largest heatmap PNG written.
const MAX_HEATMAP_BYTES: usize = 32 << 20;
/// How much each part counts in `similarity` (they add up to 1).
const WEIGHTS: [(&str, f64); 5] = [("ssim", 0.40), ("pixel_agreement", 0.25), ("color_closeness", 0.15), ("hash_closeness", 0.10), ("size_match", 0.10)];

fn d_threshold() -> u8 {
    32
}

fn d_regions() -> usize {
    8
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompareParams {
    /// Absolute path of the original picture.
    pub original: String,
    /// Absolute path of the rebuilt picture.
    pub rebuilt: String,
    /// A pixel differs when any channel differs by more than this (0-255, default 32).
    #[serde(default = "d_threshold")]
    pub threshold: u8,
    /// How many differing regions to list, largest first (1-50, default 8).
    #[serde(default = "d_regions")]
    pub max_regions: usize,
    /// Outside a project, an existing folder (absolute path) to write the heatmap into. Inside a
    /// project the heatmap always goes to its checks/images folder, and this must be omitted or
    /// lie inside the project.
    #[serde(default)]
    pub heatmap_directory: Option<String>,
}

/// The two pictures at the same working size, and how they got there.
struct Pair {
    a: Image,
    b: Image,
    rule: String,
}

/// Both pictures at one size. The same size stays as it is; different sizes are both resized
/// (area average) to the smaller width and the smaller height, so neither picture is the
/// reference and swapping them changes nothing. Then both are shrunk together so the longer side
/// is at most [`WORK`].
fn pair(a: &Image, b: &Image) -> Pair {
    let (w, h) = (a.width.min(b.width), a.height.min(b.height));
    let (ww, wh) = if w.max(h) > WORK { common::scaled(w, h, WORK) } else { (w, h) };
    let fit = |img: &Image| if (img.width, img.height) == (ww, wh) { Image { width: ww, height: wh, rgba: img.rgba.clone() } } else { resize(img, ww, wh) };
    let mut rule = if (a.width, a.height) == (b.width, b.height) {
        "same size: compared as they are".to_string()
    } else {
        format!(
            "different sizes ({}×{} and {}×{}): both resized by area average to the smaller width and height, {w}×{h}; this stretches a picture whose shape differs",
            a.width, a.height, b.width, b.height
        )
    };
    if (ww, wh) != (w, h) {
        rule.push_str(&format!("; then both shrunk to {ww}×{wh} (longer side {WORK} px)"));
    }
    Pair { a: fit(a), b: fit(b), rule }
}

struct Diff {
    mae: [f64; 4],
    over: u64,
    total: u64,
    /// Largest channel difference per pixel.
    delta: Vec<u8>,
}

fn diff(p: &Pair, threshold: u8) -> Diff {
    let mut sum = [0u64; 4];
    let mut over = 0u64;
    let mut delta = Vec::with_capacity(p.a.rgba.len() / 4);
    for (x, y) in p.a.rgba.as_chunks::<4>().0.iter().zip(p.b.rgba.as_chunks::<4>().0.iter()) {
        let mut m = 0u8;
        for c in 0..4 {
            let d = x[c].abs_diff(y[c]);
            sum[c] += u64::from(d);
            m = m.max(d);
        }
        over += u64::from(m > threshold);
        delta.push(m);
    }
    let total = delta.len() as u64;
    Diff { mae: sum.map(|s| s as f64 / total.max(1) as f64), over, total, delta }
}

/// The differing pixels grouped into regions: pixels over the threshold mark their cell, touching
/// cells join, and each region's box is the exact extent of its differing pixels.
fn regions(d: &Diff, w: u32, h: u32, threshold: u8) -> Vec<(Rect, u64)> {
    let (cw, ch) = (w.div_ceil(CELL), h.div_ceil(CELL));
    let mut cells = vec![false; (cw as usize) * (ch as usize)];
    for (i, m) in d.delta.iter().enumerate() {
        if *m > threshold {
            let (x, y) = ((i as u32) % w, (i as u32) / w);
            if let Some(c) = cells.get_mut(((y / CELL) * cw + x / CELL) as usize) {
                *c = true;
            }
        }
    }
    let (label, comps) = common::components(&cells, cw, ch);
    let mut out: Vec<Option<(Rect, u64)>> = vec![None; comps.len()];
    for (i, m) in d.delta.iter().enumerate() {
        if *m <= threshold {
            continue;
        }
        let (x, y) = ((i as u32) % w, (i as u32) / w);
        let Some(l) = label.get(((y / CELL) * cw + x / CELL) as usize).copied().filter(|l| *l > 0) else { continue };
        match out.get_mut(l as usize - 1) {
            Some(Some((r, n))) => {
                r.add(x, y);
                *n += 1;
            }
            Some(slot) => *slot = Some((Rect::at(x, y), 1)),
            None => {}
        }
    }
    let mut out: Vec<(Rect, u64)> = out.into_iter().flatten().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.y0.cmp(&b.0.y0)).then(a.0.x0.cmp(&b.0.x0)));
    out
}

/// A light grey copy of both pictures' average brightness with the differences in red (stronger
/// red, bigger difference) and the listed regions outlined in orange. The same either way round.
fn heatmap(p: &Pair, d: &Diff, boxes: &[Rect]) -> Image {
    let mut rgba = Vec::with_capacity(p.a.rgba.len());
    for ((x, y), m) in p.a.rgba.as_chunks::<4>().0.iter().zip(p.b.rgba.as_chunks::<4>().0.iter()).zip(&d.delta) {
        let l = (common::luma(x) + common::luma(y)) / 2.0;
        let base = 255.0 - (255.0 - l) * 0.35;
        let t = (f64::from(*m) / 96.0).min(1.0);
        let mix = |red: f64| (base * (1.0 - t) + red * t).round().clamp(0.0, 255.0) as u8;
        rgba.extend_from_slice(&[mix(220.0), mix(20.0), mix(20.0), 255]);
    }
    let w = p.a.width;
    let mut put = |x: u32, y: u32| {
        let o = ((y * w + x) * 4) as usize;
        if let Some(px) = rgba.get_mut(o..o + 4) {
            px.copy_from_slice(&[255, 140, 0, 255]);
        }
    };
    for r in boxes {
        for x in r.x0..=r.x1 {
            put(x, r.y0);
            put(x, r.y1);
        }
        for y in r.y0..=r.y1 {
            put(r.x0, y);
            put(r.x1, y);
        }
    }
    Image { width: p.a.width, height: p.a.height, rgba }
}

/// Where the heatmap goes: the project's checks/images folder, or the folder given outside one.
fn heatmap_dir(ctx: &Ctx<'_>, asked: Option<&str>) -> Result<Option<(PathBuf, Vec<String>)>, ToolError> {
    use crate::tools::interaction_tools::{inbox, workspace_of};
    let asked = asked.map(|d| crate::tools::artifact_tools::abs_path(d, "heatmap_directory")).transpose()?;
    if let Some(ws) = inbox(ctx).and_then(|i| workspace_of(&i)) {
        if let Some(d) = &asked
            && !d.starts_with(&ws.root)
        {
            return Err(ToolError::invalid(format!("{} is outside the project; the heatmap is written into the project's checks folder", d.display()))
                .with_remediation("Leave heatmap_directory out."));
        }
        return Ok(Some((ws.root.clone(), vec!["checks".into(), "images".into()])));
    }
    match asked {
        Some(d) if d.is_dir() => Ok(Some((d, Vec::new()))),
        Some(d) => Err(ToolError::invalid(format!("{} is not an existing folder", d.display()))),
        None => Ok(None),
    }
}

/// Write the heatmap under `root`/`rel`/`name`, or reuse the file already there: its name comes
/// from both pictures' hashes and the threshold, so the same comparison always makes the same file.
fn write_heatmap(root: &Path, mut rel: Vec<String>, name: String, png: &[u8]) -> Result<PathBuf, ToolError> {
    rel.push(name);
    let path = rel.iter().fold(root.to_path_buf(), |p, c| p.join(c));
    if path.is_file() {
        return Ok(path);
    }
    crate::tools::artifact_tools::write_new_file(root, &rel, png)
        .map_err(|e| ToolError::new(craft_anything_evidence::ErrorCode::FileError, format!("couldn't write the heatmap {}: {e}", path.display())))
}

pub fn image_compare(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: CompareParams = parse_params(params)?;
    let max_regions = p.max_regions.clamp(1, 50);
    let out_dir = heatmap_dir(ctx, p.heatmap_directory.as_deref())?;
    let (pa, pb) = (common::read(&p.original, "original")?, common::read(&p.rebuilt, "rebuilt")?);
    ctx.report(None, format!("Comparing {} with {}", pa.name, pb.name));
    let (ia, ib) = (common::decode(&pa)?, common::decode(&pb)?);
    ctx.cancel.check()?;
    let (pha, phb, dha, dhb) = (common::phash(&ia), common::phash(&ib), common::dhash(&ia), common::dhash(&ib));
    let phash_distance = (pha ^ phb).count_ones();
    let dhash_distance = (dha ^ dhb).count_ones();
    let pr = pair(&ia, &ib);
    let d = diff(&pr, p.threshold);
    ctx.cancel.check()?;
    let ssim = perceptual_similarity(&pr.a, &pr.b);
    let (w, h) = (pr.a.width, pr.a.height);
    let all = regions(&d, w, h, p.threshold);
    let shown: Vec<&(Rect, u64)> = all.iter().take(max_regions).collect();

    let ratio = |x: u32, y: u32| f64::from(x.min(y)) / f64::from(x.max(y).max(1));
    let size_match = ratio(ia.width, ib.width) * ratio(ia.height, ib.height);
    let over_share = d.over as f64 / d.total.max(1) as f64;
    let parts = [ssim, 1.0 - over_share, 1.0 - (d.mae[0] + d.mae[1] + d.mae[2]) / 3.0 / 255.0, 1.0 - f64::from(phash_distance.min(32)) / 32.0, size_match];
    let similarity = WEIGHTS.iter().zip(parts).map(|((_, wgt), v)| wgt * v.clamp(0.0, 1.0)).sum::<f64>();
    let components: serde_json::Map<String, Value> =
        WEIGHTS.iter().zip(parts).map(|((k, wgt), v)| (k.to_string(), json!({"value": round(v, 4), "weight": wgt}))).collect();

    let region_json: Vec<Value> = shown
        .iter()
        .map(|(r, n)| {
            json!({
                "in_original": r.scaled_json(w, h, ia.width, ia.height),
                "in_rebuilt": r.scaled_json(w, h, ib.width, ib.height),
                "differing_pixels": n,
                "fill": round(*n as f64 / (u64::from(r.width()) * u64::from(r.height())) as f64, 4),
            })
        })
        .collect();

    let mut lims = vec![Limitation::new(
        "measured_not_judged",
        "Similarity is a weighted mix of measurements (see components); it says how alike the pixels are, not whether a person would call the rebuild right.",
    )];
    if (ia.width, ia.height) != (ib.width, ib.height) {
        lims.push(Limitation::new("resized", format!("The pictures differ in size. {}.", pr.rule)));
    }
    let mut heatmap_path = Value::Null;
    match out_dir {
        Some((root, rel)) => {
            let boxes: Vec<Rect> = shown.iter().map(|(r, _)| *r).collect();
            let key = {
                let (lo, hi) = if pa.sha256 <= pb.sha256 { (&pa.sha256, &pb.sha256) } else { (&pb.sha256, &pa.sha256) };
                craft_anything_evidence::sha256_hex(format!("{lo}{hi}{}{max_regions}", p.threshold).as_bytes())
            };
            let name = format!("diff-{}.png", key.get(..16).unwrap_or(&key));
            match encode_png_within(&heatmap(&pr, &d, &boxes), MAX_HEATMAP_BYTES)? {
                Some(png) => heatmap_path = json!(write_heatmap(&root, rel, name, &png)?),
                None => lims.push(Limitation::new("heatmap_too_big", "The heatmap PNG would pass its size limit, so it wasn't written.")),
            }
        }
        None => lims.push(Limitation::new(
            "heatmap_not_written",
            "No project is open and no heatmap_directory was given, so no heatmap was written (files are only written into a project or a folder you name).",
        )),
    }
    if all.len() > shown.len() {
        lims.push(Limitation::new("regions_cut", format!("{} differing regions were found; the {} largest are listed.", all.len(), shown.len())));
    }

    let summary = format!(
        "{:.0}% similar (SSIM {:.2}, {:.1}% of pixels differ by more than {}, perceptual-hash distance {phash_distance}/64){}.",
        similarity * 100.0,
        ssim,
        over_share * 100.0,
        p.threshold,
        if all.is_empty() { String::new() } else { format!(", {} differing region(s)", all.len()) },
    );
    let result = json!({
        "similarity": round(similarity, 4),
        "components": components,
        "sizes": {"original": {"width": ia.width, "height": ia.height}, "rebuilt": {"width": ib.width, "height": ib.height}, "compared": {"width": w, "height": h}},
        "dimensions_match": (ia.width, ia.height) == (ib.width, ib.height),
        "resize_rule": pr.rule,
        "hashes": {
            "phash": {"original": hex64(pha), "rebuilt": hex64(phb), "distance": phash_distance},
            "dhash": {"original": hex64(dha), "rebuilt": hex64(dhb), "distance": dhash_distance},
        },
        "mean_absolute_error": {"r": round(d.mae[0], 3), "g": round(d.mae[1], 3), "b": round(d.mae[2], 3), "a": round(d.mae[3], 3)},
        "ssim": {"value": round(ssim, 4), "method": "mean SSIM of luma over 8×8 windows, after shrinking so the longer side is at most 512 px"},
        "threshold": p.threshold,
        "differing_pixels": d.over,
        "differing_share": round(over_share, 6),
        "regions": region_json,
        "regions_found": all.len(),
        "heatmap": heatmap_path,
    });
    let subject = Subject { kind: "comparison".into(), sha256: None, name: Some(format!("{} vs {}", pa.name, pb.name)) };
    let ev = EvidenceBuilder::new("image_compare", subject, crate::tools::artifact_tools::env(ctx))
        .params(json!({"original": pa.path, "rebuilt": pb.path, "threshold": p.threshold, "max_regions": max_regions, "original_sha256": pa.sha256, "rebuilt_sha256": pb.sha256}))
        .result(result)
        .summary(summary)
        .confidence(Confidence::Derived)
        .limitations(lims)
        .coverage(Coverage::complete(1))
        .locations([Location::new("path", pa.path.display().to_string()), Location::new("path", pb.path.display().to_string())]);
    Ok(ToolOutput::evidence(ev.build()?))
}
