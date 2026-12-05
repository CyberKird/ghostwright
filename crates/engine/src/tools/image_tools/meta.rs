//! What a picture file says about itself besides its pixels: a short EXIF summary (read with a
//! small, bounded TIFF walk, never printing GPS values), the ICC profile's name, the stored
//! resolution and whether the file ends where its format says it should.

use serde::Serialize;

/// The most IFD entries read in one directory, and the most directories followed.
const MAX_ENTRIES: usize = 512;
const MAX_IFDS: usize = 4;
/// The longest text value kept.
const MAX_TEXT: usize = 128;

/// The EXIF fields worth showing. GPS is reported as present or not; its values are never read.
#[derive(Debug, Default, Serialize, PartialEq)]
pub struct ExifSummary {
    pub make: Option<String>,
    pub model: Option<String>,
    pub software: Option<String>,
    pub date_taken: Option<String>,
    pub date_modified: Option<String>,
    /// The TIFF orientation tag (1 = as stored, 2..8 = mirrored and/or rotated).
    pub orientation: Option<u16>,
    pub x_resolution: Option<f64>,
    pub y_resolution: Option<f64>,
    /// 2 = inches, 3 = centimetres.
    pub resolution_unit: Option<u16>,
    pub gps_present: bool,
    pub entries_read: usize,
    /// Parts that couldn't be read (out of range offsets, too many entries).
    pub notes: Vec<String>,
}

struct Tiff<'a> {
    d: &'a [u8],
    le: bool,
}

impl Tiff<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        let b: [u8; 2] = self.d.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let b: [u8; 4] = self.d.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }

    /// An entry's value bytes: inline when 4 bytes or fewer, else at the offset it holds.
    fn value(&self, entry: usize, kind: u16, count: u32) -> Option<&[u8]> {
        let size = match kind {
            1 | 2 | 6 | 7 => 1usize,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        };
        let len = size.checked_mul(count as usize)?;
        let at = if len <= 4 { entry + 8 } else { self.u32(entry + 8)? as usize };
        self.d.get(at..at.checked_add(len)?)
    }

    fn text(&self, entry: usize, kind: u16, count: u32) -> Option<String> {
        let v = self.value(entry, kind, count)?;
        let v = v.split(|b| *b == 0).next().unwrap_or(&[]);
        let s: String = String::from_utf8_lossy(v).chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect();
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    fn rational(&self, entry: usize, kind: u16) -> Option<f64> {
        let v = self.value(entry, kind, 1)?;
        let t = Tiff { d: v, le: self.le };
        let (n, d) = (t.u32(0)?, t.u32(4)?);
        (d != 0).then(|| f64::from(n) / f64::from(d))
    }
}

/// Summarise an EXIF block (a TIFF structure, optionally after `Exif\0\0`).
pub fn exif_summary(raw: &[u8]) -> ExifSummary {
    let mut s = ExifSummary::default();
    let d = raw.strip_prefix(b"Exif\0\0").unwrap_or(raw);
    let le = match d.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => {
            s.notes.push("the EXIF block doesn't start with a TIFF header".into());
            return s;
        }
    };
    let t = Tiff { d, le };
    if t.u16(2) != Some(42) {
        s.notes.push("the EXIF block's TIFF header is malformed".into());
        return s;
    }
    let mut queue: Vec<usize> = t.u32(4).map(|o| o as usize).into_iter().collect();
    let mut seen = Vec::new();
    while let Some(ifd) = queue.pop() {
        if seen.contains(&ifd) || seen.len() >= MAX_IFDS {
            continue;
        }
        seen.push(ifd);
        let Some(n) = t.u16(ifd) else {
            s.notes.push(format!("an EXIF directory at offset {ifd} is outside the block"));
            continue;
        };
        if usize::from(n) > MAX_ENTRIES {
            s.notes.push(format!("an EXIF directory claims {n} entries; only {MAX_ENTRIES} were read"));
        }
        for i in 0..usize::from(n).min(MAX_ENTRIES) {
            let e = ifd + 2 + i * 12;
            let (Some(tag), Some(kind), Some(count)) = (t.u16(e), t.u16(e + 2), t.u32(e + 4)) else {
                s.notes.push("an EXIF directory runs past the end of the block".into());
                break;
            };
            s.entries_read += 1;
            match tag {
                0x010f => s.make = t.text(e, kind, count),
                0x0110 => s.model = t.text(e, kind, count),
                0x0131 => s.software = t.text(e, kind, count),
                0x0132 => s.date_modified = t.text(e, kind, count),
                0x9003 => s.date_taken = t.text(e, kind, count),
                0x0112 => s.orientation = t.value(e, kind, 1).and_then(|v| Tiff { d: v, le }.u16(0)),
                0x011a => s.x_resolution = t.rational(e, kind),
                0x011b => s.y_resolution = t.rational(e, kind),
                0x0128 => s.resolution_unit = t.value(e, kind, 1).and_then(|v| Tiff { d: v, le }.u16(0)),
                // The GPS directory's presence only: its values are never read.
                0x8825 => s.gps_present = true,
                0x8769 => queue.extend(t.u32(e + 8).map(|o| o as usize)),
                _ => {}
            }
        }
    }
    s
}

/// The profile description of an ICC profile (`desc` tag, v2 text or v4 `mluc`).
pub fn icc_name(icc: &[u8]) -> Option<String> {
    let be32 = |at: usize| icc.get(at..at.checked_add(4)?).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
    let count = be32(128)? as usize;
    for i in 0..count.min(256) {
        let e = 132 + i * 12;
        if icc.get(e..e + 4)? != b"desc" {
            continue;
        }
        let (off, len) = (be32(e + 4)? as usize, be32(e + 8)? as usize);
        let tag = icc.get(off..off.checked_add(len)?)?;
        let text = match tag.get(..4)? {
            b"desc" => {
                let n = tag.get(8..12).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes)? as usize;
                let raw = tag.get(12..12usize.checked_add(n)?)?;
                String::from_utf8_lossy(raw.split(|b| *b == 0).next().unwrap_or(&[])).into_owned()
            }
            b"mluc" => {
                let (rlen, roff) = (
                    tag.get(20..24).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes)? as usize,
                    tag.get(24..28).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes)? as usize,
                );
                let raw = tag.get(roff..roff.checked_add(rlen)?)?;
                let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
                String::from_utf16_lossy(&units)
            }
            _ => return None,
        };
        let text: String = text.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect();
        let text = text.trim().to_string();
        return (!text.is_empty()).then_some(text);
    }
    None
}

/// Stored resolution in dots per inch, with where it was read.
#[derive(Debug, Serialize, PartialEq)]
pub struct Dpi {
    pub x: f64,
    pub y: f64,
    pub source: &'static str,
}

/// A PNG chunk: its type and data.
pub type Chunk<'a> = ([u8; 4], &'a [u8]);

/// A PNG's chunks in order (type, data), stopping at the end, at IEND or at a chunk that runs past
/// the end. The flag says whether IEND was reached.
pub fn png_chunks(b: &[u8]) -> (Vec<Chunk<'_>>, bool) {
    let mut out = Vec::new();
    let mut at = 8usize;
    while out.len() < 100_000 {
        let Some(len) = b.get(at..at + 4).and_then(|x| x.try_into().ok()).map(u32::from_be_bytes) else { break };
        let Some(kind) = b.get(at + 4..at + 8).and_then(|x| <[u8; 4]>::try_from(x).ok()) else { break };
        let Some(data) = (at + 8).checked_add(len as usize).and_then(|end| b.get(at + 8..end)) else { break };
        out.push((kind, data));
        if &kind == b"IEND" {
            return (out, true);
        }
        at = at + 12 + len as usize;
    }
    (out, false)
}

/// The stored resolution: PNG `pHYs`, JPEG JFIF density, else the EXIF resolution.
pub fn dpi(bytes: &[u8], format: &str, exif: Option<&ExifSummary>) -> Option<Dpi> {
    match format {
        "png" => {
            let (chunks, _) = png_chunks(bytes);
            if let Some((_, d)) = chunks.iter().find(|(k, _)| k == b"pHYs")
                && d.get(8) == Some(&1)
            {
                let ppm = |at: usize| d.get(at..at + 4).and_then(|x| x.try_into().ok()).map(u32::from_be_bytes).map(f64::from);
                return Some(Dpi { x: (ppm(0)? * 0.0254 * 10.0).round() / 10.0, y: (ppm(4)? * 0.0254 * 10.0).round() / 10.0, source: "png pHYs" });
            }
        }
        "jpeg" if bytes.get(2..4) == Some(&[0xff, 0xe0]) && bytes.get(6..11) == Some(b"JFIF\0") => {
            let unit = *bytes.get(13)?;
            let v = |at: usize| bytes.get(at..at + 2).map(|x| f64::from(u16::from_be_bytes([x[0], x[1]])));
            let (x, y) = (v(14)?, v(16)?);
            match unit {
                1 => return Some(Dpi { x, y, source: "jpeg JFIF" }),
                2 => return Some(Dpi { x: (x * 2.54 * 10.0).round() / 10.0, y: (y * 2.54 * 10.0).round() / 10.0, source: "jpeg JFIF" }),
                _ => {}
            }
        }
        _ => {}
    }
    let e = exif?;
    let f = match e.resolution_unit.unwrap_or(2) {
        2 => 1.0,
        3 => 2.54,
        _ => return None,
    };
    Some(Dpi { x: e.x_resolution? * f, y: e.y_resolution.or(e.x_resolution)? * f, source: "exif" })
}

/// Whether the file stops before its format's end marker (PNG IEND, JPEG EOI, GIF trailer).
/// None when the format has no marker this checks.
pub fn truncated(bytes: &[u8], format: &str) -> Option<bool> {
    match format {
        "png" => Some(!png_chunks(bytes).1),
        // Trailing padding after EOI is common; look for EOI near the end.
        "jpeg" => Some(!bytes.get(bytes.len().saturating_sub(4096)..).unwrap_or(bytes).windows(2).any(|w| w == [0xff, 0xd9])),
        "gif" => Some(bytes.iter().rev().find(|b| **b != 0) != Some(&0x3b)),
        "webp" => {
            let declared = bytes.get(4..8).and_then(|x| x.try_into().ok()).map(u32::from_le_bytes)?;
            Some((bytes.len() as u64) < u64::from(declared) + 8)
        }
        _ => None,
    }
}

/// A small little-endian TIFF (EXIF) block: make "Cam", orientation 6 and a GPS pointer whose
/// target is never read.
#[cfg(test)]
pub(super) fn sample_tiff() -> Vec<u8> {
    let entry = |tag: u16, kind: u16, count: u32, value: u32| {
        [tag.to_le_bytes().to_vec(), kind.to_le_bytes().to_vec(), count.to_le_bytes().to_vec(), value.to_le_bytes().to_vec()].concat()
    };
    let mut d = b"II".to_vec();
    d.extend(42u16.to_le_bytes());
    d.extend(8u32.to_le_bytes());
    d.extend(3u16.to_le_bytes());
    d.extend(entry(0x010f, 2, 4, u32::from_le_bytes(*b"Cam\0")));
    d.extend(entry(0x0112, 3, 1, 6));
    d.extend(entry(0x8825, 4, 1, 999_999));
    d.extend(0u32.to_le_bytes());
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exif_summary_reads_fields_and_only_the_presence_of_gps() {
        let s = exif_summary(&[&b"Exif\0\0"[..], &sample_tiff()].concat());
        assert_eq!(s.make.as_deref(), Some("Cam"));
        assert_eq!(s.orientation, Some(6));
        assert!(s.gps_present);
        assert!(s.notes.is_empty(), "{:?}", s.notes);
    }

    #[test]
    fn hostile_metadata_does_not_panic() {
        let mut big = sample_tiff();
        big[8] = 0xff;
        big[9] = 0xff;
        for raw in [&b""[..], b"Exif\0\0", b"II*\0\xff\xff\xff\xff", b"MM\0*\0\0\0\x08\xff\xff", &big] {
            let _ = exif_summary(raw);
        }
        for icc in [&b""[..], &[0xffu8; 140][..], &[0u8; 300][..]] {
            let _ = icc_name(icc);
        }
        for b in [&b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffIHDR"[..], b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01", b"RIFF\xff\xff\xff\xffWEBP"] {
            for f in ["png", "jpeg", "webp", "gif"] {
                let _ = truncated(b, f);
                let _ = dpi(b, f, None);
            }
        }
    }
}
