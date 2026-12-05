//! STL, binary (80-byte header, triangle count, 50 bytes per triangle) and ASCII (`solid` ...
//! `facet normal` ... `vertex` ... `endsolid`). A binary file whose header starts with `solid`
//! is told apart by its size: binary when 84 + 50 x count equals the file length.

use super::geometry::Geom;
use super::{Format, Model3dReport, Severity};
use crate::FormatError;

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}
fn f32_at(b: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The STL flavour of `b`, if it is one. `by_name` is true when the file is called `.stl`.
pub fn format_of(b: &[u8], by_name: bool) -> Option<Format> {
    let sized = le32(b, 80).and_then(|n| (n as usize).checked_mul(50)).and_then(|n| n.checked_add(84)).is_some_and(|n| n == b.len());
    if sized {
        return Some(Format::StlBinary);
    }
    let head = String::from_utf8_lossy(b.get(..b.len().min(1024)).unwrap_or(&[])).to_ascii_lowercase();
    let t = head.trim_start();
    if t.starts_with("solid") && (head.contains("facet") || head.contains("endsolid")) {
        return Some(Format::StlAscii);
    }
    (by_name && b.len() >= 84).then_some(Format::StlBinary)
}

pub fn read(b: &[u8], format: Format, r: &mut Model3dReport, g: &mut Geom) -> Result<(), FormatError> {
    r.counts.meshes = 1;
    if format == Format::StlBinary { binary(b, r, g) } else { ascii(b, r, g) }
}

fn push_facet(g: &mut Geom, n: [f32; 3], v: [[f32; 3]; 3]) {
    if !g.room_for(3) || !g.tri_room() {
        return;
    }
    let base = g.pos.len() as u32;
    g.pos.extend_from_slice(&v);
    let nrm = n.iter().all(|c| *c == 0.0);
    let ni = g.nrm.len() as u32;
    g.nrm.push(n);
    // An all-zero facet normal means "compute it from the winding" in STL, so it isn't judged.
    g.push_tri([base, base + 1, base + 2], (!nrm).then_some([ni, ni, ni]));
}

fn binary(b: &[u8], r: &mut Model3dReport, g: &mut Geom) -> Result<(), FormatError> {
    let n = le32(b, 80).ok_or_else(|| FormatError::Truncated("STL header".into()))? as u64;
    let header = b.get(..80).unwrap_or(&[]);
    let text: String = header.iter().take_while(|c| **c != 0).map(|&c| c as char).collect();
    let text = text.trim();
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        r.generator = Some(text.chars().take(80).collect());
    }
    r.format_version = Some("binary".into());
    let fits = (b.len().saturating_sub(84) / 50) as u64;
    if n > fits {
        r.issue(Severity::Error, "count_past_end", format!("The header promises {n} triangles but the file holds only {fits}."), None, false);
    } else if n < fits {
        r.issue(Severity::Info, "trailing_bytes", "The file has bytes after the last triangle the header counts.", None, false);
    }
    let real = n.min(fits);
    r.counts.triangles = real;
    r.counts.vertices = real * 3;
    let mut colored = 0u64;
    for i in 0..real as usize {
        let at = 84 + i * 50;
        let mut vals = [0f32; 12];
        for (k, v) in vals.iter_mut().enumerate() {
            *v = f32_at(b, at + k * 4).unwrap_or(f32::NAN);
        }
        let attr = b.get(at + 48..at + 50).map(|s| u16::from_le_bytes([s.first().copied().unwrap_or(0), s.get(1).copied().unwrap_or(0)])).unwrap_or(0);
        if attr & 0x8000 != 0 {
            colored += 1;
        }
        let v = |k: usize| [vals[k], vals[k + 1], vals[k + 2]];
        push_facet(g, v(0), [v(3), v(6), v(9)]);
        if g.truncated {
            break;
        }
    }
    if colored > 0 || header.windows(6).any(|w| w == b"COLOR=") {
        r.attributes.vertex_colors = true;
        r.note("Per-facet colours are present (a common STL extension using the attribute bytes).");
    }
    r.attributes.normals = true;
    Ok(())
}

fn ascii(b: &[u8], r: &mut Model3dReport, g: &mut Geom) -> Result<(), FormatError> {
    let text = String::from_utf8_lossy(b);
    r.format_version = Some("ASCII".into());
    let mut name_seen = false;
    let mut normal = [0f32; 3];
    let mut corners: Vec<[f32; 3]> = Vec::with_capacity(3);
    let (mut facets, mut bad, mut solids) = (0u64, 0u64, 0u64);
    for line in text.lines() {
        let mut w = line.split_ascii_whitespace();
        let Some(word) = w.next() else { continue };
        match word.to_ascii_lowercase().as_str() {
            "solid" => {
                solids += 1;
                if !name_seen {
                    let name = w.collect::<Vec<_>>().join(" ");
                    if !name.is_empty() {
                        r.generator = Some(name.chars().take(80).collect());
                    }
                    name_seen = true;
                }
            }
            "facet" => {
                let v: Vec<f32> = w.skip(1).take(3).map(|s| s.parse().unwrap_or(f32::NAN)).collect();
                normal = <[f32; 3]>::try_from(v.as_slice()).unwrap_or([0.0; 3]);
                corners.clear();
            }
            "vertex" => {
                let v: Vec<f32> = w.take(3).map(|s| s.parse().unwrap_or(f32::NAN)).collect();
                corners.push(<[f32; 3]>::try_from(v.as_slice()).unwrap_or([f32::NAN; 3]));
            }
            "endfacet" => {
                facets += 1;
                match <[[f32; 3]; 3]>::try_from(corners.as_slice()) {
                    Ok(v) => push_facet(g, normal, v),
                    Err(_) => bad += 1,
                }
                corners.clear();
            }
            _ => {}
        }
    }
    if solids == 0 {
        return Err(FormatError::Malformed("no `solid` line".into()));
    }
    if bad > 0 {
        r.issue(Severity::Error, "malformed_facets", "Facets without exactly three vertices were skipped.", Some(bad), false);
    }
    r.counts.triangles = facets - bad;
    r.counts.vertices = (facets - bad) * 3;
    r.counts.meshes = solids;
    r.attributes.normals = true;
    Ok(())
}
