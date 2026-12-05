//! A unit cube (sides from -1 to 1, faces wound outward) in every 3D model format the
//! `model3d` parsers read. Our own geometry, written here; no outside files.

use serde_json::json;

/// The six faces: outward normal and four corners counter-clockwise seen from outside.
pub fn cube_faces(scale: f32) -> Vec<([f32; 3], [[f32; 3]; 4])> {
    let axes: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
    ];
    axes.iter()
        .map(|(n, u, v)| {
            let c = |su: f32, sv: f32| [(n[0] + su * u[0] + sv * v[0]) * scale, (n[1] + su * u[1] + sv * v[1]) * scale, (n[2] + su * u[2] + sv * v[2]) * scale];
            (*n, [c(-1.0, -1.0), c(1.0, -1.0), c(1.0, 1.0), c(-1.0, 1.0)])
        })
        .collect()
}

/// The eight corners and twelve triangles of the cube, shared vertices.
pub fn cube_indexed(scale: f32) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let mut pos: Vec<[f32; 3]> = Vec::new();
    let mut tris = Vec::new();
    for (_, q) in cube_faces(scale) {
        let ids: Vec<u32> = q
            .iter()
            .map(|p| match pos.iter().position(|x| x == p) {
                Some(i) => i as u32,
                None => {
                    pos.push(*p);
                    pos.len() as u32 - 1
                }
            })
            .collect();
        tris.push([ids[0], ids[1], ids[2]]);
        tris.push([ids[0], ids[2], ids[3]]);
    }
    (pos, tris)
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18 & 63) as usize] as char);
        out.push(T[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6 & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// The glTF buffer (24 positions, 24 normals, 36 u16 indices) and its JSON, with the buffer's
/// `uri` left for the caller. `materials` names one material per pair of faces when not empty.
fn gltf_parts(scale: f32, materials: &[&str]) -> (Vec<u8>, serde_json::Value) {
    let mut pos = Vec::new();
    let mut nrm = Vec::new();
    for (n, q) in cube_faces(scale) {
        for p in q {
            pos.extend(p.iter().flat_map(|v| v.to_le_bytes()));
            nrm.extend(n.iter().flat_map(|v| v.to_le_bytes()));
        }
    }
    let mut idx = Vec::new();
    for f in 0..6u16 {
        for k in [0u16, 1, 2, 0, 2, 3] {
            idx.extend((f * 4 + k).to_le_bytes());
        }
    }
    let mut buf = pos;
    buf.extend(&nrm);
    buf.extend(&idx);
    let s = f64::from(scale);
    let mut prim = json!({"attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2});
    if !materials.is_empty() {
        prim["material"] = json!(0);
    }
    let mut j = json!({
        "asset": {"version": "2.0", "generator": "testkit cube"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": "Cube"}],
        "meshes": [{"primitives": [prim]}],
        "buffers": [{"byteLength": buf.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 288},
            {"buffer": 0, "byteOffset": 288, "byteLength": 288},
            {"buffer": 0, "byteOffset": 576, "byteLength": 72}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 24, "type": "VEC3", "min": [-s, -s, -s], "max": [s, s, s]},
            {"bufferView": 1, "componentType": 5126, "count": 24, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5123, "count": 36, "type": "SCALAR"}
        ]
    });
    if !materials.is_empty() {
        j["materials"] =
            json!(materials.iter().map(|m| json!({"name": m, "pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.1, 0.1, 1.0]}})).collect::<Vec<_>>());
    }
    (buf, j)
}

/// The cube as `.gltf` JSON with its buffer embedded as a base64 data URI.
pub fn cube_gltf(scale: f32, materials: &[&str]) -> Vec<u8> {
    let (buf, mut j) = gltf_parts(scale, materials);
    j["buffers"][0]["uri"] = json!(format!("data:application/octet-stream;base64,{}", b64(&buf)));
    serde_json::to_vec_pretty(&j).unwrap()
}

/// The `.gltf` JSON with a custom value patched in (for hostile tests).
pub fn cube_gltf_with(patch: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let (buf, mut j) = gltf_parts(1.0, &[]);
    j["buffers"][0]["uri"] = json!(format!("data:application/octet-stream;base64,{}", b64(&buf)));
    patch(&mut j);
    serde_json::to_vec(&j).unwrap()
}

/// Assemble a GLB from JSON text and a BIN chunk (both padded to four bytes).
pub fn glb(json_text: &[u8], bin: &[u8]) -> Vec<u8> {
    let mut j = json_text.to_vec();
    while j.len() % 4 != 0 {
        j.push(b' ');
    }
    let mut b = bin.to_vec();
    while b.len() % 4 != 0 {
        b.push(0);
    }
    let total = 12 + 8 + j.len() + if b.is_empty() { 0 } else { 8 + b.len() };
    let mut out = Vec::new();
    out.extend(b"glTF");
    out.extend(2u32.to_le_bytes());
    out.extend((total as u32).to_le_bytes());
    out.extend((j.len() as u32).to_le_bytes());
    out.extend(0x4E4F_534Au32.to_le_bytes());
    out.extend(&j);
    if !b.is_empty() {
        out.extend((b.len() as u32).to_le_bytes());
        out.extend(0x004E_4942u32.to_le_bytes());
        out.extend(&b);
    }
    out
}

/// The cube as `.glb`, its buffer in the BIN chunk.
pub fn cube_glb(scale: f32, materials: &[&str]) -> Vec<u8> {
    let (buf, j) = gltf_parts(scale, materials);
    glb(&serde_json::to_vec(&j).unwrap(), &buf)
}

/// The cube as OBJ text: eight vertices, six quads. With materials, faces are split between
/// them in order (`usemtl`), and an `mtllib cube.mtl` line is written.
pub fn cube_obj(scale: f32, materials: &[&str]) -> Vec<u8> {
    let (pos, _) = cube_indexed(scale);
    let mut s = String::from("# testkit cube\no Cube\n");
    if !materials.is_empty() {
        s.push_str("mtllib cube.mtl\n");
    }
    for p in &pos {
        s.push_str(&format!("v {} {} {}\n", p[0], p[1], p[2]));
    }
    for (f, (_, q)) in cube_faces(scale).iter().enumerate() {
        if !materials.is_empty() {
            s.push_str(&format!("usemtl {}\n", materials[f * materials.len() / 6]));
        }
        let ids: Vec<usize> = q.iter().map(|p| pos.iter().position(|x| x == p).unwrap() + 1).collect();
        s.push_str(&format!("f {} {} {} {}\n", ids[0], ids[1], ids[2], ids[3]));
    }
    s.into_bytes()
}

/// An MTL file defining `materials`, the first with a diffuse texture `tex.png` when `textured`.
pub fn cube_mtl(materials: &[&str], textured: bool) -> Vec<u8> {
    let mut s = String::new();
    for (i, m) in materials.iter().enumerate() {
        s.push_str(&format!("newmtl {m}\nKd 0.8 0.2 0.2\n"));
        if textured && i == 0 {
            s.push_str("map_Kd tex.png\n");
        }
    }
    s.into_bytes()
}

/// The cube as ASCII STL.
pub fn cube_stl_ascii(scale: f32) -> Vec<u8> {
    let mut s = String::from("solid testkit_cube\n");
    for (n, q) in cube_faces(scale) {
        for t in [[0, 1, 2], [0, 2, 3]] {
            s.push_str(&format!("  facet normal {} {} {}\n    outer loop\n", n[0], n[1], n[2]));
            for k in t {
                s.push_str(&format!("      vertex {} {} {}\n", q[k][0], q[k][1], q[k][2]));
            }
            s.push_str("    endloop\n  endfacet\n");
        }
    }
    s.push_str("endsolid testkit_cube\n");
    s.into_bytes()
}

/// The cube as binary STL (the header starts with "solid" on purpose, as many exporters do).
pub fn cube_stl_binary(scale: f32) -> Vec<u8> {
    let mut out = vec![0u8; 80];
    out[..18].copy_from_slice(b"solid testkit cube");
    out.extend(12u32.to_le_bytes());
    for (n, q) in cube_faces(scale) {
        for t in [[0, 1, 2], [0, 2, 3]] {
            out.extend(n.iter().flat_map(|v| v.to_le_bytes()));
            for k in t {
                out.extend(q[k].iter().flat_map(|v| v.to_le_bytes()));
            }
            out.extend(0u16.to_le_bytes());
        }
    }
    out
}

/// The cube as PLY: eight vertices, six quads, in ASCII or binary (little or big endian).
pub fn cube_ply(scale: f32, encoding: &str) -> Vec<u8> {
    let (pos, _) = cube_indexed(scale);
    let quads: Vec<Vec<u32>> = cube_faces(scale).iter().map(|(_, q)| q.iter().map(|p| pos.iter().position(|x| x == p).unwrap() as u32).collect()).collect();
    let mut out = format!(
        "ply\nformat {encoding} 1.0\ncomment Generated by testkit\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\nelement face {}\nproperty list uchar int vertex_indices\nend_header\n",
        pos.len(),
        quads.len()
    )
    .into_bytes();
    match encoding {
        "ascii" => {
            for p in &pos {
                out.extend(format!("{} {} {}\n", p[0], p[1], p[2]).bytes());
            }
            for q in &quads {
                out.extend(format!("4 {} {} {} {}\n", q[0], q[1], q[2], q[3]).bytes());
            }
        }
        _ => {
            let be = encoding == "binary_big_endian";
            for p in &pos {
                for v in p {
                    out.extend(if be { v.to_be_bytes() } else { v.to_le_bytes() });
                }
            }
            for q in &quads {
                out.push(4);
                for i in q {
                    out.extend(if be { (*i as i32).to_be_bytes() } else { (*i as i32).to_le_bytes() });
                }
            }
        }
    }
    out
}
