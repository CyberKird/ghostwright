//! Wavefront OBJ (`v`, `vt`, `vn`, `f`, `l`, `p`, `o`, `g`, `usemtl`, `mtllib`) and the MTL
//! files it names (`newmtl`, `Kd`, `d`/`Tr`, `Pr`, `Pm`, `map_*`), when the caller's resolver
//! can supply them. Faces are fan-triangulated; quads and n-gons are counted before that.

use super::geometry::Geom;
use super::{ExternalRef, IMAGE_HEADER_BYTES, ImageInfo, MAX_EXTERNAL, Material, Model3dReport, Resolver, Severity, TextureSlot, push_capped};
use crate::FormatError;
use std::collections::{BTreeSet, HashMap};

/// Whether text reads like OBJ: several lines that start with OBJ statements.
pub fn looks_like_obj(text: &str) -> bool {
    let hits = text.lines().filter(|l| matches!(l.split_ascii_whitespace().next(), Some("v" | "vt" | "vn" | "f" | "mtllib" | "usemtl"))).count();
    hits >= 3 && text.lines().any(|l| l.starts_with("v "))
}

/// Resolve a 1-based or negative (relative) OBJ index to 0-based; `None` for 0 or junk.
fn index(tok: &str, count: usize) -> Option<i64> {
    let v: i64 = tok.parse().ok()?;
    match v {
        0 => None,
        v if v > 0 => Some(v - 1),
        v => Some(count as i64 + v),
    }
}

struct Corner {
    v: Option<i64>,
    t: Option<i64>,
    n: Option<i64>,
}

pub fn read(b: &[u8], resolve: Option<Resolver<'_>>, r: &mut Model3dReport, g: &mut Geom) -> Result<(), FormatError> {
    let text = String::from_utf8_lossy(b);
    let (mut nv, mut nt, mut nn) = (0usize, 0usize, 0usize);
    let mut objects: BTreeSet<String> = BTreeSet::new();
    let mut libs: Vec<String> = Vec::new();
    let mut uses: Vec<String> = Vec::new();
    let mut current: Option<usize> = None;
    let mut used: BTreeSet<usize> = BTreeSet::new();
    let mut face_mat: Vec<(Option<usize>, bool)> = Vec::new();
    let mut pending: Vec<([i64; 3], Option<[i64; 3]>)> = Vec::new();
    let mut colors = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut w = line.split_ascii_whitespace();
        let Some(word) = w.next() else { continue };
        match word {
            "v" => {
                let vals: Vec<f32> = w.map(|s| s.parse().unwrap_or(f32::NAN)).collect();
                colors |= vals.len() >= 6;
                nv += 1;
                if g.room_for(1) {
                    let p = [vals.first().copied().unwrap_or(f32::NAN), vals.get(1).copied().unwrap_or(f32::NAN), vals.get(2).copied().unwrap_or(f32::NAN)];
                    g.pos.push(p);
                    g.attr_key.push(0);
                }
            }
            "vt" => nt += 1,
            "vn" => {
                nn += 1;
                let vals: Vec<f32> = w.take(3).map(|s| s.parse().unwrap_or(f32::NAN)).collect();
                if g.nrm.len() < super::MAX_VERTICES {
                    g.nrm.push(<[f32; 3]>::try_from(vals.as_slice()).unwrap_or([0.0; 3]));
                }
            }
            "o" | "g" => {
                let name = w.collect::<Vec<_>>().join(" ");
                if !name.is_empty() && objects.len() < super::MAX_LISTED * 64 {
                    objects.insert(name);
                }
            }
            "mtllib" => libs.extend(w.map(str::to_string).take(16)),
            "usemtl" => {
                let name = w.collect::<Vec<_>>().join(" ");
                current = Some(match uses.iter().position(|u| *u == name) {
                    Some(i) => i,
                    None if uses.len() < super::MAX_LISTED => {
                        uses.push(name);
                        uses.len() - 1
                    }
                    None => {
                        r.truncated = true;
                        usize::MAX
                    }
                });
            }
            "l" => r.counts.lines += 1,
            "p" => r.counts.points += 1,
            "f" => {
                let corners: Vec<Corner> = w
                    .map(|tok| {
                        let mut parts = tok.split('/');
                        let v = parts.next().and_then(|s| index(s, nv));
                        let t = parts.next().filter(|s| !s.is_empty()).and_then(|s| index(s, nt));
                        let n = parts.next().filter(|s| !s.is_empty()).and_then(|s| index(s, nn));
                        Corner { v, t, n }
                    })
                    .collect();
                r.counts.faces += 1;
                match corners.len() {
                    0..=2 => {
                        g.bad_indices += 1;
                        continue;
                    }
                    3 => {}
                    4 => r.counts.quads += 1,
                    _ => r.counts.ngons += 1,
                }
                r.counts.triangles += corners.len() as u64 - 2;
                if let Some(m) = current {
                    used.insert(m);
                }
                let has_uv = corners.iter().all(|c| c.t.is_some_and(|t| t >= 0 && (t as usize) < nt));
                face_mat.push((current, has_uv));
                let all_n = corners.iter().all(|c| c.n.is_some());
                if let Some((first, rest)) = corners.split_first() {
                    for pair in rest.windows(2) {
                        let (Some(a), Some(b2)) = (pair.first(), pair.get(1)) else { continue };
                        let v = [first.v.unwrap_or(-1), a.v.unwrap_or(-1), b2.v.unwrap_or(-1)];
                        let n = all_n.then(|| [first.n.unwrap_or(-1), a.n.unwrap_or(-1), b2.n.unwrap_or(-1)]);
                        if pending.len() < super::MAX_TRIANGLES {
                            pending.push((v, n));
                        } else {
                            g.truncated = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let stored = g.pos.len() as i64;
    for (v, n) in pending {
        if v.iter().any(|i| *i < 0 || *i >= nv as i64) {
            g.bad_indices += 1;
            continue;
        }
        if v.iter().any(|i| *i >= stored) {
            continue;
        }
        let n = n.filter(|n| n.iter().all(|i| *i >= 0 && (*i as usize) < g.nrm.len())).map(|n| n.map(|i| i as u32));
        g.push_tri(v.map(|i| i as u32), n);
    }
    r.counts.vertices = nv as u64;
    r.counts.meshes = objects.len().max(usize::from(nv > 0)) as u64;
    r.counts.objects = objects.len() as u64;
    r.counts.primitives = uses.len().max(usize::from(r.counts.faces > 0)) as u64;
    r.attributes.uv_sets = u32::from(nt > 0);
    r.attributes.normals = nn > 0;
    r.attributes.vertex_colors = colors;
    r.format_version = None;

    let lib = read_mtl(&libs, resolve, r);
    for (i, name) in uses.iter().enumerate() {
        let mut m = lib.get(name).cloned().unwrap_or_else(|| Material { name: name.clone(), ..Material::default() });
        m.used = used.contains(&i);
        if !push_capped(&mut r.materials, m) {
            r.truncated = true;
        }
    }
    let mut defined: Vec<&Material> = lib.values().collect();
    defined.sort_by(|a, b| a.name.cmp(&b.name));
    for m in defined {
        if !uses.contains(&m.name) && !push_capped(&mut r.materials, m.clone()) {
            r.truncated = true;
        }
    }
    r.counts.materials = r.materials.len() as u64;
    let undefined: Vec<&String> = uses.iter().filter(|u| !lib.contains_key(*u)).collect();
    if !lib.is_empty() && !undefined.is_empty() {
        r.issue(
            Severity::Warning,
            "undefined_material",
            format!("usemtl names that no MTL file defines: {}.", undefined.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")),
            Some(undefined.len() as u64),
            false,
        );
    }
    let textured: BTreeSet<usize> = uses.iter().enumerate().filter(|(_, n)| lib.get(*n).is_some_and(|m| !m.textures.is_empty())).map(|(i, _)| i).collect();
    let missing = face_mat.iter().filter(|(m, uv)| !uv && m.is_some_and(|m| textured.contains(&m))).count() as u64;
    if missing > 0 {
        r.issue(
            Severity::Error,
            "missing_uvs",
            "Faces use a textured material but have no texture coordinates (vt); the texture can't be placed.",
            Some(missing),
            false,
        );
    }
    Ok(())
}

fn read_mtl(libs: &[String], resolve: Option<Resolver<'_>>, r: &mut Model3dReport) -> HashMap<String, Material> {
    let mut out: HashMap<String, Material> = HashMap::new();
    let mut maps: BTreeSet<String> = BTreeSet::new();
    for lib in libs {
        let got = resolve.and_then(|f| f(lib, MAX_EXTERNAL));
        if !push_capped(&mut r.external_files, ExternalRef { uri: lib.clone(), kind: "mtl", read: got.is_some() }) {
            r.truncated = true;
        }
        let Some(bytes) = got else { continue };
        let text = String::from_utf8_lossy(&bytes);
        let mut cur: Option<String> = None;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut w = line.split_ascii_whitespace();
            let Some(word) = w.next() else { continue };
            let rest: Vec<&str> = w.collect();
            let f = |i: usize| rest.get(i).and_then(|s| s.parse::<f64>().ok());
            if word == "newmtl" {
                let name = rest.join(" ");
                if out.len() < super::MAX_LISTED {
                    out.entry(name.clone()).or_insert_with(|| Material { name: name.clone(), ..Material::default() });
                }
                cur = Some(name);
                continue;
            }
            let Some(m) = cur.as_ref().and_then(|c| out.get_mut(c)) else { continue };
            match word {
                "Kd" => {
                    let a = m.base_color.map_or(1.0, |c| c[3]);
                    m.base_color = Some([f(0).unwrap_or(0.0), f(1).unwrap_or(0.0), f(2).unwrap_or(0.0), a]);
                }
                "d" | "Tr" => {
                    let d = f(0).map(|v| if word == "Tr" { 1.0 - v } else { v }).unwrap_or(1.0);
                    let c = m.base_color.unwrap_or([0.8, 0.8, 0.8, 1.0]);
                    m.base_color = Some([c[0], c[1], c[2], d]);
                    m.alpha_mode = Some(if d < 1.0 { "BLEND".into() } else { "OPAQUE".into() });
                }
                "Pr" => m.roughness = f(0),
                "Pm" => m.metallic = f(0),
                w if w.starts_with("map_") || w == "bump" || w == "norm" || w == "disp" => {
                    if let Some(file) = rest.last() {
                        let slot = match w {
                            "map_Kd" => "diffuse",
                            "map_Bump" | "map_bump" | "bump" | "norm" => "normal",
                            "map_Ks" => "specular",
                            "map_d" => "alpha",
                            "map_Pr" => "roughness",
                            "map_Pm" => "metallic",
                            "map_Ke" => "emissive",
                            "disp" => "displacement",
                            other => other,
                        };
                        m.textures.push(TextureSlot { slot: slot.into(), texture: None, image: None, file: Some((*file).to_string()), uv_set: 0 });
                        maps.insert((*file).to_string());
                    }
                }
                _ => {}
            }
        }
    }
    for file in maps {
        let got = resolve.and_then(|f| f(&file, IMAGE_HEADER_BYTES));
        let mut info = ImageInfo { name: file.clone(), storage: if got.is_some() { "external" } else { "missing" }, ..ImageInfo::default() };
        if let Some((mime, dims)) = got.as_deref().and_then(super::image::probe) {
            info.mime = Some(mime.into());
            info.width = dims.map(|d| d.0);
            info.height = dims.map(|d| d.1);
        }
        if !push_capped(&mut r.external_files, ExternalRef { uri: file, kind: "texture", read: got.is_some() }) || !push_capped(&mut r.images, info) {
            r.truncated = true;
        }
    }
    r.counts.images = r.images.len() as u64;
    r.counts.textures = r.images.len() as u64;
    out
}
