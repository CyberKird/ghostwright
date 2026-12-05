//! `image_regions`: the layout of a screenshot or design. Content that stands out from the
//! background is grouped into regions; each gets a box, a guess at whether it's text, a place in
//! reading order, and the columns, gutters and margins they line up on. All of it is heuristic.

use super::common::{self, Rect, hex_rgb, round};
use crate::tool::{Ctx, ToolOutput, parse_params};
use crate::tools::static_input::builder;
use crate::tools::web_common::Image;
use craft_anything_evidence::{Authority, Confidence, Coverage, Limitation, Location, ToolError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

/// The longer side of the copy the layout is read on.
const WORK: u32 = 1024;
/// The most regions listed.
const MAX_REGIONS: usize = 300;
/// A region spanning at least this share of the width isn't part of a column.
const SPANNING: f64 = 0.6;

fn d_tolerance() -> u8 {
    28
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegionsParams {
    /// Absolute path of a PNG, JPEG, GIF or WebP screenshot or design.
    pub path: String,
    /// A pixel is content when a channel differs from the background by more than this (0-255,
    /// default 28).
    #[serde(default = "d_tolerance")]
    pub tolerance: u8,
    /// How far apart (in pixels of the original) pieces may be and still form one region, across;
    /// half of it applies up and down. Default: the longer side / 128.
    #[serde(default)]
    pub merge_px: Option<u32>,
}

struct Region {
    rect: Rect,
    pixels: u64,
    edge: u64,
    sum: [u64; 3],
}

impl Region {
    fn fill(&self) -> f64 {
        self.pixels as f64 / (f64::from(self.rect.width()) * f64::from(self.rect.height())).max(1.0)
    }

    fn edge_density(&self) -> f64 {
        self.edge as f64 / self.pixels.max(1) as f64
    }

    /// 0..1, how much the region looks like text: thin strokes (many pixels at an edge), a sparse
    /// box, and a line's shape (wide and short).
    fn text_score(&self, page_h: u32) -> f64 {
        let (w, h) = (f64::from(self.rect.width()), f64::from(self.rect.height()));
        let mut s = 0.0;
        if self.edge_density() >= 0.45 {
            s += 0.4;
        }
        if (0.08..=0.6).contains(&self.fill()) {
            s += 0.3;
        }
        if w / h >= 2.0 || h <= f64::from(page_h) * 0.06 {
            s += 0.3;
        }
        s
    }
}

/// The background: the commonest colour (4 bits per channel) along the picture's edge, averaged.
fn background(img: &Image) -> [f64; 3] {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut buckets = std::collections::BTreeMap::<u16, ([f64; 3], u64)>::new();
    let mut add = |x: usize, y: usize| {
        let o = (y * w + x) * 4;
        if let Some(px) = img.rgba.get(o..o + 4) {
            let c = common::over_white(px);
            let key = c.iter().fold(0u16, |k, v| (k << 4) | ((*v as u16) >> 4));
            let e = buckets.entry(key).or_insert(([0.0; 3], 0));
            for (s, v) in e.0.iter_mut().zip(c) {
                *s += v;
            }
            e.1 += 1;
        }
    };
    for x in 0..w {
        add(x, 0);
        add(x, h - 1);
    }
    for y in 0..h {
        add(0, y);
        add(w - 1, y);
    }
    buckets.into_values().max_by_key(|(_, n)| *n).map_or([255.0; 3], |(s, n)| s.map(|v| v / n.max(1) as f64))
}

/// `mask` grown by `rx` across and `ry` up and down (a box), with running sums so it costs the
/// same whatever the radius.
fn dilate(mask: &[bool], w: usize, h: usize, rx: usize, ry: usize) -> Vec<bool> {
    let mut across = vec![false; mask.len()];
    for y in 0..h {
        let row = &mask[y * w..(y + 1) * w];
        let mut pre = vec![0u32; w + 1];
        for x in 0..w {
            pre[x + 1] = pre[x] + u32::from(row[x]);
        }
        for x in 0..w {
            across[y * w + x] = pre[(x + rx + 1).min(w)] > pre[x.saturating_sub(rx)];
        }
    }
    let mut out = vec![false; mask.len()];
    for x in 0..w {
        let mut pre = vec![0u32; h + 1];
        for y in 0..h {
            pre[y + 1] = pre[y] + u32::from(across[y * w + x]);
        }
        for y in 0..h {
            out[y * w + x] = pre[(y + ry + 1).min(h)] > pre[y.saturating_sub(ry)];
        }
    }
    out
}

/// Covered spans of `[0, len)` by `ranges`, with gaps narrower than `min_gap` closed.
fn spans(ranges: &[(u32, u32)], len: u32, min_gap: u32) -> Vec<(u32, u32)> {
    let mut covered = vec![false; len as usize];
    for (a, b) in ranges {
        for c in covered.iter_mut().take((*b as usize + 1).min(len as usize)).skip(*a as usize) {
            *c = true;
        }
    }
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut start = None;
    for (i, c) in covered.iter().chain(std::iter::once(&false)).enumerate() {
        match (c, start) {
            (true, None) => start = Some(i as u32),
            (false, Some(s)) => {
                let e = i as u32 - 1;
                match out.last_mut() {
                    Some(last) if s - last.1 <= min_gap => last.1 = e,
                    _ => out.push((s, e)),
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Sort indices top to bottom in rows (boxes overlapping vertically by half the smaller height
/// share a row), each row left to right.
fn rows_order(idx: &mut Vec<usize>, rects: &[Rect]) {
    idx.sort_by_key(|i| (rects[*i].y0, rects[*i].x0));
    let mut out = Vec::with_capacity(idx.len());
    let mut row: Vec<usize> = Vec::new();
    let mut row_bottom = 0u32;
    for &i in idx.iter() {
        let r = rects[i];
        let joins = row.last().is_some_and(|&l| {
            let overlap = row_bottom.min(r.y1).saturating_sub(r.y0.max(rects[l].y0));
            overlap * 2 >= r.height().min(rects[l].height())
        });
        if !joins && !row.is_empty() {
            row.sort_by_key(|i| rects[*i].x0);
            out.append(&mut row);
        }
        row_bottom = if joins { row_bottom.max(r.y1) } else { r.y1 };
        row.push(i);
    }
    row.sort_by_key(|i| rects[*i].x0);
    out.append(&mut row);
    *idx = out;
}

pub fn image_regions(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: RegionsParams = parse_params(params)?;
    let pic = common::read(&p.path, "path")?;
    ctx.report(None, format!("Reading the layout of {}", pic.name));
    let full = common::decode(&pic)?;
    let img = common::shrink(&full, WORK);
    ctx.cancel.check()?;
    let (w, h) = (img.width as usize, img.height as usize);
    let bg = background(&img);
    let tol = f64::from(p.tolerance);
    let mask: Vec<bool> = img.rgba.as_chunks::<4>().0.iter().map(|px| common::over_white(px).iter().zip(bg).any(|(c, b)| (c - b).abs() > tol)).collect();
    let scale = f64::from(img.width) / f64::from(full.width.max(1));
    let merge = p.merge_px.map_or_else(|| f64::from(full.width.max(full.height)) / 128.0, f64::from);
    let rx = (merge * scale).round().max(1.0) as usize;
    let ry = (rx / 2).max(1);
    let grown = dilate(&mask, w, h, rx, ry);
    let (label, comps) = common::components(&grown, img.width, img.height);
    ctx.cancel.check()?;

    let mut regs: Vec<Option<Region>> = (0..comps.len()).map(|_| None).collect();
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if !mask[i] {
                continue;
            }
            let Some(slot) = label.get(i).and_then(|l| regs.get_mut((*l as usize).wrapping_sub(1))) else { continue };
            let px = img.rgba.get(i * 4..i * 4 + 4).unwrap_or(&[0, 0, 0, 255]);
            let c = common::over_white(px);
            let at_edge = x == 0 || y == 0 || x + 1 == w || y + 1 == h || !mask[i - 1] || !mask[i + 1] || !mask[i - w] || !mask[i + w];
            let (ux, uy) = (x as u32, y as u32);
            let r = slot.get_or_insert(Region { rect: Rect::at(ux, uy), pixels: 0, edge: 0, sum: [0; 3] });
            r.rect.add(ux, uy);
            r.pixels += 1;
            r.edge += u64::from(at_edge);
            for (s, v) in r.sum.iter_mut().zip(c) {
                *s += v as u64;
            }
        }
    }
    let min_pixels = 6u64;
    let mut regs: Vec<Region> = regs.into_iter().flatten().filter(|r| r.pixels >= min_pixels).collect();
    let found = regs.len();
    regs.sort_by(|a, b| b.pixels.cmp(&a.pixels).then(a.rect.y0.cmp(&b.rect.y0)).then(a.rect.x0.cmp(&b.rect.x0)));
    regs.truncate(MAX_REGIONS);
    let rects: Vec<Rect> = regs.iter().map(|r| r.rect).collect();

    // Columns: what the regions narrower than most of the page cover across.
    let min_gap = ((w as f64) * 0.02).max(4.0) as u32;
    let narrow: Vec<(u32, u32)> = rects.iter().filter(|r| f64::from(r.width()) < SPANNING * w as f64).map(|r| (r.x0, r.x1)).collect();
    let cols = spans(&narrow, img.width, min_gap);
    let col_of = |r: &Rect| {
        if f64::from(r.width()) >= SPANNING * w as f64 {
            return None;
        }
        let cx = (r.x0 + r.x1) / 2;
        cols.iter().position(|(a, b)| (*a..=*b).contains(&cx))
    };

    // Reading order: spanning regions cut the page into sections; in each, columns left to right,
    // each column in rows.
    let mut spanning: Vec<usize> = (0..rects.len()).filter(|i| col_of(&rects[*i]).is_none()).collect();
    spanning.sort_by_key(|i| (rects[*i].y0, rects[*i].x0));
    let section_of = |r: &Rect| spanning.iter().filter(|s| rects[**s].y0 <= (r.y0 + r.y1) / 2).count();
    let mut order = Vec::with_capacity(rects.len());
    for sec in 0..=spanning.len() {
        if sec > 0 {
            order.push(spanning[sec - 1]);
        }
        for c in 0..cols.len() {
            let mut idx: Vec<usize> = (0..rects.len()).filter(|i| col_of(&rects[*i]) == Some(c) && section_of(&rects[*i]) == sec).collect();
            rows_order(&mut idx, &rects);
            order.extend(idx);
        }
    }
    let mut rank = vec![0usize; rects.len()];
    for (n, i) in order.iter().enumerate() {
        rank[*i] = n + 1;
    }

    let (fw, fh) = (full.width, full.height);
    let to_full = |r: &Rect| r.scaled_json(img.width, img.height, fw, fh);
    let s = |v: u32| (f64::from(v) / scale).round() as u32;
    let mut out: Vec<Value> = order
        .iter()
        .map(|&i| {
            let r = &regs[i];
            let score = r.text_score(img.height);
            json!({
                "reading_order": rank[i],
                "box": to_full(&r.rect),
                "column": col_of(&r.rect).map(|c| c + 1),
                "area_share": round(f64::from(r.rect.width()) * f64::from(r.rect.height()) / (w * h) as f64, 4),
                "fill": round(r.fill(), 3),
                "edge_density": round(r.edge_density(), 3),
                "mean_color": hex_rgb(r.sum.map(|v| (v / r.pixels.max(1)) as u8)),
                "text_score": round(score, 2),
                "likely_text": score >= 0.7,
            })
        })
        .collect();
    out.truncate(MAX_REGIONS);

    let grid = if rects.is_empty() {
        Value::Null
    } else {
        let union = rects.iter().skip(1).fold(rects[0], |mut u, r| {
            u.add(r.x0, r.y0);
            u.add(r.x1, r.y1);
            u
        });
        let columns: Vec<Value> = cols.iter().map(|(a, b)| json!({"x": s(*a), "width": s(b - a + 1)})).collect();
        let gutters: Vec<u32> = cols.windows(2).map(|p| s(p[1].0 - p[0].1 - 1)).collect();
        // Left edges three or more regions share (within 2 px of the copy).
        let mut lefts: Vec<u32> = rects.iter().map(|r| r.x0).collect();
        lefts.sort_unstable();
        let mut aligned: Vec<Value> = Vec::new();
        let mut i = 0;
        while i < lefts.len() {
            let j = lefts[i..].iter().take_while(|x| **x <= lefts[i] + 2).count();
            if j >= 3 {
                aligned.push(json!({"x": s(lefts[i]), "regions": j}));
            }
            i += j;
        }
        json!({
            "margins": {"left": s(union.x0), "top": s(union.y0), "right": fw.saturating_sub(s(union.x1 + 1)), "bottom": fh.saturating_sub(s(union.y1 + 1))},
            "columns": columns,
            "gutters": gutters,
            "shared_left_edges": aligned,
        })
    };

    let texts = out.iter().filter(|r| r["likely_text"] == true).count();
    let summary = if rects.is_empty() {
        "No content stands out from the background.".to_string()
    } else {
        {
            let columns = match cols.len() {
                0 => "no columns".to_string(),
                1 => "1 column".to_string(),
                n => format!("{n} columns"),
            };
            format!("{} region(s), {} likely text, {columns}; background {}.", rects.len(), texts, hex_rgb(bg.map(|v| v.round() as u8)))
        }
    };
    let mut lims = vec![
        Limitation::new(
            "heuristic",
            "Regions, text flags, reading order and columns are heuristics from pixels: content is what differs from the commonest edge colour, nearby pieces are merged, text is guessed from thin strokes, sparse boxes and line shape. No text is read and nothing knows the page's real structure.",
        ),
        Limitation::new(
            "sampled_copy",
            format!("The layout is read on a copy whose longer side is at most {WORK} px; boxes are scaled back to the original's pixels."),
        ),
    ];
    if found > MAX_REGIONS {
        lims.push(Limitation::new("regions_cut", format!("{found} regions were found; the {MAX_REGIONS} largest are listed.")));
    }
    let ev = builder(ctx, "image_regions", pic.subject(), json!({"path": pic.path, "tolerance": p.tolerance, "merge_px": p.merge_px}))
        .result(json!({
            "width": fw,
            "height": fh,
            "background": hex_rgb(bg.map(|v| v.round() as u8)),
            "merge": {"across_px": s(rx as u32), "down_px": s(ry as u32)},
            "regions": out,
            "regions_found": found,
            "grid": grid,
        }))
        .summary(summary)
        .confidence(Confidence::Inferred)
        .authority(Authority::OriginalFiles)
        .limitations(lims)
        .coverage(Coverage::complete(1))
        .location(Location::new("path", pic.path.display().to_string()));
    Ok(ToolOutput::evidence(ev.build()?))
}
