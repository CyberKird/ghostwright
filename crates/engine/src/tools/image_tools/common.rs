//! Reading a picture with limits, decoding it to RGBA, and the small measurements every image tool
//! shares: luminance, perceptual hashes and WCAG contrast.

use crate::tools::web_common::{Image, resize};
use craft_anything_evidence::{ErrorCode, Subject, ToolError};
use std::io::Cursor;
use std::path::PathBuf;

/// The largest picture file read (bytes).
pub const MAX_FILE_BYTES: u64 = 128 << 20;
/// The most pixels decoded into memory (64 megapixels, 256 MiB as RGBA). Bigger pictures are
/// refused from their header, before any pixel memory is reserved.
pub const MAX_PIXELS: u64 = 64_000_000;
/// The most bytes any one decode may reserve.
pub const MAX_ALLOC: u64 = 320 << 20;

/// A picture file read from disk (not decoded yet).
pub struct Picture {
    pub bytes: Vec<u8>,
    pub path: PathBuf,
    pub name: String,
    pub sha256: String,
    pub format: Option<image::ImageFormat>,
}

impl Picture {
    pub fn subject(&self) -> Subject {
        Subject { kind: "file".into(), sha256: Some(self.sha256.clone()), name: Some(self.name.clone()) }
    }

    /// The format's short name (`png`, `jpeg`, `gif`, `webp`), or `unknown`.
    pub fn format_name(&self) -> &'static str {
        match self.format {
            Some(image::ImageFormat::Png) => "png",
            Some(image::ImageFormat::Jpeg) => "jpeg",
            Some(image::ImageFormat::Gif) => "gif",
            Some(image::ImageFormat::WebP) => "webp",
            Some(_) => "other",
            None => "unknown",
        }
    }
}

/// Read one absolute picture path (a regular file, at most [`MAX_FILE_BYTES`]).
pub fn read(path: &str, what: &str) -> Result<Picture, ToolError> {
    let pb = crate::tools::artifact_tools::abs_path(path, what)?;
    let bytes = craft_anything_platform::fs::read_file_capped(&pb, MAX_FILE_BYTES)?;
    let name = pb.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    let sha256 = craft_anything_evidence::sha256_hex(&bytes);
    let format = image::guess_format(&bytes).ok();
    Ok(Picture { bytes, path: pb, name, sha256, format })
}

/// The decode limits every image tool uses.
pub fn limits() -> image::Limits {
    let mut l = image::Limits::default();
    l.max_alloc = Some(MAX_ALLOC);
    l
}

/// Whether a `w`×`h` picture is within [`MAX_PIXELS`].
pub fn within_pixels(w: u32, h: u32) -> bool {
    u64::from(w).saturating_mul(u64::from(h)) <= MAX_PIXELS
}

/// The error for a picture over the pixel limit.
pub fn too_many_pixels(w: u32, h: u32) -> ToolError {
    ToolError::new(ErrorCode::OverLimit, format!("the picture says it is {w}×{h} pixels; the limit is {MAX_PIXELS} pixels, so it was not decoded"))
        .with_remediation("Use a smaller copy of the picture. image_inspect still reads its header.")
}

/// An unreadable picture as a tool error.
pub fn unreadable(name: &str, e: &image::ImageError) -> ToolError {
    ToolError::new(ErrorCode::GarbledOutput, format!("{name} isn't a readable PNG, JPEG, GIF or WebP picture: {e}"))
        .with_remediation("Check the file is complete; image_inspect reports what its header says.")
}

/// Decode the first frame to 8-bit RGBA. The size is checked from the header before any pixel is
/// decoded. EXIF orientation is not applied: pixels are as stored.
pub fn decode(p: &Picture) -> Result<Image, ToolError> {
    let mut reader = image::ImageReader::new(Cursor::new(&p.bytes[..])).with_guessed_format().map_err(|e| unreadable(&p.name, &e.into()))?;
    reader.limits(limits());
    let decoder = reader.into_decoder().map_err(|e| unreadable(&p.name, &e))?;
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    if !within_pixels(w, h) {
        return Err(too_many_pixels(w, h));
    }
    if w == 0 || h == 0 {
        return Err(ToolError::new(ErrorCode::GarbledOutput, format!("{} has no pixels ({w}×{h})", p.name)));
    }
    let img = image::DynamicImage::from_decoder(decoder).map_err(|e| unreadable(&p.name, &e))?.into_rgba8();
    Ok(Image { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

/// A copy whose longer side is at most `max` (area average), or a copy at the same size.
pub fn shrink(img: &Image, max: u32) -> Image {
    let long = img.width.max(img.height);
    if long <= max {
        return Image { width: img.width, height: img.height, rgba: img.rgba.clone() };
    }
    let (w, h) = scaled(img.width, img.height, max);
    resize(img, w, h)
}

/// `w`×`h` scaled so its longer side is `max`, at least 1×1.
pub fn scaled(w: u32, h: u32, max: u32) -> (u32, u32) {
    let long = w.max(h).max(1);
    let f = |v: u32| ((u64::from(v) * u64::from(max)).div_ceil(u64::from(long)) as u32).max(1);
    (f(w), f(h))
}

/// Pixel `i`'s RGB composited over white (transparent parts read as the page they would sit on).
pub fn over_white(px: &[u8]) -> [f64; 3] {
    let a = f64::from(px.get(3).copied().unwrap_or(255)) / 255.0;
    let c = |i: usize| f64::from(px.get(i).copied().unwrap_or(0)) * a + 255.0 * (1.0 - a);
    [c(0), c(1), c(2)]
}

/// Rec. 601 luma (0..255) of a pixel over white.
pub fn luma(px: &[u8]) -> f64 {
    let [r, g, b] = over_white(px);
    0.299 * r + 0.587 * g + 0.114 * b
}

/// The luma plane of `img`.
pub fn luma_plane(img: &Image) -> Vec<f64> {
    img.rgba.as_chunks::<4>().0.iter().map(|px| luma(px)).collect()
}

/// dHash: 9×8 area-averaged luma, one bit per horizontal neighbour pair (left brighter than
/// right is 1), 64 bits as hex.
pub fn dhash(img: &Image) -> u64 {
    let small = resize(img, 9, 8);
    let l = luma_plane(&small);
    let mut bits = 0u64;
    for y in 0..8usize {
        for x in 0..8usize {
            let (a, b) = (l.get(y * 9 + x).copied().unwrap_or(0.0), l.get(y * 9 + x + 1).copied().unwrap_or(0.0));
            bits = (bits << 1) | u64::from(a > b);
        }
    }
    bits
}

/// pHash: 32×32 area-averaged luma, a 2-D DCT-II, the 8×8 lowest frequencies; a bit is 1 when
/// its coefficient is above the median of the 63 non-DC ones. 64 bits.
pub fn phash(img: &Image) -> u64 {
    const N: usize = 32;
    let small = resize(img, N as u32, N as u32);
    let l = luma_plane(&small);
    let cos: Vec<f64> = (0..8 * N).map(|i| (std::f64::consts::PI * (i / N) as f64 * (2.0 * (i % N) as f64 + 1.0) / (2.0 * N as f64)).cos()).collect();
    let c = |u: usize, x: usize| cos.get(u * N + x).copied().unwrap_or(0.0);
    // Rows first (8 frequencies per row), then columns.
    let mut rows = vec![0f64; N * 8];
    for y in 0..N {
        for u in 0..8 {
            rows[y * 8 + u] = (0..N).map(|x| l.get(y * N + x).copied().unwrap_or(0.0) * c(u, x)).sum();
        }
    }
    let mut coef = [0f64; 64];
    for v in 0..8 {
        for u in 0..8 {
            coef[v * 8 + u] = (0..N).map(|y| rows[y * 8 + u] * c(v, y)).sum();
        }
    }
    let mut rest: Vec<f64> = coef.iter().skip(1).copied().collect();
    rest.sort_by(f64::total_cmp);
    let median = (rest[31] + rest[32]) / 2.0;
    coef.iter().fold(0u64, |bits, v| (bits << 1) | u64::from(*v > median))
}

/// A 64-bit hash as 16 hex digits.
pub fn hex64(v: u64) -> String {
    format!("{v:016x}")
}

/// sRGB relative luminance (WCAG 2.x) of an 8-bit colour.
pub fn relative_luminance(rgb: [u8; 3]) -> f64 {
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

/// WCAG contrast ratio (1..21) between two colours; the same either way round.
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// `#rrggbb`.
pub fn hex_rgb(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Round to `places` decimals, for stable output.
pub fn round(v: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (v * f).round() / f
}

/// A pixel rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl Rect {
    pub fn at(x: u32, y: u32) -> Rect {
        Rect { x0: x, y0: y, x1: x, y1: y }
    }

    pub fn add(&mut self, x: u32, y: u32) {
        self.x0 = self.x0.min(x);
        self.y0 = self.y0.min(y);
        self.x1 = self.x1.max(x);
        self.y1 = self.y1.max(y);
    }

    pub fn width(&self) -> u32 {
        self.x1 - self.x0 + 1
    }

    pub fn height(&self) -> u32 {
        self.y1 - self.y0 + 1
    }

    /// This rectangle (in a `from_w`×`from_h` grid) in a `to_w`×`to_h` picture's pixels, as JSON.
    pub fn scaled_json(&self, from_w: u32, from_h: u32, to_w: u32, to_h: u32) -> serde_json::Value {
        let sx = |v: u32| (u64::from(v) * u64::from(to_w) / u64::from(from_w.max(1))) as u32;
        let sy = |v: u32| (u64::from(v) * u64::from(to_h) / u64::from(from_h.max(1))) as u32;
        let (x, y) = (sx(self.x0), sy(self.y0));
        let (r, b) = (sx(self.x1 + 1).max(x + 1).min(to_w), sy(self.y1 + 1).max(y + 1).min(to_h));
        serde_json::json!({"x": x, "y": y, "width": r.saturating_sub(x), "height": b.saturating_sub(y)})
    }
}

/// Connected components of `mask` (`w`×`h`, 8-neighbour), each as its bounding box and size, in
/// scan order. Iterative, so a huge component can't overflow the stack.
pub fn components(mask: &[bool], w: u32, h: u32) -> (Vec<u32>, Vec<(Rect, u64)>) {
    let (wu, hu) = (w as usize, h as usize);
    let mut label = vec![0u32; wu.saturating_mul(hu)];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..label.len() {
        if !mask.get(start).copied().unwrap_or(false) || label[start] != 0 {
            continue;
        }
        let id = out.len() as u32 + 1;
        let (sx, sy) = ((start % wu) as u32, (start / wu) as u32);
        let mut rect = Rect::at(sx, sy);
        let mut n = 0u64;
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            n += 1;
            let (x, y) = ((i % wu) as i64, (i / wu) as i64);
            rect.add(x as u32, y as u32);
            for dy in -1..=1i64 {
                for dx in -1..=1i64 {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= wu as i64 || ny >= hu as i64 {
                        continue;
                    }
                    let j = ny as usize * wu + nx as usize;
                    if mask.get(j).copied().unwrap_or(false) && label[j] == 0 {
                        label[j] = id;
                        stack.push(j);
                    }
                }
            }
        }
        out.push((rect, n));
    }
    (label, out)
}
