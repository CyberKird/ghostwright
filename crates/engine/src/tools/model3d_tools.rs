//! 3D model tools (the `model3d` toolset): read a glTF, GLB, OBJ, STL or PLY file with real
//! measurements and health checks, and judge a rebuilt model against the original.
//!
//! Gating: a model's meshes, materials and structure are inside the file, so both tools read
//! the original and are Deep-only (they're not in `clean_room::TOOLS`), like every other file
//! reader, even when the person made the file. Files a model refers to (a `.bin`, an `.mtl`,
//! textures) are read only from the model's own folder or below; nothing is ever written.

use super::native_common::spec;
use super::static_input::{self, builder, format_err};
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_evidence::{Authority, Confidence, Coverage, CoverageStatus, Limitation, Location, ToolError};
use craft_anything_formats::model3d::{self, Model3dReport};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// This group's id.
pub const TOOLSET: Toolset = Toolset::Custom("model3d");
/// Items of each list shown in a summary.
const SUMMARY_ITEMS: usize = 20;

pub fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "assets_model_inspect",
            "3D model report",
            "Read a 3D model file (glTF 2.0 .gltf/.glb, Wavefront OBJ with its MTL, STL ASCII/binary, PLY ASCII/binary) with a built-in parser: format and version, the exporter, vertices and triangles (and OBJ/PLY quads and n-gons before triangulation), bounding box and size with a unit guess (labelled a guess), meshes, nodes and scenes, materials (base colour, metallic/roughness, alpha mode, double sided, textures), images (MIME, embedded size, width and height from PNG/JPEG/WebP/KTX2 headers), UV sets, normals, tangents, vertex colours, skins, morph targets, animations (names, channels, duration), extensions used and required, connectivity (welded vertices, open and non-manifold edges, winding) and a list of issues with severity (NaN/Inf, out-of-range indices, degenerate triangles, duplicate vertices, non-manifold edges, flipped or zero normals, missing UVs under a texture, textures over 8192 px, huge triangle counts, unused materials). Files the model refers to are read from its own folder only. Bounded: vertex, triangle and list limits set `truncated` with coverage. `detail`: summary (default) or complete. Nothing is rendered or written.",
            "See what a 3D model is made of: its size, parts, materials, textures, animations and any problems.",
            TOOLSET,
            Effects::EVIDENCE | Effects::CARRIES_TARGET_CONTENT,
            Requires::Nothing,
            schema_of::<InspectParams>,
            assets_model_inspect,
        ),
        spec(
            "assets_models_compare",
            "Compare two 3D models",
            "Judge a rebuilt 3D model against the original (any two of glTF, GLB, OBJ, STL, PLY): differences in counts, proportions after normalising each bounding box by its largest side (axes as stored; a sorted, orientation-free score is shown too), material and texture sets, UV/normal/colour/skin/animation/morph presence, and a heuristic distance-to-centroid shape histogram, folded into one `similarity` from 0 to 1 with each part and its weight. Says what it can't judge: shape detail beyond those measures, texture pixels, how materials look, motion, UV layout.",
            "Check how close a rebuilt 3D model is to the original, with a score and the differences.",
            TOOLSET,
            Effects::EVIDENCE | Effects::CARRIES_TARGET_CONTENT,
            Requires::Nothing,
            schema_of::<CompareParams>,
            assets_models_compare,
        ),
    ]
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Detail {
    /// Counts, bounds, issues and the first items of each list.
    #[default]
    Summary,
    /// Every list in full (within the parser's limits).
    Complete,
}

fn d_true() -> bool {
    true
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectParams {
    /// Absolute path of a .gltf, .glb, .obj, .stl or .ply file; the active target when omitted.
    #[serde(default)]
    pub path: Option<String>,
    /// summary (default) or complete.
    #[serde(default)]
    pub detail: Detail,
    /// Read files the model refers to (.bin buffers, .mtl, texture headers) from its folder (default true).
    #[serde(default = "d_true")]
    pub referenced_files: bool,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompareParams {
    /// Absolute path of the original model; the active target when omitted.
    #[serde(default)]
    pub original: Option<String>,
    /// Absolute path of the rebuilt model.
    pub rebuilt: String,
    /// Read files each model refers to from its own folder (default true).
    #[serde(default = "d_true")]
    pub referenced_files: bool,
}

/// Read `uri` (relative, as the model wrote it) from `dir` or below, at most `max` bytes.
/// Absolute paths, drive letters, schemes, `..` and links that leave `dir` are refused.
fn read_beside(dir: &Path, uri: &str, max: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let rel = uri.replace('\\', "/");
    if rel.is_empty() || rel.starts_with('/') || rel.contains(':') || rel.split('/').any(|p| p == "..") {
        return None;
    }
    let base = dir.canonicalize().ok()?;
    let full = base.join(&rel).canonicalize().ok()?;
    if !full.starts_with(&base) {
        return None;
    }
    let (file, _) = craft_anything_platform::fs::open_regular_file(&full).ok()?;
    let mut out = Vec::new();
    file.take(max as u64).read_to_end(&mut out).ok()?;
    Some(out)
}

struct Loaded {
    report: Model3dReport,
    input: static_input::Input,
}

fn read_model(ctx: &Ctx<'_>, path: Option<&str>, referenced: bool) -> Result<Loaded, ToolError> {
    let input = static_input::load(ctx, path, model3d::MAX_INPUT as u64)?;
    let dir: Option<PathBuf> = input.path.parent().map(Path::to_path_buf);
    let resolve = |uri: &str, max: usize| dir.as_deref().and_then(|d| read_beside(d, uri, max));
    let resolver: Option<model3d::Resolver<'_>> = if referenced { Some(&resolve) } else { None };
    let report = model3d::inspect(&input.bytes, &input.name, resolver).map_err(|e| format_err(e, "a 3D model (glTF, GLB, OBJ, STL or PLY)"))?;
    Ok(Loaded { report, input })
}

fn coverage(r: &Model3dReport) -> Coverage {
    let c = &r.coverage;
    let status = if r.truncated || c.triangles_examined < c.triangles_total || r.topology.triangles_examined < c.triangles_examined {
        CoverageStatus::Partial
    } else {
        CoverageStatus::Complete
    };
    Coverage { status, examined: Some(c.triangles_examined), total: Some(c.triangles_total), next_offset: None }
}

fn limitations(r: &Model3dReport) -> Vec<Limitation> {
    let mut l = vec![
        Limitation::new(
            "heuristics_labelled",
            "Issues marked heuristic (winding, inside out, flipped normals, huge counts) and the unit guess are rules of thumb, not facts from the file.",
        ),
        Limitation::new("not_rendered", "The model was not rendered: how it looks (lighting, shading, texture content) isn't judged."),
    ];
    if r.truncated {
        l.push(Limitation::new(
            "truncated",
            "A limit stopped the geometry checks or a list; coverage says how many triangles were examined, and notes say which limit.",
        ));
    }
    if r.topology.triangles_examined < r.coverage.triangles_examined {
        l.push(Limitation::new("topology_partial", "Edge, winding and shape checks examined only the first part of the triangles."));
    }
    if r.external_files.iter().any(|e| !e.read) {
        l.push(Limitation::new(
            "referenced_files_missing",
            "Some files the model refers to weren't read; what they hold (geometry, materials, texture sizes) is missing from the report.",
        ));
    }
    if r.extensions_required.iter().any(|e| e.contains("draco") || e.contains("meshopt")) {
        l.push(Limitation::new(
            "compressed_geometry",
            "Compressed geometry (Draco or meshopt) isn't decoded; counts and bounds are the file's declared values.",
        ));
    }
    l
}

fn summary_line(r: &Model3dReport, name: &str) -> String {
    let size = r.bounds.map(|b| format!(", {:.3} x {:.3} x {:.3} units ({})", b.size[0], b.size[1], b.size[2], r.unit_guess.unit)).unwrap_or_default();
    let errors = r.issues.iter().filter(|i| i.severity == model3d::Severity::Error).count();
    let warnings = r.issues.iter().filter(|i| i.severity == model3d::Severity::Warning).count();
    format!(
        "{name}: {}, {} vertices, {} triangles{size}, {} material(s), {} image(s), {} animation(s); {errors} error(s), {warnings} warning(s).",
        r.format.label(),
        r.counts.vertices,
        r.counts.triangles,
        r.counts.materials,
        r.counts.images,
        r.animations.len()
    )
}

fn summary_view(r: &Model3dReport) -> Value {
    let take = |v: Value| match v {
        Value::Array(a) => Value::Array(a.into_iter().take(SUMMARY_ITEMS).collect()),
        other => other,
    };
    let full = serde_json::to_value(r).unwrap_or(Value::Null);
    let mut out = serde_json::Map::new();
    for key in [
        "format",
        "format_version",
        "generator",
        "size_bytes",
        "counts",
        "bounds",
        "unit_guess",
        "attributes",
        "morph_targets",
        "topology",
        "issues",
        "truncated",
        "coverage",
        "notes",
    ] {
        if let Some(v) = full.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    for key in ["materials", "images", "skins", "animations", "extensions_used", "extensions_required", "external_files"] {
        if let Some(v) = full.get(key) {
            let total = v.as_array().map_or(0, Vec::len);
            out.insert(key.into(), take(v.clone()));
            if total > SUMMARY_ITEMS {
                out.insert(format!("{key}_total"), json!(total));
            }
        }
    }
    Value::Object(out)
}

fn assets_model_inspect(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: InspectParams = parse_params(params)?;
    let m = read_model(ctx, p.path.as_deref(), p.referenced_files)?;
    ctx.report(None, format!("Read 3D model {}", m.input.name));
    let r = &m.report;
    let result = match p.detail {
        Detail::Summary => summary_view(r),
        Detail::Complete => serde_json::to_value(r).map_err(|e| ToolError::internal(e.to_string()))?,
    };
    let ev = builder(
        ctx,
        "assets_model_inspect",
        m.input.subject.clone(),
        json!({"path": m.input.path, "detail": p.detail, "referenced_files": p.referenced_files}),
    )
    .result(result)
    .summary(summary_line(r, &m.input.name))
    .confidence(Confidence::Observed)
    .authority(Authority::OriginalFiles)
    .limitations(limitations(r))
    .coverage(coverage(r))
    .location(Location::new("path", m.input.path.display().to_string()))
    .build()?;
    Ok(ToolOutput::evidence(ev))
}

fn assets_models_compare(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: CompareParams = parse_params(params)?;
    let a = read_model(ctx, p.original.as_deref(), p.referenced_files)?;
    ctx.cancel.check()?;
    let b = read_model(ctx, Some(&p.rebuilt), p.referenced_files)?;
    let c = model3d::compare(&a.report, &b.report);
    let summary = format!(
        "{} vs {}: similarity {:.2} (proportions, triangles, shape histogram, materials, textures, features); {} difference(s).",
        a.input.name,
        b.input.name,
        c.similarity,
        c.differences.len()
    );
    let mut lims = vec![
        Limitation::new(
            "not_shape_fidelity",
            "The similarity measures counts, proportions and a coarse shape histogram; two different shapes can score high. See cannot_judge.",
        ),
        Limitation::new("shape_heuristic", "The shape histogram part is a heuristic descriptor, labelled so in parts."),
    ];
    if a.report.truncated || b.report.truncated {
        lims.push(Limitation::new("truncated", "At least one model hit a limit; its geometry measures cover only the examined part."));
    }
    let side = |r: &Model3dReport| json!({"format": r.format, "counts": r.counts, "bounds": r.bounds, "materials": r.materials.iter().map(|m| &m.name).take(SUMMARY_ITEMS).collect::<Vec<_>>(), "images": r.images.len(), "issues": r.issues.len(), "truncated": r.truncated});
    let partial = a.report.truncated || b.report.truncated;
    let ev = builder(
        ctx,
        "assets_models_compare",
        a.input.subject.clone(),
        json!({"original": a.input.path, "rebuilt": b.input.path, "referenced_files": p.referenced_files}),
    )
    .result(json!({
        "similarity": c.similarity,
        "parts": c.parts,
        "scale_ratio": c.scale_ratio,
        "normalisation": c.normalisation,
        "differences": c.differences,
        "cannot_judge": c.cannot_judge,
        "original": side(&a.report),
        "rebuilt": side(&b.report),
        "rebuilt_sha256": b.input.subject.sha256,
    }))
    .summary(summary)
    .confidence(Confidence::Derived)
    .authority(Authority::OriginalFiles)
    .limitations(lims)
    .coverage(Coverage {
        status: if partial { CoverageStatus::Partial } else { CoverageStatus::Complete },
        examined: Some(2),
        total: Some(2),
        next_offset: None,
    })
    .location(Location::new("path", a.input.path.display().to_string()))
    .build()?;
    Ok(ToolOutput::evidence(ev))
}

#[cfg(test)]
mod tests {
    use super::super::native_common::test_support::{call, call_err, engine_with};
    use crate::Engine;
    use craft_anything_testkit::model3d as fx;
    use craft_anything_testkit::temp_file;
    use serde_json::json;

    /// The test session runs in Deep mode.
    fn deep() -> Engine {
        Engine::new(crate::testing::session())
    }

    #[test]
    fn inspect_reads_the_active_target_and_a_path_alike() {
        let bytes = fx::cube_glb(1.0, &["Red"]);
        let e = engine_with("cube.glb", &bytes);
        let from_target = call(&e, "assets_model_inspect", json!({}));
        let p = temp_file("cube2.glb", &bytes);
        let from_path = call(&deep(), "assets_model_inspect", json!({"path": p, "detail": "complete"}));
        for v in [&from_target, &from_path] {
            assert_eq!(v["result"]["counts"]["triangles"], 12);
            assert_eq!(v["coverage"]["status"], "complete");
        }
        assert!(from_path["result"]["shape_histogram"].as_array().is_some_and(|h| !h.is_empty()), "complete has every field");
        assert!(from_target["result"].get("shape_histogram").is_none(), "summary keeps it short");
    }

    #[test]
    fn referenced_files_come_only_from_the_models_folder() {
        let dir = crate::testing::temp_dir();
        std::fs::write(dir.join("cube.obj"), fx::cube_obj(1.0, &["Red"])).unwrap();
        std::fs::write(dir.join("cube.mtl"), fx::cube_mtl(&["Red"], false)).unwrap();
        let e = deep();
        let v = call(&e, "assets_model_inspect", json!({"path": dir.join("cube.obj")}));
        assert_eq!(v["result"]["external_files"][0]["read"], true);
        let off = call(&e, "assets_model_inspect", json!({"path": dir.join("cube.obj"), "referenced_files": false}));
        assert_eq!(off["result"]["external_files"][0]["read"], false);
        assert!(super::read_beside(&dir, "../cube.mtl", 1024).is_none());
        assert!(super::read_beside(&dir, "C:/Windows/win.ini", 1024).is_none());
        assert!(super::read_beside(&dir, "cube.mtl", 1024).is_some());
    }

    #[test]
    fn compare_scores_a_scaled_copy_above_a_different_model() {
        let e = deep();
        let a = temp_file("orig.gltf", &fx::cube_gltf(1.0, &["Red"]));
        let b = temp_file("big.obj", &fx::cube_obj(4.0, &["Red"]));
        let c = temp_file("other.stl", b"solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 5 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n");
        let same = call(&e, "assets_models_compare", json!({"original": a, "rebuilt": b}));
        let other = call(&e, "assets_models_compare", json!({"original": a, "rebuilt": c}));
        assert!(same["result"]["similarity"].as_f64() > other["result"]["similarity"].as_f64(), "{same} {other}");
        assert!(same["result"]["cannot_judge"].as_array().is_some_and(|l| !l.is_empty()));
    }

    #[test]
    fn clean_room_refuses_both_and_a_non_model_is_a_plain_error() {
        let p = temp_file("cube.stl", &fx::cube_stl_ascii(1.0));
        let mut s = crate::testing::session();
        s.settings.deep_mode = false;
        let clean = Engine::new(s);
        assert!(crate::clean_room::is_refusal(&call_err(&clean, "assets_model_inspect", json!({"path": p}))));
        assert!(crate::clean_room::is_refusal(&call_err(&clean, "assets_models_compare", json!({"original": p, "rebuilt": p}))));
        let junk = temp_file("notes.txt", b"just some words\n");
        let err = call_err(&deep(), "assets_model_inspect", json!({"path": junk}));
        assert!(err.message.contains("3D model"), "{err:?}");
    }
}
