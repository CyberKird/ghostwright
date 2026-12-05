//! PLY (Stanford polygon files): the text header (`format`, `comment`, `element`, `property`)
//! and the body in ASCII, binary little endian or binary big endian. Vertex positions, normals,
//! colours and texture coordinates and the face index lists are read; other elements are
//! skipped by their declared sizes.

use super::geometry::{Geom, attr_hash};
use super::{ExternalRef, Format, IMAGE_HEADER_BYTES, ImageInfo, Model3dReport, Resolver, Severity, TextureSlot, push_capped};
use crate::FormatError;

const MAX_HEADER: usize = 64 << 10;
const MAX_ELEMENTS: usize = 64;
const MAX_PROPERTIES: usize = 256;
/// Most indices in one face list.
const MAX_FACE_SIDES: u64 = 1024;

pub fn format_of(b: &[u8]) -> Option<Format> {
    let head = String::from_utf8_lossy(b.get(..b.len().min(512)).unwrap_or(&[]));
    let line = head.lines().find(|l| l.trim_start().starts_with("format"))?;
    match line.split_ascii_whitespace().nth(1)? {
        "ascii" => Some(Format::PlyAscii),
        "binary_little_endian" => Some(Format::PlyBinaryLe),
        "binary_big_endian" => Some(Format::PlyBinaryBe),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Ty {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Ty {
    fn parse(s: &str) -> Option<Ty> {
        Some(match s {
            "char" | "int8" => Ty::I8,
            "uchar" | "uint8" => Ty::U8,
            "short" | "int16" => Ty::I16,
            "ushort" | "uint16" => Ty::U16,
            "int" | "int32" => Ty::I32,
            "uint" | "uint32" => Ty::U32,
            "float" | "float32" => Ty::F32,
            "double" | "float64" => Ty::F64,
            _ => return None,
        })
    }
    fn size(self) -> usize {
        match self {
            Ty::I8 | Ty::U8 => 1,
            Ty::I16 | Ty::U16 => 2,
            Ty::I32 | Ty::U32 | Ty::F32 => 4,
            Ty::F64 => 8,
        }
    }
}

struct Prop {
    name: String,
    ty: Ty,
    /// The count type of a list property.
    list: Option<Ty>,
}

struct Element {
    name: String,
    count: u64,
    props: Vec<Prop>,
}

/// Reads values from the body, one at a time, in any of the three encodings.
struct Body<'a> {
    b: &'a [u8],
    at: usize,
    format: Format,
    tokens: std::str::SplitAsciiWhitespace<'a>,
}

impl Body<'_> {
    fn value(&mut self, ty: Ty) -> Option<f64> {
        if self.format == Format::PlyAscii {
            return self.tokens.next()?.parse().ok();
        }
        let s = self.b.get(self.at..self.at.checked_add(ty.size())?)?;
        self.at += ty.size();
        let le = self.format == Format::PlyBinaryLe;
        macro_rules! num {
            ($t:ty) => {{
                let a = s.try_into().ok()?;
                f64::from(if le { <$t>::from_le_bytes(a) } else { <$t>::from_be_bytes(a) })
            }};
        }
        Some(match ty {
            Ty::I8 => num!(i8),
            Ty::U8 => num!(u8),
            Ty::I16 => num!(i16),
            Ty::U16 => num!(u16),
            Ty::I32 => num!(i32),
            Ty::U32 => num!(u32),
            Ty::F32 => num!(f32),
            Ty::F64 => {
                let a = s.try_into().ok()?;
                if le { f64::from_le_bytes(a) } else { f64::from_be_bytes(a) }
            }
        })
    }
}

fn header(b: &[u8], r: &mut Model3dReport) -> Result<(Vec<Element>, usize, Vec<String>), FormatError> {
    let scan = b.get(..b.len().min(MAX_HEADER)).unwrap_or(&[]);
    let end = scan.windows(10).position(|w| w == b"end_header").ok_or_else(|| FormatError::Truncated("PLY header has no end_header".into()))?;
    let mut body = end + 10;
    if b.get(body) == Some(&b'\r') {
        body += 1;
    }
    if b.get(body) == Some(&b'\n') {
        body += 1;
    }
    let text = String::from_utf8_lossy(scan.get(..end).unwrap_or(&[]));
    let mut elements: Vec<Element> = Vec::new();
    let mut textures = Vec::new();
    for line in text.lines().skip(1) {
        let mut w = line.split_ascii_whitespace();
        match w.next() {
            Some("format") => r.format_version = w.nth(1).map(str::to_string),
            Some("comment") | Some("obj_info") => {
                let rest = w.collect::<Vec<_>>().join(" ");
                if let Some(t) = rest.strip_prefix("TextureFile ") {
                    textures.push(t.trim().to_string());
                } else if r.generator.is_none() && !rest.is_empty() {
                    r.generator = Some(rest.chars().take(120).collect());
                }
            }
            Some("element") => {
                if elements.len() >= MAX_ELEMENTS {
                    return Err(FormatError::Malformed("too many PLY elements".into()));
                }
                let name = w.next().unwrap_or("").to_string();
                let count = w.next().and_then(|c| c.parse().ok()).ok_or_else(|| FormatError::Malformed(format!("PLY element {name} has no count")))?;
                elements.push(Element { name, count, props: Vec::new() });
            }
            Some("property") => {
                let el = elements.last_mut().ok_or_else(|| FormatError::Malformed("PLY property before any element".into()))?;
                if el.props.len() >= MAX_PROPERTIES {
                    return Err(FormatError::Malformed("too many PLY properties".into()));
                }
                let first = w.next().unwrap_or("");
                let prop = if first == "list" {
                    let ct = w.next().and_then(Ty::parse);
                    let it = w.next().and_then(Ty::parse);
                    match (ct, it) {
                        (Some(c), Some(t)) => Prop { name: w.next().unwrap_or("").to_string(), ty: t, list: Some(c) },
                        _ => return Err(FormatError::Malformed("PLY list property with an unknown type".into())),
                    }
                } else {
                    let ty = Ty::parse(first).ok_or_else(|| FormatError::Malformed(format!("PLY property type {first:?}")))?;
                    Prop { name: w.next().unwrap_or("").to_string(), ty, list: None }
                };
                el.props.push(prop);
            }
            _ => {}
        }
    }
    Ok((elements, body, textures))
}

pub fn read(b: &[u8], format: Format, resolve: Option<Resolver<'_>>, r: &mut Model3dReport, g: &mut Geom) -> Result<(), FormatError> {
    let (elements, start, textures) = header(b, r)?;
    let body_text = if format == Format::PlyAscii { std::str::from_utf8(b.get(start..).unwrap_or(&[])).unwrap_or("") } else { "" };
    let mut body = Body { b, at: start, format, tokens: body_text.split_ascii_whitespace() };
    let mut short = false;
    let mut has_uv = false;
    'elements: for el in &elements {
        let is_vertex = el.name == "vertex";
        let is_face = el.name == "face";
        let pos_of = |n: &str| el.props.iter().position(|p| p.name == n && p.list.is_none());
        let (px, py, pz) = (pos_of("x"), pos_of("y"), pos_of("z"));
        let (nx, ny, nz) = (pos_of("nx"), pos_of("ny"), pos_of("nz"));
        let u = pos_of("u").or_else(|| pos_of("s")).or_else(|| pos_of("texture_u"));
        let v = pos_of("v").or_else(|| pos_of("t")).or_else(|| pos_of("texture_v"));
        if is_vertex {
            r.counts.vertices = el.count;
            r.attributes.normals = nx.is_some() && ny.is_some() && nz.is_some();
            r.attributes.vertex_colors = pos_of("red").is_some() || pos_of("r").is_some();
            has_uv = u.is_some() && v.is_some();
            r.attributes.uv_sets = u32::from(has_uv);
        }
        if is_face && el.props.iter().any(|p| p.list.is_some() && p.name == "texcoord") {
            has_uv = true;
            r.attributes.uv_sets = 1;
        }
        if el.props.is_empty() {
            continue;
        }
        let list_idx = el.props.iter().position(|p| p.list.is_some() && (p.name == "vertex_indices" || p.name == "vertex_index"));
        let mut vals = vec![0f64; el.props.len()];
        for _ in 0..el.count {
            let mut list: Vec<u32> = Vec::new();
            for (k, p) in el.props.iter().enumerate() {
                match p.list {
                    None => match body.value(p.ty) {
                        Some(x) => {
                            if let Some(slot) = vals.get_mut(k) {
                                *slot = x;
                            }
                        }
                        None => {
                            short = true;
                            break 'elements;
                        }
                    },
                    Some(ct) => {
                        let Some(n) = body.value(ct).filter(|n| *n >= 0.0 && n.fract() == 0.0) else {
                            short = true;
                            break 'elements;
                        };
                        let n = n as u64;
                        if n > MAX_FACE_SIDES {
                            r.issue(Severity::Error, "face_too_large", format!("A face lists {n} corners; reading stopped there."), None, false);
                            short = true;
                            break 'elements;
                        }
                        for _ in 0..n {
                            let Some(x) = body.value(p.ty) else {
                                short = true;
                                break 'elements;
                            };
                            if Some(k) == list_idx {
                                list.push(if x >= 0.0 && x < f64::from(u32::MAX) { x as u32 } else { u32::MAX });
                            }
                        }
                    }
                }
            }
            let at = |i: Option<usize>| i.and_then(|i| vals.get(i)).map(|v| *v as f32);
            if is_vertex && g.room_for(1) {
                g.pos.push([at(px).unwrap_or(f32::NAN), at(py).unwrap_or(f32::NAN), at(pz).unwrap_or(f32::NAN)]);
                let n = [at(nx).unwrap_or(0.0), at(ny).unwrap_or(0.0), at(nz).unwrap_or(0.0)];
                if r.attributes.normals {
                    g.nrm.push(n);
                }
                g.attr_key.push(attr_hash(&[n[0], n[1], n[2], at(u).unwrap_or(0.0), at(v).unwrap_or(0.0)]));
            }
            if is_face {
                r.counts.faces += 1;
                match list.len() {
                    0..=2 => g.bad_indices += 1,
                    3 => {}
                    4 => r.counts.quads += 1,
                    _ => r.counts.ngons += 1,
                }
                r.counts.triangles += list.len().saturating_sub(2) as u64;
                if let Some((&first, rest)) = list.split_first() {
                    for w in rest.windows(2) {
                        if let (Some(&a), Some(&c)) = (w.first(), w.get(1)) {
                            let t = [first, a, c];
                            let n = r.attributes.normals.then_some(t);
                            if t.iter().all(|&i| u64::from(i) < r.counts.vertices) && t.iter().any(|&i| i as usize >= g.pos.len()) {
                                continue;
                            }
                            g.push_tri(t, n);
                        }
                    }
                }
            }
        }
    }
    if short {
        r.issue(Severity::Error, "body_short", "The file ends (or a value is invalid) before every element the header declares was read.", None, false);
    }
    r.counts.meshes = u64::from(r.counts.vertices > 0);
    for t in textures {
        let got = resolve.and_then(|f| f(&t, IMAGE_HEADER_BYTES));
        let mut info = ImageInfo { name: t.clone(), storage: if got.is_some() { "external" } else { "missing" }, ..ImageInfo::default() };
        if let Some((mime, dims)) = got.as_deref().and_then(super::image::probe) {
            info.mime = Some(mime.into());
            info.width = dims.map(|d| d.0);
            info.height = dims.map(|d| d.1);
        }
        let mat = super::Material {
            name: format!("texture {t}"),
            textures: vec![TextureSlot { slot: "diffuse".into(), texture: None, image: None, file: Some(t.clone()), uv_set: 0 }],
            used: r.counts.faces > 0,
            ..super::Material::default()
        };
        let ok = push_capped(&mut r.external_files, ExternalRef { uri: t, kind: "texture", read: got.is_some() })
            && push_capped(&mut r.images, info)
            && push_capped(&mut r.materials, mat);
        r.truncated |= !ok;
    }
    r.counts.images = r.images.len() as u64;
    r.counts.textures = r.images.len() as u64;
    r.counts.materials = r.materials.len() as u64;
    if !r.images.is_empty() && !has_uv && r.counts.faces > 0 {
        r.issue(
            Severity::Error,
            "missing_uvs",
            "The header names a texture file but vertices have no texture coordinates (u, v); the texture can't be placed.",
            None,
            false,
        );
    }
    Ok(())
}
