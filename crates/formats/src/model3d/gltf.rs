//! glTF 2.0: the JSON form (`.gltf`) and the binary container (`.glb`). The JSON is read with
//! serde_json (its nesting limit applies); geometry is decoded from accessors, placed by the
//! default scene's node transforms, and checked like every other format.

use super::geometry::{Geom, attr_hash};
use super::gltf_data::{Data, Missing, View, arr, data_uri, idx, num, nums, text, uint};
use super::{
    Animation, ExternalRef, Format, IMAGE_HEADER_BYTES, ImageInfo, MAX_EXTERNAL, MAX_INPUT, MAX_LISTED, Material, Model3dReport, Resolver, Severity, Skin,
    TextureSlot, percent_decode, push_capped,
};
use crate::FormatError;
use serde_json::Value;
use std::borrow::Cow;

const JSON_CHUNK: u32 = 0x4E4F_534A;
const BIN_CHUNK: u32 = 0x004E_4942;
/// Deepest node hierarchy followed.
const MAX_NODE_DEPTH: usize = 64;
/// Most mesh instances placed from the node tree.
const MAX_INSTANCES: usize = 100_000;

type Mat = [f64; 16];
const IDENTITY: Mat = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// Split a GLB into its JSON and optional BIN chunk, checking every length against the file.
fn split_glb<'a>(b: &'a [u8], r: &mut Model3dReport) -> Result<(&'a [u8], Option<&'a [u8]>), FormatError> {
    let version = le32(b, 4).ok_or_else(|| FormatError::Truncated("GLB header".into()))?;
    let declared = le32(b, 8).ok_or_else(|| FormatError::Truncated("GLB header".into()))? as usize;
    r.format_version = Some(format!("GLB container {version}"));
    if version != 2 {
        return Err(FormatError::Unsupported(format!("GLB container version {version} (only 2 is read)")));
    }
    if declared != b.len() {
        r.issue(Severity::Warning, "glb_length_mismatch", format!("The GLB header says {declared} bytes; the file has {}.", b.len()), None, false);
    }
    let end = declared.min(b.len());
    let (mut at, mut json, mut bin) = (12usize, None, None);
    while at.checked_add(8).is_some_and(|h| h <= end) {
        let (Some(len), Some(kind)) = (le32(b, at), le32(b, at + 4)) else { break };
        let start = at + 8;
        let Some(stop) = start.checked_add(len as usize).filter(|s| *s <= end) else {
            r.issue(Severity::Error, "glb_chunk_past_end", format!("A GLB chunk claims {len} bytes, past the end of the file."), None, false);
            break;
        };
        let body = b.get(start..stop).unwrap_or(&[]);
        match kind {
            JSON_CHUNK if json.is_none() => json = Some(body),
            BIN_CHUNK if bin.is_none() => bin = Some(body),
            _ => {}
        }
        at = (stop + 3) & !3;
    }
    let json = json.ok_or_else(|| FormatError::Malformed("GLB has no JSON chunk inside the file".into()))?;
    Ok((json, bin))
}

pub fn read(bytes: &[u8], format: Format, resolve: Option<Resolver<'_>>, r: &mut Model3dReport, g: &mut Geom) -> Result<(), FormatError> {
    let (json_bytes, bin) = if format == Format::Glb { split_glb(bytes, r)? } else { (bytes, None) };
    let json_bytes = json_bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(json_bytes);
    let json: Value = serde_json::from_slice(json_bytes).map_err(|e| FormatError::Malformed(format!("glTF JSON: {e}")))?;
    if !json.is_object() {
        return Err(FormatError::Malformed("glTF JSON is not an object".into()));
    }
    let asset = json.get("asset").cloned().unwrap_or(Value::Null);
    let version = text(&asset, "version");
    if !version.as_deref().is_some_and(|v| v.starts_with('2')) {
        return Err(FormatError::Unsupported(format!("glTF asset version {:?} (only 2.x is read)", version.unwrap_or_default())));
    }
    r.format_version = Some(match r.format_version.take() {
        Some(c) => format!("glTF {}, {c}", version.unwrap_or_default()),
        None => format!("glTF {}", version.unwrap_or_default()),
    });
    r.generator = text(&asset, "generator");
    for (key, out) in [("extensionsUsed", &mut r.extensions_used), ("extensionsRequired", &mut r.extensions_required)] {
        for e in arr(&json, key).iter().filter_map(Value::as_str) {
            if !push_capped(out, e.chars().take(128).collect()) {
                r.truncated = true;
                break;
            }
        }
    }
    let c = &mut r.counts;
    c.meshes = arr(&json, "meshes").len() as u64;
    c.nodes = arr(&json, "nodes").len() as u64;
    c.scenes = arr(&json, "scenes").len() as u64;
    c.materials = arr(&json, "materials").len() as u64;
    c.textures = arr(&json, "textures").len() as u64;
    c.images = arr(&json, "images").len() as u64;
    for e in r.extensions_required.clone() {
        if e == "KHR_draco_mesh_compression" || e == "EXT_meshopt_compression" {
            r.note(format!("{e} compresses the geometry; it isn't decoded here, so vertex checks use declared counts and bounds only."));
        }
    }

    let buffers = load_buffers(&json, bin, resolve, r);
    let data = Data { buffers, json: &json };
    images(&data, resolve, r);
    materials(&json, r);
    let decoded = meshes(&data, r);
    skins(&json, r);
    animations(&data, r);
    place(&json, &decoded, r, g);
    Ok(())
}

fn load_buffers<'a>(json: &Value, bin: Option<&'a [u8]>, resolve: Option<Resolver<'_>>, r: &mut Model3dReport) -> Vec<Option<Cow<'a, [u8]>>> {
    let mut budget = MAX_INPUT;
    let mut out = Vec::new();
    for (i, b) in arr(json, "buffers").iter().enumerate() {
        let declared = idx(b, "byteLength").unwrap_or(0);
        let data: Option<Cow<'a, [u8]>> = match b.get("uri").and_then(Value::as_str) {
            None if i == 0 => bin.map(Cow::Borrowed),
            None => None,
            Some(uri) if uri.starts_with("data:") => data_uri(uri).and_then(|(_, d)| d).map(Cow::Owned),
            Some(uri) => {
                let name = percent_decode(uri).unwrap_or_else(|| uri.to_string());
                let got = resolve.and_then(|f| f(&name, MAX_EXTERNAL.min(budget)));
                let read = got.is_some();
                if !push_capped(&mut r.external_files, ExternalRef { uri: name, kind: "buffer", read }) {
                    r.truncated = true;
                }
                got.map(Cow::Owned)
            }
        };
        if let Some(d) = &data {
            budget = budget.saturating_sub(d.len());
            if d.len() < declared {
                r.issue(Severity::Error, "buffer_short", format!("Buffer {i} declares {declared} bytes but holds {}.", d.len()), None, false);
            }
        }
        out.push(data);
    }
    out
}

fn images(d: &Data<'_>, resolve: Option<Resolver<'_>>, r: &mut Model3dReport) {
    for (i, im) in arr(d.json, "images").iter().enumerate() {
        let mut info = ImageInfo {
            name: text(im, "name").unwrap_or_else(|| format!("image {i}")),
            mime: text(im, "mimeType"),
            storage: "missing",
            ..ImageInfo::default()
        };
        let bytes: Option<Vec<u8>> = if let Some(uri) = im.get("uri").and_then(Value::as_str) {
            if let Some((mime, payload)) = data_uri(uri) {
                info.storage = "embedded";
                info.mime = info.mime.or(mime);
                info.embedded_bytes = payload.as_ref().map(|p| p.len() as u64);
                payload
            } else {
                let name = percent_decode(uri).unwrap_or_else(|| uri.to_string());
                if im.get("name").is_none() {
                    info.name = name.clone();
                }
                let got = resolve.and_then(|f| f(&name, IMAGE_HEADER_BYTES));
                if got.is_some() {
                    info.storage = "external";
                }
                if !push_capped(&mut r.external_files, ExternalRef { uri: name, kind: "image", read: got.is_some() }) {
                    r.truncated = true;
                }
                got
            }
        } else if let Some(bv) = idx(im, "bufferView") {
            match d.view_bytes(bv) {
                Ok((b, _)) => {
                    info.storage = "embedded";
                    info.embedded_bytes = Some(b.len() as u64);
                    Some(b.get(..b.len().min(IMAGE_HEADER_BYTES)).unwrap_or(&[]).to_vec())
                }
                Err(_) => None,
            }
        } else {
            None
        };
        if let Some((mime, dims)) = bytes.as_deref().and_then(super::image::probe) {
            info.mime = info.mime.or(Some(mime.to_string()));
            if let Some((w, h)) = dims {
                info.width = Some(w);
                info.height = Some(h);
            }
        }
        if !push_capped(&mut r.images, info) {
            r.truncated = true;
            break;
        }
    }
}

fn texture_image(json: &Value, tex: u64) -> Option<u64> {
    let t = arr(json, "textures").get(usize::try_from(tex).ok()?)?;
    uint(t, "source").or_else(|| t.get("extensions")?.as_object()?.values().find_map(|e| uint(e, "source")))
}

fn materials(json: &Value, r: &mut Model3dReport) {
    for (i, m) in arr(json, "materials").iter().enumerate() {
        let pbr = m.get("pbrMetallicRoughness").cloned().unwrap_or(Value::Null);
        let bc = nums(&pbr, "baseColorFactor");
        let mut mat = Material {
            name: text(m, "name").unwrap_or_else(|| format!("material {i}")),
            base_color: Some(match bc.as_slice() {
                [a, b, c, d] => [*a, *b, *c, *d],
                _ => [1.0; 4],
            }),
            metallic: Some(num(&pbr, "metallicFactor").unwrap_or(1.0)),
            roughness: Some(num(&pbr, "roughnessFactor").unwrap_or(1.0)),
            alpha_mode: Some(text(m, "alphaMode").unwrap_or_else(|| "OPAQUE".into())),
            double_sided: m.get("doubleSided").and_then(Value::as_bool).unwrap_or(false),
            ..Material::default()
        };
        let slots = [
            ("base_color", pbr.get("baseColorTexture")),
            ("metallic_roughness", pbr.get("metallicRoughnessTexture")),
            ("normal", m.get("normalTexture")),
            ("occlusion", m.get("occlusionTexture")),
            ("emissive", m.get("emissiveTexture")),
        ];
        for (slot, info) in slots {
            if let Some(info) = info {
                let texture = uint(info, "index");
                let image = texture.and_then(|t| texture_image(json, t));
                let uv_set = uint(info, "texCoord").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
                mat.textures.push(TextureSlot { slot: slot.into(), texture, image, file: None, uv_set });
            }
        }
        if !push_capped(&mut r.materials, mat) {
            r.truncated = true;
            break;
        }
    }
}

/// One primitive decoded once and placed per instance.
#[derive(Default)]
struct Prim {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    keys: Vec<u64>,
    tris: Vec<[u32; 3]>,
}

fn read_vec3s(v: &View<'_>, limit: usize) -> Vec<[f32; 3]> {
    (0..v.count.min(limit)).map(|i| v.vec3(i).unwrap_or([f32::NAN; 3])).collect()
}

/// Read counts, attributes and material use from every primitive, and decode what can be.
fn meshes(d: &Data<'_>, r: &mut Model3dReport) -> Vec<Vec<Prim>> {
    let mut out = Vec::new();
    let mut budget = super::MAX_VERTICES;
    let (mut uv_max, mut missing_uv, mut oob, mut sparse) = (0u32, 0u64, 0u64, 0u64);
    for mesh in arr(d.json, "meshes") {
        let mut prims = Vec::new();
        for p in arr(mesh, "primitives") {
            r.counts.primitives += 1;
            let attrs = p.get("attributes").and_then(Value::as_object);
            let has = |k: &str| attrs.is_some_and(|a| a.contains_key(k));
            let uv_sets = (0..8u32).take_while(|n| has(&format!("TEXCOORD_{n}"))).count() as u32;
            uv_max = uv_max.max(uv_sets);
            r.attributes.normals |= has("NORMAL");
            r.attributes.tangents |= has("TANGENT");
            r.attributes.vertex_colors |= has("COLOR_0");
            r.attributes.joints |= has("JOINTS_0");
            r.attributes.weights |= has("WEIGHTS_0");
            r.morph_targets = r.morph_targets.max(arr(p, "targets").len() as u64);
            let pos_acc = attrs.and_then(|a| a.get("POSITION")).and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok());
            let vcount = pos_acc.and_then(|a| d.accessor(a)).and_then(|a| uint(a, "count")).unwrap_or(0);
            r.counts.vertices += vcount;
            let icount = idx(p, "indices").and_then(|i| d.accessor(i)).and_then(|a| uint(a, "count")).unwrap_or(vcount);
            let mode = uint(p, "mode").unwrap_or(4);
            match mode {
                4 => r.counts.triangles += icount / 3,
                5 | 6 => r.counts.triangles += icount.saturating_sub(2),
                0 => r.counts.points += icount,
                _ => r.counts.lines += 1,
            }
            if let Some(mat) = idx(p, "material").and_then(|m| r.materials.get_mut(m)) {
                mat.used = true;
                if mat.textures.iter().any(|t| t.uv_set >= uv_sets) {
                    missing_uv += 1;
                }
            }
            if let Some(a) = pos_acc.and_then(|a| d.accessor(a)) {
                let (lo, hi) = (nums(a, "min"), nums(a, "max"));
                if let ([x0, y0, z0, ..], [x1, y1, z1, ..]) = (lo.as_slice(), hi.as_slice()) {
                    let (l, h) = ([*x0, *y0, *z0], [*x1, *y1, *z1]);
                    r.counts_declared_union(l, h);
                }
            }
            let mut prim = Prim::default();
            if let (Some(pa), true) = (pos_acc, matches!(mode, 4..=6)) {
                match decode(d, p, pa, mode, budget) {
                    Ok(dp) => {
                        budget = budget.saturating_sub(dp.pos.len());
                        prim = dp;
                    }
                    Err(Missing::OutOfBounds) => oob += 1,
                    Err(Missing::Sparse) => sparse += 1,
                    Err(Missing::NoData) => {}
                }
            }
            prims.push(prim);
        }
        out.push(prims);
    }
    r.attributes.uv_sets = uv_max;
    if missing_uv > 0 {
        r.issue(
            Severity::Error,
            "missing_uvs",
            "Primitives use a material with a texture but have no matching UV set (TEXCOORD); the texture can't be placed.",
            Some(missing_uv),
            false,
        );
    }
    if oob > 0 {
        r.issue(
            Severity::Error,
            "accessor_out_of_bounds",
            "Accessors point outside their buffer view or buffer, or have invalid fields; those primitives weren't decoded.",
            Some(oob),
            false,
        );
    }
    if sparse > 0 {
        r.note(format!("{sparse} primitive(s) use sparse accessors, which aren't applied; their geometry wasn't examined."));
    }
    if budget == 0 {
        r.truncated = true;
    }
    out
}

impl Model3dReport {
    fn counts_declared_union(&mut self, l: [f64; 3], h: [f64; 3]) {
        let cur = self.declared_bounds.get_or_insert((l, h));
        for k in 0..3 {
            cur.0[k] = cur.0[k].min(l[k]);
            cur.1[k] = cur.1[k].max(h[k]);
        }
    }
}

fn decode(d: &Data<'_>, p: &Value, pos_acc: usize, mode: u64, budget: usize) -> Result<Prim, Missing> {
    let pv = d.view(pos_acc)?;
    if pv.ncomp != 3 {
        return Err(Missing::OutOfBounds);
    }
    if pv.count > budget {
        return Err(Missing::NoData);
    }
    let attrs = p.get("attributes");
    let get = |k: &str| attrs.and_then(|a| a.get(k)).and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok());
    let pos = read_vec3s(&pv, pv.count);
    let nrm = match get("NORMAL").map(|a| d.view(a)) {
        Some(Ok(v)) if v.count == pv.count && v.ncomp == 3 => read_vec3s(&v, pv.count),
        Some(Err(Missing::OutOfBounds)) => return Err(Missing::OutOfBounds),
        _ => Vec::new(),
    };
    let uv = get("TEXCOORD_0").and_then(|a| d.view(a).ok()).filter(|v| v.count == pv.count && v.ncomp == 2);
    let keys = (0..pv.count)
        .map(|i| {
            let n = nrm.get(i).copied().unwrap_or([0.0; 3]);
            let t = uv.as_ref().map(|v| [v.f(i, 0).unwrap_or(0.0), v.f(i, 1).unwrap_or(0.0)]).unwrap_or([0.0; 2]);
            attr_hash(&[n[0], n[1], n[2], t[0], t[1]])
        })
        .collect();
    let idx_list: Vec<u32> = match idx(p, "indices") {
        Some(ia) => {
            let iv = d.view(ia)?;
            if iv.ncomp != 1 {
                return Err(Missing::OutOfBounds);
            }
            let limit = iv.count.min(super::MAX_TRIANGLES.saturating_mul(3));
            (0..limit).map(|i| iv.u(i).unwrap_or(u32::MAX)).collect()
        }
        None => (0..pv.count.min(u32::MAX as usize) as u32).collect(),
    };
    let mut tris = Vec::new();
    match mode {
        4 => tris.extend(idx_list.as_chunks::<3>().0.iter().copied()),
        5 => {
            for (k, w) in idx_list.windows(3).enumerate() {
                tris.push(if k % 2 == 0 { [w[0], w[1], w[2]] } else { [w[1], w[0], w[2]] });
            }
        }
        _ => {
            if let Some((&first, rest)) = idx_list.split_first() {
                tris.extend(rest.windows(2).map(|w| [first, w[0], w[1]]));
            }
        }
    }
    Ok(Prim { pos, nrm, keys, tris })
}

fn skins(json: &Value, r: &mut Model3dReport) {
    let nodes = arr(json, "nodes");
    let name_of = |n: u64| nodes.get(usize::try_from(n).unwrap_or(usize::MAX)).and_then(|v| text(v, "name")).unwrap_or_else(|| format!("node {n}"));
    for (i, s) in arr(json, "skins").iter().enumerate() {
        let joints: Vec<u64> = arr(s, "joints").iter().filter_map(Value::as_u64).collect();
        let root = uint(s, "skeleton").or_else(|| {
            joints.iter().copied().find(|j| {
                !joints
                    .iter()
                    .any(|p| nodes.get(usize::try_from(*p).unwrap_or(usize::MAX)).is_some_and(|n| arr(n, "children").iter().any(|c| c.as_u64() == Some(*j))))
            })
        });
        let skin = Skin { name: text(s, "name").unwrap_or_else(|| format!("skin {i}")), joints: joints.len() as u64, root: root.map(name_of) };
        if !push_capped(&mut r.skins, skin) {
            r.truncated = true;
            break;
        }
        if joints.len() > MAX_LISTED * 64 {
            break;
        }
    }
}

fn animations(d: &Data<'_>, r: &mut Model3dReport) {
    for (i, a) in arr(d.json, "animations").iter().enumerate() {
        let samplers = arr(a, "samplers");
        let mut duration: Option<f64> = None;
        for s in samplers {
            let Some(input) = idx(s, "input") else { continue };
            let end = d.accessor(input).and_then(|acc| nums(acc, "max").first().copied()).or_else(|| {
                let v = d.view(input).ok()?;
                (0..v.count.min(1 << 20)).filter_map(|k| v.f(k, 0)).map(f64::from).filter(|t| t.is_finite()).reduce(f64::max)
            });
            if let Some(e) = end.filter(|e| e.is_finite()) {
                duration = Some(duration.map_or(e, |d: f64| d.max(e)));
            }
        }
        let anim = Animation {
            name: text(a, "name").unwrap_or_else(|| format!("animation {i}")),
            channels: arr(a, "channels").len() as u64,
            samplers: samplers.len() as u64,
            duration_s: duration,
        };
        if !push_capped(&mut r.animations, anim) {
            r.truncated = true;
            break;
        }
    }
}

fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut o = [0.0; 16];
    for c in 0..4 {
        for row in 0..4 {
            o[c * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[c * 4 + k]).sum();
        }
    }
    o
}

fn local(n: &Value) -> Mat {
    let m = nums(n, "matrix");
    if let Ok(m) = <[f64; 16]>::try_from(m.as_slice()) {
        return m;
    }
    let t = <[f64; 3]>::try_from(nums(n, "translation").as_slice()).unwrap_or([0.0; 3]);
    let q = <[f64; 4]>::try_from(nums(n, "rotation").as_slice()).unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let s = <[f64; 3]>::try_from(nums(n, "scale").as_slice()).unwrap_or([1.0; 3]);
    let [x, y, z, w] = q;
    let r = [
        1.0 - 2.0 * (y * y + z * z),
        2.0 * (x * y + z * w),
        2.0 * (x * z - y * w),
        2.0 * (x * y - z * w),
        1.0 - 2.0 * (x * x + z * z),
        2.0 * (y * z + x * w),
        2.0 * (x * z + y * w),
        2.0 * (y * z - x * w),
        1.0 - 2.0 * (x * x + y * y),
    ];
    [r[0] * s[0], r[1] * s[0], r[2] * s[0], 0.0, r[3] * s[1], r[4] * s[1], r[5] * s[1], 0.0, r[6] * s[2], r[7] * s[2], r[8] * s[2], 0.0, t[0], t[1], t[2], 1.0]
}

/// Place decoded meshes into `g`: by the default scene's nodes, or untransformed when no node
/// uses a mesh.
fn place(json: &Value, decoded: &[Vec<Prim>], r: &mut Model3dReport, g: &mut Geom) {
    let nodes = arr(json, "nodes");
    let mut roots: Vec<u64> = match uint(json, "scene").or(if arr(json, "scenes").is_empty() { None } else { Some(0) }) {
        Some(s) => arr(json, "scenes")
            .get(usize::try_from(s).unwrap_or(usize::MAX))
            .map(|sc| arr(sc, "nodes").iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default(),
        None => (0..nodes.len() as u64).filter(|i| !nodes.iter().any(|n| arr(n, "children").iter().any(|c| c.as_u64() == Some(*i)))).collect(),
    };
    roots.truncate(MAX_INSTANCES);
    let mut stack: Vec<(u64, Mat, usize)> = roots.into_iter().rev().map(|n| (n, IDENTITY, 0)).collect();
    let (mut placed, mut visits, mut deep) = (0usize, 0usize, false);
    while let Some((n, parent, depth)) = stack.pop() {
        visits += 1;
        if visits > MAX_INSTANCES * 4 {
            r.truncated = true;
            break;
        }
        let Some(node) = nodes.get(usize::try_from(n).unwrap_or(usize::MAX)) else { continue };
        let world = mul(&parent, &local(node));
        if let Some(m) = idx(node, "mesh").and_then(|m| decoded.get(m)) {
            placed += 1;
            for p in m {
                add(g, p, &world);
            }
        }
        if depth >= MAX_NODE_DEPTH {
            deep |= !arr(node, "children").is_empty();
            continue;
        }
        for c in arr(node, "children").iter().rev().filter_map(Value::as_u64) {
            stack.push((c, world, depth + 1));
        }
    }
    if deep {
        r.issue(
            Severity::Warning,
            "node_depth",
            format!("The node tree is deeper than {MAX_NODE_DEPTH} levels or loops back on itself; deeper nodes were skipped."),
            None,
            false,
        );
    }
    if placed == 0 {
        for m in decoded {
            for p in m {
                add(g, p, &IDENTITY);
            }
        }
    }
    g.declared = r.declared_bounds;
}

fn add(g: &mut Geom, p: &Prim, m: &Mat) {
    if p.pos.is_empty() || !g.room_for(p.pos.len()) {
        return;
    }
    let base = g.pos.len() as u32;
    let nbase = g.nrm.len() as u32;
    let det = m[0] * (m[5] * m[10] - m[9] * m[6]) - m[4] * (m[1] * m[10] - m[9] * m[2]) + m[8] * (m[1] * m[6] - m[5] * m[2]);
    for q in &p.pos {
        let (x, y, z) = (f64::from(q[0]), f64::from(q[1]), f64::from(q[2]));
        g.pos.push([
            (m[0] * x + m[4] * y + m[8] * z + m[12]) as f32,
            (m[1] * x + m[5] * y + m[9] * z + m[13]) as f32,
            (m[2] * x + m[6] * y + m[10] * z + m[14]) as f32,
        ]);
    }
    // Normals go through the cofactor matrix (the inverse transpose up to scale), sign-corrected.
    let s = if det < 0.0 { -1.0 } else { 1.0 };
    let cof = [
        m[5] * m[10] - m[6] * m[9],
        m[6] * m[8] - m[4] * m[10],
        m[4] * m[9] - m[5] * m[8],
        m[2] * m[9] - m[1] * m[10],
        m[0] * m[10] - m[2] * m[8],
        m[1] * m[8] - m[0] * m[9],
        m[1] * m[6] - m[2] * m[5],
        m[2] * m[4] - m[0] * m[6],
        m[0] * m[5] - m[1] * m[4],
    ];
    for n in &p.nrm {
        let (x, y, z) = (f64::from(n[0]), f64::from(n[1]), f64::from(n[2]));
        g.nrm.push([
            (s * (cof[0] * x + cof[3] * y + cof[6] * z)) as f32,
            (s * (cof[1] * x + cof[4] * y + cof[7] * z)) as f32,
            (s * (cof[2] * x + cof[5] * y + cof[8] * z)) as f32,
        ]);
    }
    g.attr_key.extend_from_slice(&p.keys);
    let has_n = p.nrm.len() == p.pos.len();
    for t in &p.tris {
        let t = if det < 0.0 { [t[0], t[2], t[1]] } else { *t };
        let oob = t.iter().any(|&i| i as usize >= p.pos.len());
        let shifted = t.map(|i| base.saturating_add(i));
        let tri = if oob { [u32::MAX; 3] } else { shifted };
        let n = (has_n && !oob).then(|| t.map(|i| nbase + i));
        g.push_tri(tri, n);
    }
}
