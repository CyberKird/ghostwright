//! `image_palette`: the main colours of a picture, a guess at what each is for, their contrast,
//! and the same as design tokens.

use super::common::{self, contrast, hex_rgb, round};
use crate::tool::{Ctx, ToolOutput, parse_params};
use crate::tools::static_input::builder;
use craft_anything_evidence::{Authority, Confidence, Coverage, Limitation, Location, ToolError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

/// The longer side of the copy the colours are counted on.
const WORK: u32 = 160;
/// Pixels more transparent than this are left out.
const MIN_ALPHA: u8 = 128;
const ROUNDS: usize = 12;
/// The share of the frame's edge a colour needs to count as reaching it.
const EDGE_HOLD: f64 = 0.05;
/// Colours whose channels all differ by at most this are one colour (anti-aliasing, compression).
const SAME: f64 = 6.0;

fn d_colors() -> usize {
    6
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PaletteParams {
    /// Absolute path of a PNG, JPEG, GIF or WebP picture.
    pub path: String,
    /// How many colours at most (2-12, default 6). Fewer come back when the picture has fewer.
    #[serde(default = "d_colors")]
    pub colors: usize,
}

/// One colour of the palette while it's being worked out.
struct Swatch {
    rgb: [u8; 3],
    pixels: u64,
    border: u64,
    edge: u64,
}

/// Median cut: split the box with the widest channel range at its median until `k` boxes, then
/// a few rounds of k-means from those centres. Fully deterministic (no random start).
fn cluster(px: &[[u8; 3]], k: usize) -> Vec<[f64; 3]> {
    let mut boxes: Vec<Vec<[u8; 3]>> = vec![px.to_vec()];
    while boxes.len() < k {
        let best = boxes
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let (ch, range) = (0..3)
                    .map(|c| (c, b.iter().map(|p| p[c]).max().unwrap_or(0) - b.iter().map(|p| p[c]).min().unwrap_or(0)))
                    .max_by_key(|(c, r)| (*r, 2 - *c))?;
                (range > 0).then_some((i, ch, range, b.len()))
            })
            .max_by_key(|(i, _, r, n)| (u64::from(*r) * (*n as u64), usize::MAX - i));
        let Some((i, ch, _, _)) = best else { break };
        let mut b = boxes.swap_remove(i);
        b.sort_unstable_by_key(|p| (p[ch], p[(ch + 1) % 3], p[(ch + 2) % 3]));
        let mut mid = b.len() / 2;
        // Never split between equal values, so a flat colour stays in one box.
        let v = b[mid][ch];
        while mid > 0 && b[mid - 1][ch] == v {
            mid -= 1;
        }
        if mid == 0 {
            mid = b.iter().position(|p| p[ch] != v).unwrap_or(b.len());
        }
        let hi = b.split_off(mid);
        boxes.push(b);
        boxes.push(hi);
        boxes.retain(|b| !b.is_empty());
    }
    let mut centres: Vec<[f64; 3]> = boxes.iter().map(|b| mean(b.iter())).collect();
    centres.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    for _ in 0..ROUNDS {
        let mut sums = vec![([0f64; 3], 0u64); centres.len()];
        for p in px {
            let i = nearest(&centres, *p);
            if let Some((s, n)) = sums.get_mut(i) {
                for c in 0..3 {
                    s[c] += f64::from(p[c]);
                }
                *n += 1;
            }
        }
        let next: Vec<[f64; 3]> = sums.iter().zip(&centres).filter(|(s, _)| s.1 > 0).map(|((s, n), _)| s.map(|v| v / *n as f64)).collect();
        if next == centres {
            break;
        }
        centres = next;
    }
    merge_close(px, centres)
}

/// Join colours closer than [`SAME`] on every channel (weighted by their pixels), closest pair
/// first, so near-identical shades don't take two places in the palette.
fn merge_close(px: &[[u8; 3]], mut centres: Vec<[f64; 3]>) -> Vec<[f64; 3]> {
    let mut counts = vec![0u64; centres.len()];
    for p in px {
        if let Some(n) = counts.get_mut(nearest(&centres, *p)) {
            *n += 1;
        }
    }
    loop {
        let gap = |a: &[f64; 3], b: &[f64; 3]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max);
        let pair = (0..centres.len())
            .flat_map(|i| (i + 1..centres.len()).map(move |j| (i, j)))
            .map(|(i, j)| (gap(&centres[i], &centres[j]), i, j))
            .filter(|(g, _, _)| *g <= SAME)
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let Some((_, i, j)) = pair else { break };
        let (ni, nj) = (counts[i] as f64, counts[j] as f64);
        let total = (ni + nj).max(1.0);
        let (a, b) = (centres[i], centres[j]);
        centres[i] = [0, 1, 2].map(|c| (a[c] * ni + b[c] * nj) / total);
        counts[i] += counts[j];
        centres.remove(j);
        counts.remove(j);
    }
    centres
}

fn mean<'a>(it: impl Iterator<Item = &'a [u8; 3]>) -> [f64; 3] {
    let (mut s, mut n) = ([0f64; 3], 0f64);
    for p in it {
        for c in 0..3 {
            s[c] += f64::from(p[c]);
        }
        n += 1.0;
    }
    s.map(|v| v / n.max(1.0))
}

fn nearest(centres: &[[f64; 3]], p: [u8; 3]) -> usize {
    let d = |c: &[f64; 3]| (0..3).map(|i| (c[i] - f64::from(p[i])).powi(2)).sum::<f64>();
    centres.iter().enumerate().min_by(|a, b| d(a.1).total_cmp(&d(b.1)).then(a.0.cmp(&b.0))).map_or(0, |(i, _)| i)
}

fn saturation(c: [u8; 3]) -> f64 {
    let (mx, mn) = (c.iter().max().copied().unwrap_or(0), c.iter().min().copied().unwrap_or(0));
    if mx == 0 { 0.0 } else { f64::from(mx - mn) / f64::from(mx) }
}

pub fn image_palette(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: PaletteParams = parse_params(params)?;
    let k = p.colors.clamp(2, 12);
    let pic = common::read(&p.path, "path")?;
    ctx.report(None, format!("Reading the colours of {}", pic.name));
    let full = common::decode(&pic)?;
    ctx.cancel.check()?;
    let img = common::shrink(&full, WORK);
    let (w, h) = (img.width as usize, img.height as usize);
    let opaque: Vec<[u8; 3]> = img.rgba.as_chunks::<4>().0.iter().filter(|px| px[3] >= MIN_ALPHA).map(|px| [px[0], px[1], px[2]]).collect();
    if opaque.is_empty() {
        return Err(ToolError::invalid(format!("{} is fully transparent: it has no colours to read", pic.name)));
    }
    // The frame's edge is a thin band, so a one pixel outline does not take all of it.
    let margin = (w.min(h) / 32).max(2);
    let centres = cluster(&opaque, k);
    let rgb_of = |c: &[f64; 3]| c.map(|v| v.round().clamp(0.0, 255.0) as u8);
    let mut sw: Vec<Swatch> = centres.iter().map(|c| Swatch { rgb: rgb_of(c), pixels: 0, border: 0, edge: 0 }).collect();
    // Which swatch each pixel belongs to (None: transparent).
    let label: Vec<Option<usize>> =
        img.rgba.as_chunks::<4>().0.iter().map(|px| (px[3] >= MIN_ALPHA).then(|| nearest(&centres, [px[0], px[1], px[2]]))).collect();
    for y in 0..h {
        for x in 0..w {
            let Some(Some(l)) = label.get(y * w + x).copied() else { continue };
            let Some(s) = sw.get_mut(l) else { continue };
            s.pixels += 1;
            if x < margin || y < margin || x + margin >= w || y + margin >= h {
                s.border += 1;
            }
            let other = |nx: usize, ny: usize| label.get(ny * w + nx).copied().flatten().is_some_and(|o| o != l);
            if (x > 0 && other(x - 1, y)) || (x + 1 < w && other(x + 1, y)) || (y > 0 && other(x, y - 1)) || (y + 1 < h && other(x, y + 1)) {
                s.edge += 1;
            }
        }
    }
    sw.retain(|s| s.pixels > 0);
    sw.sort_by(|a, b| b.pixels.cmp(&a.pixels).then(a.rgb.cmp(&b.rgb)));
    let total = opaque.len() as f64;
    let border_total = sw.iter().map(|s| s.border).sum::<u64>().max(1) as f64;

    // Background: the largest colour that reaches the frame's edge in more than a token amount (a
    // thin outline round a dark tile holds most of the edge but is not the background), else the
    // colour that holds most of the edge. `sw` is sorted by area, largest first.
    let reaches_edge = |s: &Swatch| s.border as f64 / border_total >= EDGE_HOLD;
    let bg = sw
        .iter()
        .position(reaches_edge)
        .unwrap_or_else(|| sw.iter().enumerate().max_by(|a, b| a.1.border.cmp(&b.1.border).then(b.0.cmp(&a.0))).map_or(0, |(i, _)| i));
    let bg_rgb = sw.get(bg).map_or([255, 255, 255], |s| s.rgb);
    let roles: Vec<&str> = sw
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let share = s.pixels as f64 / total;
            let edge_ratio = s.edge as f64 / s.pixels.max(1) as f64;
            if i == bg {
                "background"
            } else if edge_ratio >= 0.35 && share < 0.35 && contrast(s.rgb, bg_rgb) >= 3.0 {
                "text"
            } else if saturation(s.rgb) >= 0.35 && share < 0.25 {
                "accent"
            } else {
                "surface"
            }
        })
        .collect();
    let colours: Vec<Value> = sw
        .iter()
        .zip(&roles)
        .map(|(s, role)| {
            json!({
                "hex": hex_rgb(s.rgb),
                "rgb": s.rgb,
                "share": round(s.pixels as f64 / total, 4),
                "border_share": round(s.border as f64 / border_total, 4),
                "edge_ratio": round(s.edge as f64 / s.pixels.max(1) as f64, 4),
                "role": role,
            })
        })
        .collect();

    // Contrast of every other colour on the background, best first.
    let mut pairs: Vec<Value> = sw
        .iter()
        .zip(&roles)
        .enumerate()
        .filter(|(i, _)| *i != bg)
        .map(|(_, (s, role))| {
            let r = contrast(s.rgb, bg_rgb);
            json!({
                "foreground": hex_rgb(s.rgb),
                "background": hex_rgb(bg_rgb),
                "foreground_role": role,
                "ratio": round(r, 2),
                "aa_normal_text": r >= 4.5,
                "aa_large_text": r >= 3.0,
                "aaa_normal_text": r >= 7.0,
            })
        })
        .collect();
    pairs.sort_by(|a, b| b["ratio"].as_f64().unwrap_or(0.0).total_cmp(&a["ratio"].as_f64().unwrap_or(0.0)));

    // Design tokens: one name per role, numbered when a role repeats.
    let mut tokens = serde_json::Map::new();
    for (s, role) in sw.iter().zip(&roles) {
        let n = (1..).find(|n| !tokens.contains_key(&token_name(role, *n))).unwrap_or(1);
        tokens.insert(token_name(role, n), json!(hex_rgb(s.rgb)));
    }

    let summary = format!(
        "{} main colour(s); background {} ({:.0}%){}.",
        sw.len(),
        hex_rgb(bg_rgb),
        sw.get(bg).map_or(0.0, |s| s.pixels as f64 / total * 100.0),
        pairs.first().map_or(String::new(), |p| format!(", strongest contrast {}:1", p["ratio"])),
    );
    let lims = vec![
        Limitation::new(
            "sampled_copy",
            format!(
                "Colours are counted on a copy whose longer side is at most {WORK} px (area average), so anti-aliased edges blend into nearby colours and tiny details may not get their own colour."
            ),
        ),
        Limitation::new(
            "roles_heuristic",
            "Roles are a heuristic: background is the colour holding most of the picture's edge; text is a colour mostly made of thin shapes (many pixels next to another colour) that contrasts at least 3:1 with the background; accent is a saturated colour covering little area. Check them by eye.",
        ),
        Limitation::new("transparent_skipped", format!("Pixels with alpha below {MIN_ALPHA} are left out of the counts.")),
    ];
    let ev = builder(ctx, "image_palette", pic.subject(), json!({"path": pic.path, "colors": k}))
        .result(json!({
            "width": full.width,
            "height": full.height,
            "sampled": {"width": img.width, "height": img.height},
            "method": "median cut, then k-means (deterministic, no random start) in RGB",
            "colors": colours,
            "contrast": pairs,
            "tokens": tokens,
        }))
        .summary(summary)
        .confidence(Confidence::Inferred)
        .authority(Authority::OriginalFiles)
        .limitations(lims)
        .coverage(Coverage::complete(1))
        .location(Location::new("path", pic.path.display().to_string()));
    Ok(ToolOutput::evidence(ev.build()?))
}

fn token_name(role: &str, n: usize) -> String {
    if n == 1 { format!("color.{role}") } else { format!("color.{role}-{n}") }
}

/// Colours of `img` for tests: the hex codes found.
#[cfg(test)]
pub(super) fn hexes(img: &crate::tools::web_common::Image, k: usize) -> Vec<String> {
    let px: Vec<[u8; 3]> = img.rgba.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect();
    cluster(&px, k).iter().map(|c| hex_rgb(c.map(|v| v.round() as u8))).collect()
}
