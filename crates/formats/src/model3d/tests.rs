use super::*;
use craft_anything_testkit::model3d as fx;
use craft_anything_testkit::{mutations, noise};

fn read(bytes: &[u8], name: &str) -> Model3dReport {
    inspect(bytes, name, None).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn codes(r: &Model3dReport) -> Vec<&'static str> {
    r.issues.iter().map(|i| i.code).collect()
}

fn all_cubes(scale: f32) -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("cube.gltf", fx::cube_gltf(scale, &[])),
        ("cube.glb", fx::cube_glb(scale, &[])),
        ("cube.obj", fx::cube_obj(scale, &[])),
        ("cube_a.stl", fx::cube_stl_ascii(scale)),
        ("cube_b.stl", fx::cube_stl_binary(scale)),
        ("cube_a.ply", fx::cube_ply(scale, "ascii")),
        ("cube_le.ply", fx::cube_ply(scale, "binary_little_endian")),
        ("cube_be.ply", fx::cube_ply(scale, "binary_big_endian")),
    ]
}

#[test]
fn the_same_cube_reads_alike_in_every_format() {
    let mut formats = std::collections::BTreeSet::new();
    for (name, bytes) in all_cubes(1.0) {
        let r = read(&bytes, name);
        formats.insert(format!("{:?}", r.format));
        assert_eq!(r.counts.triangles, 12, "{name}");
        assert!([8, 24, 36].contains(&r.counts.vertices), "{name}: {} vertices", r.counts.vertices);
        let b = r.bounds.unwrap_or_else(|| panic!("{name} has no bounds"));
        assert_eq!((b.min, b.max, b.source), ([-1.0; 3], [1.0; 3], "geometry"), "{name}");
        assert!(r.topology.closed, "{name}: the cube is a closed shell");
        assert_eq!(r.topology.welded_vertices, 8, "{name}");
        assert!(r.topology.signed_volume.is_some_and(|v| v > 0.0), "{name}: faces point outward");
        assert!(r.worst() < Some(Severity::Warning), "{name}: {:?}", r.issues);
        assert!(!r.truncated, "{name}");
    }
    assert_eq!(formats.len(), 8, "every flavour is told apart: {formats:?}");
}

#[test]
fn a_scaled_copy_compares_as_similar_and_a_missing_material_compares_lower() {
    let orig = read(&fx::cube_gltf(1.0, &["Red"]), "a.gltf");
    let scaled = read(&fx::cube_glb(3.0, &["Red"]), "b.glb");
    let same = compare(&orig, &scaled);
    assert!(same.similarity > 0.95, "{same:?}");
    assert!(same.scale_ratio.is_some_and(|s| s > 2.9 && s < 3.1));

    let two = read(&fx::cube_obj(1.0, &["Red", "Blue"]), "two.obj");
    let one = read(&fx::cube_obj(1.0, &["Red"]), "one.obj");
    let twin = read(&fx::cube_obj(2.0, &["Red", "Blue"]), "twin.obj");
    let full = compare(&two, &twin).similarity;
    let less = compare(&two, &one);
    assert!(less.similarity < full, "{} vs {full}", less.similarity);
    assert!(less.differences.iter().any(|d| d.contains("blue")), "{:?}", less.differences);
    assert!(!less.cannot_judge.is_empty());
}

#[test]
fn a_rotated_or_different_shape_scores_lower() {
    let cube = read(&fx::cube_obj(1.0, &[]), "c.obj");
    let slab = read(b"v -1 -1 -0.1\nv 1 -1 -0.1\nv 1 1 -0.1\nv -1 1 -0.1\nf 1 2 3 4\n", "slab.obj");
    assert!(compare(&cube, &slab).similarity < compare(&cube, &cube).similarity);
}

#[test]
fn a_nan_vertex_is_an_error() {
    let mut obj = fx::cube_obj(1.0, &[]);
    obj.extend(b"v nan 0 0\nf 1 2 9\n");
    let r = read(&obj, "nan.obj");
    assert!(codes(&r).contains(&"non_finite_positions"), "{:?}", r.issues);
    let b = r.bounds.unwrap();
    assert!(b.min.iter().chain(&b.max).all(|v| v.is_finite()), "NaN stays out of the bounds");
}

#[test]
fn obj_counts_faces_before_triangulation_and_reads_mtl_through_the_resolver() {
    let mtl = fx::cube_mtl(&["Red", "Blue", "Spare"], true);
    let png: Vec<u8> = [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &9000u32.to_be_bytes(), &512u32.to_be_bytes()].concat();
    let resolve = |name: &str, _max: usize| match name {
        "cube.mtl" => Some(mtl.clone()),
        "tex.png" => Some(png.clone()),
        _ => None,
    };
    let r = inspect(&fx::cube_obj(1.0, &["Red", "Blue"]), "cube.obj", Some(&resolve)).unwrap();
    assert_eq!((r.counts.faces, r.counts.quads, r.counts.ngons, r.counts.triangles), (6, 6, 0, 12));
    let c = codes(&r);
    for want in ["unused_materials", "missing_uvs", "texture_too_large"] {
        assert!(c.contains(&want), "{want}: {:?}", r.issues);
    }
    assert!(r.materials.iter().any(|m| m.name == "Red" && m.used && !m.textures.is_empty()));
    assert!(r.external_files.iter().all(|e| e.read));
    let without = read(&fx::cube_obj(1.0, &["Red"]), "cube.obj");
    assert!(codes(&without).contains(&"external_not_read"));
}

#[test]
fn flipped_and_broken_geometry_is_reported() {
    // One face of the cube wound the other way.
    let obj = String::from_utf8(fx::cube_obj(1.0, &[])).unwrap();
    let flipped: String = obj
        .lines()
        .enumerate()
        .map(|(i, l)| {
            if l.starts_with("f ") && i == obj.lines().position(|l| l.starts_with("f ")).unwrap() {
                let mut w: Vec<&str> = l.split(' ').collect();
                w[1..].reverse();
                w.join(" ")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let r = read(flipped.as_bytes(), "flip.obj");
    assert!(codes(&r).contains(&"inconsistent_winding"), "{:?}", r.issues);

    let r = read(b"v 0 0 0\nv 1 0 0\nv 2 0 0\nv 0 1 0\nv 0 0 1\nf 1 2 3\nf 1 2 4\nf 2 1 4\nf 1 2 5\nf 1 2 99\n", "bad.obj");
    let c = codes(&r);
    for want in ["degenerate_triangles", "index_out_of_range", "non_manifold_edges"] {
        assert!(c.contains(&want), "{want}: {:?}", r.issues);
    }
}

#[test]
fn stl_normals_against_the_winding_are_flagged() {
    let mut stl = fx::cube_stl_binary(1.0);
    for t in 0..12 {
        let at = 84 + t * 50;
        for k in 0..3 {
            let v = f32::from_le_bytes(stl[at + k * 4..at + k * 4 + 4].try_into().unwrap());
            stl[at + k * 4..at + k * 4 + 4].copy_from_slice(&(-v).to_le_bytes());
        }
    }
    let r = read(&stl, "inv.stl");
    assert!(codes(&r).contains(&"flipped_normals"), "{:?}", r.issues);
}

#[test]
fn gltf_reports_materials_skins_animations_and_extensions() {
    let bytes = fx::cube_gltf_with(|j| {
        j["materials"] = serde_json::json!([{"name": "Skin", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}, {"name": "Unused"}]);
        j["meshes"][0]["primitives"][0]["material"] = serde_json::json!(0);
        j["textures"] = serde_json::json!([{"source": 0}]);
        j["images"] = serde_json::json!([{"uri": "skin.png"}]);
        j["nodes"] = serde_json::json!([{"mesh": 0, "children": [1]}, {"name": "Hip", "children": [2]}, {"name": "Knee"}]);
        j["skins"] = serde_json::json!([{"joints": [1, 2]}]);
        j["animations"] = serde_json::json!([{"name": "Walk", "channels": [{"sampler": 0, "target": {"node": 1, "path": "rotation"}}], "samplers": [{"input": 0, "output": 0}]}]);
        j["extensionsUsed"] = serde_json::json!(["KHR_materials_unlit"]);
    });
    let r = read(&bytes, "rig.gltf");
    assert_eq!(r.skins.first().map(|s| (s.joints, s.root.as_deref())), Some((2, Some("Hip"))));
    assert_eq!(r.animations.first().map(|a| a.name.as_str()), Some("Walk"));
    assert!(r.animations[0].duration_s.is_some_and(|d| d > 0.0));
    assert_eq!(r.extensions_used, ["KHR_materials_unlit"]);
    let c = codes(&r);
    for want in ["missing_uvs", "unused_materials", "external_not_read"] {
        assert!(c.contains(&want), "{want}: {:?}", r.issues);
    }
    assert_eq!(r.unit_guess.unit, "metre");
}

#[test]
fn gltf_node_transforms_move_the_bounds() {
    let bytes = fx::cube_gltf_with(|j| j["nodes"][0]["translation"] = serde_json::json!([10.0, 0.0, 0.0]));
    let b = read(&bytes, "moved.gltf").bounds.unwrap();
    assert!(b.min[0] > 8.0 && b.max[0] < 12.0, "{b:?}");
    let mirrored = fx::cube_gltf_with(|j| j["nodes"][0]["scale"] = serde_json::json!([-1.0, 1.0, 1.0]));
    let r = read(&mirrored, "mirror.gltf");
    assert!(r.topology.signed_volume.is_some_and(|v| v > 0.0), "a mirror keeps the faces outward: {:?}", r.issues);
    assert!(!codes(&r).contains(&"flipped_normals"));
}

#[test]
fn hostile_inputs_do_not_panic() {
    for (name, bytes) in all_cubes(1.0) {
        for m in mutations(&bytes) {
            let _ = inspect(&m, name, None);
        }
    }
    for seed in 0..48 {
        let n = noise(seed, 1024);
        for name in ["x.gltf", "x.glb", "x.obj", "x.stl", "x.ply"] {
            let _ = inspect(&n, name, None);
        }
        let mut glb = b"glTF\x02\0\0\0".to_vec();
        glb.extend(&n);
        let _ = inspect(&glb, "n.glb", None);
        let mut ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 4000000000\nproperty float x\nelement face 9\nproperty list uint int vertex_indices\nend_header\n".to_vec();
        ply.extend(&n);
        let _ = inspect(&ply, "n.ply", None);
    }
}

#[test]
fn lying_headers_and_out_of_range_data_are_reported_not_trusted() {
    // A GLB chunk claiming more bytes than the file has.
    let mut glb = fx::cube_glb(1.0, &[]);
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let bin_at = 20 + json_len;
    glb[bin_at..bin_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let r = read(&glb, "long.glb");
    assert!(codes(&r).contains(&"glb_chunk_past_end"), "{:?}", r.issues);
    assert!(r.bounds.is_some_and(|b| b.source == "declared"), "falls back to the accessor bounds");

    // An accessor pointing outside its buffer view, and an index past the vertices.
    let r = read(&fx::cube_gltf_with(|j| j["accessors"][0]["count"] = serde_json::json!(4_000_000_000u64)), "oob.gltf");
    assert!(codes(&r).contains(&"accessor_out_of_bounds"), "{:?}", r.issues);
    let r = read(&fx::cube_gltf_with(|j| j["accessors"][2]["byteOffset"] = serde_json::json!(u64::MAX)), "off.gltf");
    assert!(codes(&r).contains(&"accessor_out_of_bounds"));

    // A node that is its own child.
    let r = read(&fx::cube_gltf_with(|j| j["nodes"][0]["children"] = serde_json::json!([0])), "loop.gltf");
    assert!(codes(&r).contains(&"node_depth"));

    // A binary STL promising far more triangles than it holds.
    let mut stl = fx::cube_stl_binary(1.0);
    stl[80..84].copy_from_slice(&u32::MAX.to_le_bytes());
    let r = read(&stl, "lie.stl");
    assert_eq!(r.counts.triangles, 12);
    assert!(codes(&r).contains(&"count_past_end"));

    // A PLY body shorter than its header says.
    let ply = fx::cube_ply(1.0, "binary_little_endian");
    let r = read(&ply[..ply.len() - 10], "short.ply");
    assert!(codes(&r).contains(&"body_short"));

    // Deeply nested JSON is refused, not recursed into without end.
    let deep = format!("{{\"asset\":{{\"version\":\"2.0\"}},\"x\":{}{}}}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(inspect(deep.as_bytes(), "deep.gltf", None).is_err());
}

#[test]
fn huge_counts_stop_at_the_limits_with_coverage() {
    let mut s = String::from("v 0 0 0\nv 1 0 0\nv 0 1 0\n");
    for _ in 0..(MAX_TOPOLOGY_TRIANGLES / 4 + 10) {
        s.push_str("f 1 2 3\nf 1 2 3\nf 1 2 3\nf 1 2 3\n");
    }
    let r = read(s.as_bytes(), "many.obj");
    assert!(r.topology.triangles_examined < r.counts.triangles);
    assert_eq!(r.coverage.triangles_total, r.counts.triangles);
}
