//! `image_inspect`: what a picture is (format, size, colour, frames, resolution, profile, EXIF
//! summary), its hashes, and what looks wrong with it.

use super::common::{self, Picture, hex64, round};
use super::meta;
use crate::tool::{Ctx, ToolOutput, parse_params};
use crate::tools::static_input::builder;
use craft_anything_evidence::{Authority, Confidence, Coverage, Limitation, Location, ToolError};
use image::{AnimationDecoder, ImageDecoder};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Cursor;

/// The most animation frames counted.
const MAX_FRAMES: usize = 1000;
/// The most frame pixels decoded while counting frames (all frames together).
const MAX_FRAME_PIXELS: u64 = 400_000_000;
/// The most frame durations listed one by one.
const LISTED_DURATIONS: usize = 200;
/// A side longer than this is flagged as huge even when the pixel count is allowed.
const HUGE_SIDE: u32 = 16_384;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectParams {
    /// Absolute path of a PNG, APNG, JPEG, GIF or WebP picture.
    pub path: String,
}

struct Frames {
    count: usize,
    durations_ms: Vec<f64>,
    complete: bool,
    error: Option<String>,
}

fn frames_of(p: &Picture, w: u32, h: u32) -> Option<Frames> {
    let cur = || Cursor::new(&p.bytes[..]);
    let frames: image::Frames<'_> = match p.format? {
        image::ImageFormat::Gif => {
            let mut d = image::codecs::gif::GifDecoder::new(cur()).ok()?;
            d.set_limits(common::limits()).ok()?;
            d.into_frames()
        }
        image::ImageFormat::Png => {
            let d = image::codecs::png::PngDecoder::with_limits(cur(), common::limits()).ok()?;
            if !d.is_apng().ok()? {
                return None;
            }
            d.apng().ok()?.into_frames()
        }
        image::ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(cur()).ok()?;
            if !d.has_animation() {
                return None;
            }
            d.into_frames()
        }
        _ => return None,
    };
    let per_frame = u64::from(w).saturating_mul(u64::from(h)).max(1);
    let budget = (MAX_FRAME_PIXELS / per_frame).max(1) as usize;
    let mut out = Frames { count: 0, durations_ms: Vec::new(), complete: true, error: None };
    for f in frames {
        if out.count >= MAX_FRAMES.min(budget) {
            out.complete = false;
            break;
        }
        match f {
            Ok(f) => {
                let (n, d) = f.delay().numer_denom_ms();
                out.durations_ms.push(if d == 0 { 0.0 } else { f64::from(n) / f64::from(d) });
                out.count += 1;
            }
            Err(e) => {
                out.complete = false;
                out.error = Some(e.to_string());
                break;
            }
        }
    }
    Some(out)
}

pub fn image_inspect(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: InspectParams = parse_params(params)?;
    let pic = common::read(&p.path, "path")?;
    ctx.report(None, format!("Inspecting {}", pic.name));
    let format = pic.format_name();
    let mut reader = image::ImageReader::new(Cursor::new(&pic.bytes[..])).with_guessed_format().map_err(|e| common::unreadable(&pic.name, &e.into()))?;
    reader.limits(common::limits());
    let mut dec = reader.into_decoder().map_err(|e| common::unreadable(&pic.name, &e))?;
    let (w, h) = dec.dimensions();
    let original = dec.original_color_type();
    let alpha_channel = dec.color_type().has_alpha();
    let channels = original.channel_count();
    let bits = original.bits_per_pixel();
    let icc = dec.icc_profile().ok().flatten();
    let exif = dec.exif_metadata().ok().flatten().map(|raw| meta::exif_summary(&raw));
    let mut health = Vec::new();
    let mut lims = Vec::new();
    let flag = |health: &mut Vec<Value>, code: &str, message: String| health.push(json!({"code": code, "message": message}));

    let truncated = meta::truncated(&pic.bytes, format);
    if truncated == Some(true) {
        flag(&mut health, "truncated", format!("The file stops before its {format} end marker: it was cut short or damaged."));
    }
    let fits = common::within_pixels(w, h);
    if !fits || w > HUGE_SIDE || h > HUGE_SIDE {
        flag(&mut health, "huge_dimensions", format!("The header says {w}×{h} pixels, more than most viewers and tools accept."));
    }
    if let Some(o) = exif.as_ref().and_then(|e| e.orientation).filter(|o| (2..=8).contains(o)) {
        flag(
            &mut health,
            "orientation_not_applied",
            format!("EXIF orientation {o} asks viewers to rotate or mirror the picture; the stored pixels (and every measurement here) are not turned."),
        );
    }

    // Pixels: only when the header's size is within the limit.
    let mut pixels = Value::Null;
    let mut hashes = json!({"sha256": pic.sha256});
    let mut alpha_used = Value::Null;
    if !fits {
        lims.push(Limitation::new(
            "pixels_not_decoded",
            format!("The picture is over the {} pixel limit, so its pixels were not decoded: no hashes, alpha use or emptiness check.", common::MAX_PIXELS),
        ));
    } else {
        ctx.cancel.check()?;
        match image::DynamicImage::from_decoder(dec) {
            Ok(img) => {
                let rgba = img.into_rgba8();
                let img = crate::tools::web_common::Image { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() };
                hashes["dhash"] = json!(hex64(common::dhash(&img)));
                hashes["phash"] = json!(hex64(common::phash(&img)));
                let used = img.rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
                alpha_used = json!(used);
                let (share, color) = dominant_share(&img);
                pixels = json!({"dominant_color": color, "dominant_share": round(share, 4), "fully_transparent_share": round(transparent_share(&img), 4)});
                if share >= 0.98 {
                    flag(&mut health, "mostly_empty", format!("{:.1}% of the picture is one colour (or fully transparent).", share * 100.0));
                }
            }
            Err(e) => {
                flag(&mut health, "decode_failed", format!("The pixels couldn't be decoded: {e}"));
                lims.push(Limitation::new("pixels_not_decoded", "The pixels couldn't be decoded, so there are no hashes, alpha use or emptiness check."));
            }
        }
    }

    let frames = if fits { frames_of(&pic, w, h) } else { None };
    let animation = match &frames {
        Some(f) => {
            if !f.complete {
                lims.push(Limitation::new(
                    "frames_partial",
                    format!("Frames were counted up to a limit ({MAX_FRAMES} frames or {MAX_FRAME_PIXELS} decoded pixels) or until a frame failed to decode; the count is a lower bound."),
                ));
            }
            json!({
                "animated": f.count > 1,
                "frames": f.count,
                "frames_complete": f.complete,
                "durations_ms": f.durations_ms.iter().take(LISTED_DURATIONS).map(|d| round(*d, 2)).collect::<Vec<_>>(),
                "durations_listed": f.durations_ms.len().min(LISTED_DURATIONS),
                "total_duration_ms": round(f.durations_ms.iter().sum::<f64>(), 2),
                "frame_error": f.error,
            })
        }
        None => json!({"animated": false, "frames": 1}),
    };

    let dpi = meta::dpi(&pic.bytes, format, exif.as_ref());
    let icc_block = icc.as_ref().map(|b| json!({"bytes": b.len(), "name": meta::icc_name(b)}));
    if exif.as_ref().is_some_and(|e| e.gps_present) {
        lims.push(Limitation::new(
            "gps_withheld",
            "The picture carries GPS location data. Only its presence is reported; the coordinates are never read or shown.",
        ));
    }
    lims.push(Limitation::new(
        "header_facts",
        "Format, size, colour type, profile and EXIF fields are read from the file; hashes and the emptiness check are computed from the first frame's pixels as stored.",
    ));

    let summary = format!(
        "{} {w}×{h}, {:?}{}{}{}.",
        format.to_uppercase(),
        original,
        if animation["animated"] == true { format!(", {} frames", animation["frames"]) } else { String::new() },
        if alpha_used == true { ", uses transparency" } else { "" },
        if health.is_empty() { String::new() } else { format!(", {} issue(s)", health.len()) },
    );
    let result = json!({
        "format": format,
        "file_size": pic.bytes.len(),
        "width": w,
        "height": h,
        "color_type": format!("{original:?}"),
        "channels": channels,
        "bits_per_channel": if channels == 0 { 0 } else { bits / u16::from(channels) },
        "has_alpha_channel": alpha_channel,
        "alpha_used": alpha_used,
        "animation": animation,
        "dpi": dpi,
        "icc_profile": icc_block,
        "exif": exif,
        "hashes": hashes,
        "pixels": pixels,
        "truncated": truncated,
        "health": health,
    });
    let ev = builder(ctx, "image_inspect", pic.subject(), json!({"path": pic.path}))
        .result(result)
        .summary(summary)
        .confidence(Confidence::Observed)
        .authority(Authority::OriginalFiles)
        .limitations(lims)
        .coverage(Coverage::complete(1))
        .location(Location::new("path", pic.path.display().to_string()));
    Ok(ToolOutput::evidence(ev.build()?))
}

/// The share of pixels in the most common colour (5 bits per channel, fully transparent pixels
/// counted as one colour), and that colour.
fn dominant_share(img: &crate::tools::web_common::Image) -> (f64, String) {
    let mut counts = std::collections::HashMap::<u32, u64>::new();
    for px in img.rgba.as_chunks::<4>().0.iter() {
        let key = if px[3] == 0 { u32::MAX } else { (u32::from(px[0] >> 3) << 10) | (u32::from(px[1] >> 3) << 5) | u32::from(px[2] >> 3) };
        *counts.entry(key).or_default() += 1;
    }
    let total = (img.rgba.len() / 4).max(1) as f64;
    let Some((key, n)) = counts.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0))) else { return (0.0, String::new()) };
    let color = if key == u32::MAX {
        "transparent".to_string()
    } else {
        let c = |shift: u32| (((key >> shift) & 31) as u8) << 3 | 4;
        common::hex_rgb([c(10), c(5), c(0)])
    };
    (n as f64 / total, color)
}

fn transparent_share(img: &crate::tools::web_common::Image) -> f64 {
    let n = img.rgba.as_chunks::<4>().0.iter().filter(|px| px[3] == 0).count();
    n as f64 / (img.rgba.len() / 4).max(1) as f64
}
