//! 3D model files: glTF 2.0 (`.gltf` with embedded or resolved buffers, and `.glb`), Wavefront
//! OBJ (with MTL material names), STL (ASCII and binary) and PLY (ASCII, binary little and big
//! endian). Each parser fills one [`Model3dReport`]: counts, bounds, materials, textures, skins,
//! animations and a list of health issues with a severity.
//!
//! Pure and bounded: bytes in, a report out, no I/O. Files a model refers to (a `.bin`, an `.mtl`,
//! texture pictures) are asked for through a [`Resolver`] the caller supplies; without one they
//! are listed as not read. Input size, vertices and triangles examined, listed items and
//! topology work all have limits; a limit reached sets `truncated` and the coverage numbers say
//! how much was examined. No input can cause a panic.

mod compare;
mod geometry;
mod gltf;
mod gltf_data;
mod image;
mod obj;
mod ply;
mod stl;
#[cfg(test)]
mod tests;

pub use compare::{Comparison, Part, compare};

use crate::FormatError;
use serde::Serialize;

/// Largest model file read into memory (256 MiB).
pub const MAX_INPUT: usize = 256 << 20;
/// Largest file a model refers to (a buffer or an MTL) that is read through the resolver.
pub const MAX_EXTERNAL: usize = 128 << 20;
/// Bytes asked for when only a picture's header is needed (its width and height).
pub const IMAGE_HEADER_BYTES: usize = 256 << 10;
/// Most vertices examined for geometry checks (bounds, issues, shape).
pub const MAX_VERTICES: usize = 4_000_000;
/// Most triangles examined for geometry checks.
pub const MAX_TRIANGLES: usize = 8_000_000;
/// Most triangles whose edges are counted for the manifold and winding checks.
pub const MAX_TOPOLOGY_TRIANGLES: usize = 1_000_000;
/// Most materials, images, skins, animations and extensions listed.
pub const MAX_LISTED: usize = 512;
/// Triangle count above which a model is called heavy for real-time use.
pub const HUGE_TRIANGLES: u64 = 1_000_000;
/// Widest texture side that most real-time renderers accept.
pub const MAX_TEXTURE_SIDE: u32 = 8192;

/// Asks for a file a model refers to: its URI as written (relative, already percent-decoded by
/// the parser) and the most bytes wanted. Returns `None` when the file can't or mustn't be read.
pub type Resolver<'r> = &'r dyn Fn(&str, usize) -> Option<Vec<u8>>;

/// The file format, as read from the bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Gltf,
    Glb,
    Obj,
    StlAscii,
    StlBinary,
    PlyAscii,
    PlyBinaryLe,
    PlyBinaryBe,
}

impl Format {
    /// A short name people read.
    pub fn label(self) -> &'static str {
        match self {
            Format::Gltf => "glTF (JSON)",
            Format::Glb => "glTF binary (GLB)",
            Format::Obj => "Wavefront OBJ",
            Format::StlAscii => "STL (ASCII)",
            Format::StlBinary => "STL (binary)",
            Format::PlyAscii => "PLY (ASCII)",
            Format::PlyBinaryLe => "PLY (binary, little endian)",
            Format::PlyBinaryBe => "PLY (binary, big endian)",
        }
    }
}

/// How serious an issue is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// One health finding.
#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub severity: Severity,
    /// Stable id (`non_finite_positions`, `missing_uvs`, ...).
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// True when the finding is a rule of thumb rather than a fact read from the file.
    pub heuristic: bool,
}

/// Counts read from the file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Counts {
    /// Vertices as the file stores them (STL stores three per triangle).
    pub vertices: u64,
    /// Triangles after triangulating every face.
    pub triangles: u64,
    /// Faces before triangulation (OBJ and PLY), 0 where the format stores only triangles.
    pub faces: u64,
    /// Four-sided faces before triangulation.
    pub quads: u64,
    /// Faces with more than four sides before triangulation.
    pub ngons: u64,
    /// Point and line primitives (drawn but not triangles).
    pub points: u64,
    pub lines: u64,
    pub meshes: u64,
    /// glTF primitives (draw calls); OBJ material groups.
    pub primitives: u64,
    pub nodes: u64,
    pub scenes: u64,
    /// OBJ `o` and `g` names.
    pub objects: u64,
    pub materials: u64,
    pub textures: u64,
    pub images: u64,
}

/// Axis-aligned bounds of the examined geometry, in file units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub size: [f64; 3],
    pub center: [f64; 3],
    pub diagonal: f64,
    /// `geometry` (computed from vertices) or `declared` (glTF accessor min/max when the
    /// vertex data couldn't be read).
    pub source: &'static str,
}

/// A guess at the unit, always labelled a guess.
#[derive(Debug, Clone, Serialize)]
pub struct UnitGuess {
    pub unit: &'static str,
    pub basis: String,
    pub is_guess: bool,
}

/// A texture a material uses.
#[derive(Debug, Clone, Serialize)]
pub struct TextureSlot {
    /// `base_color`, `metallic_roughness`, `normal`, `occlusion`, `emissive`, `diffuse`, ...
    pub slot: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<u64>,
    /// File name for OBJ/MTL and PLY maps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub uv_set: u32,
}

/// A material.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Material {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_color: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metallic: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roughness: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alpha_mode: Option<String>,
    pub double_sided: bool,
    pub textures: Vec<TextureSlot>,
    /// Whether any face or primitive refers to this material.
    pub used: bool,
}

/// A picture a model carries or refers to.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ImageInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// `embedded` (inside the model), `external` (a file beside it) or `missing`.
    pub storage: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedded_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// Vertex attributes present anywhere in the model.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Attributes {
    pub uv_sets: u32,
    pub normals: bool,
    pub tangents: bool,
    pub vertex_colors: bool,
    pub joints: bool,
    pub weights: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Skin {
    pub name: String,
    pub joints: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Animation {
    pub name: String,
    pub channels: u64,
    pub samplers: u64,
    /// Seconds, from the largest sampler input time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
}

/// A file the model refers to.
#[derive(Debug, Clone, Serialize)]
pub struct ExternalRef {
    pub uri: String,
    /// `buffer`, `image`, `mtl` or `texture`.
    pub kind: &'static str,
    pub read: bool,
}

/// Connectivity measured on the examined triangles, after welding vertices at equal positions.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Topology {
    pub triangles_examined: u64,
    pub welded_vertices: u64,
    /// Edges used by one triangle (an open border).
    pub boundary_edges: u64,
    /// Edges used by more than two triangles.
    pub non_manifold_edges: u64,
    /// Edges walked twice in the same direction: neighbouring triangles wound oppositely.
    pub inconsistent_winding_edges: u64,
    pub degenerate_triangles: u64,
    /// Vertices whose position and attributes repeat another vertex, over all vertices
    /// (indexed formats only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_vertex_ratio: Option<f64>,
    /// No boundary or non-manifold edges.
    pub closed: bool,
    /// Signed volume (file units cubed) when closed; negative means the faces point inward.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_volume: Option<f64>,
}

/// How much geometry the checks examined.
#[derive(Debug, Clone, Default, Serialize)]
pub struct GeometryCoverage {
    pub vertices_examined: u64,
    pub vertices_total: u64,
    pub triangles_examined: u64,
    pub triangles_total: u64,
}

/// Everything read from one model file.
#[derive(Debug, Clone, Serialize)]
pub struct Model3dReport {
    pub format: Format,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
    pub size_bytes: u64,
    pub counts: Counts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    pub unit_guess: UnitGuess,
    pub materials: Vec<Material>,
    pub images: Vec<ImageInfo>,
    pub attributes: Attributes,
    pub skins: Vec<Skin>,
    /// Most morph targets on any one primitive.
    pub morph_targets: u64,
    pub animations: Vec<Animation>,
    pub extensions_used: Vec<String>,
    pub extensions_required: Vec<String>,
    pub external_files: Vec<ExternalRef>,
    pub topology: Topology,
    /// Heuristic shape descriptor: the area-weighted share of surface at each distance from the
    /// surface centroid, in 16 bins from 0 to the farthest point. Scale-free; blind to detail.
    pub shape_histogram: Vec<f64>,
    pub issues: Vec<Issue>,
    pub notes: Vec<String>,
    /// A limit stopped the geometry checks or a list; see `coverage` and `notes`.
    pub truncated: bool,
    pub coverage: GeometryCoverage,
    /// Union of glTF accessor bounds, used when vertex data can't be read.
    #[serde(skip)]
    declared_bounds: Option<([f64; 3], [f64; 3])>,
}

impl Model3dReport {
    fn new(format: Format, size: usize) -> Self {
        Model3dReport {
            format,
            format_version: None,
            generator: None,
            size_bytes: size as u64,
            counts: Counts::default(),
            bounds: None,
            unit_guess: UnitGuess { unit: "unknown", basis: String::new(), is_guess: true },
            materials: Vec::new(),
            images: Vec::new(),
            attributes: Attributes::default(),
            skins: Vec::new(),
            morph_targets: 0,
            animations: Vec::new(),
            extensions_used: Vec::new(),
            extensions_required: Vec::new(),
            external_files: Vec::new(),
            topology: Topology::default(),
            shape_histogram: Vec::new(),
            issues: Vec::new(),
            notes: Vec::new(),
            truncated: false,
            coverage: GeometryCoverage::default(),
            declared_bounds: None,
        }
    }

    fn issue(&mut self, severity: Severity, code: &'static str, message: impl Into<String>, count: Option<u64>, heuristic: bool) {
        self.issues.push(Issue { severity, code, message: message.into(), count, heuristic });
    }

    fn note(&mut self, text: impl Into<String>) {
        if self.notes.len() < MAX_LISTED {
            self.notes.push(text.into());
        }
    }

    /// The worst severity among the issues, if any.
    pub fn worst(&self) -> Option<Severity> {
        self.issues.iter().map(|i| i.severity).max()
    }
}

/// Which format `bytes` hold, from their content first and the file name's extension second.
pub fn detect(bytes: &[u8], name: &str) -> Option<Format> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if bytes.starts_with(b"glTF") {
        return Some(Format::Glb);
    }
    if bytes.starts_with(b"ply\n") || bytes.starts_with(b"ply\r\n") {
        return ply::format_of(bytes);
    }
    if let Some(f) = stl::format_of(bytes, ext == "stl") {
        return Some(f);
    }
    let head = bytes.get(..bytes.len().min(4096)).unwrap_or(&[]);
    let text = String::from_utf8_lossy(head);
    let first = text.trim_start_matches('\u{feff}').trim_start();
    if first.starts_with('{') && (ext == "gltf" || text.contains("\"asset\"")) {
        return Some(Format::Gltf);
    }
    match ext.as_str() {
        "obj" => Some(Format::Obj),
        "gltf" => Some(Format::Gltf),
        "glb" => Some(Format::Glb),
        "ply" => ply::format_of(bytes),
        _ => obj::looks_like_obj(&text).then_some(Format::Obj),
    }
}

/// Whether a file name's extension is one of the model formats read here.
pub fn is_model_extension(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "gltf" | "glb" | "obj" | "stl" | "ply")
}

/// Read a model. `name` is the file name (its extension helps tell OBJ from plain text);
/// `resolve` fetches files the model refers to.
pub fn inspect(bytes: &[u8], name: &str, resolve: Option<Resolver<'_>>) -> Result<Model3dReport, FormatError> {
    if bytes.len() > MAX_INPUT {
        return Err(FormatError::TooLarge(format!("{} bytes; the limit is {MAX_INPUT}", bytes.len())));
    }
    let format = detect(bytes, name).ok_or_else(|| FormatError::Unsupported("not a glTF, GLB, OBJ, STL or PLY model".into()))?;
    let mut report = Model3dReport::new(format, bytes.len());
    let mut geom = geometry::Geom::default();
    match format {
        Format::Gltf | Format::Glb => gltf::read(bytes, format, resolve, &mut report, &mut geom)?,
        Format::Obj => obj::read(bytes, resolve, &mut report, &mut geom)?,
        Format::StlAscii | Format::StlBinary => stl::read(bytes, format, &mut report, &mut geom)?,
        Format::PlyAscii | Format::PlyBinaryLe | Format::PlyBinaryBe => ply::read(bytes, format, resolve, &mut report, &mut geom)?,
    }
    geometry::finish(&mut report, &geom);
    Ok(report)
}

/// Decode `%XX` escapes in a relative URI; `None` when the result isn't UTF-8.
pub(crate) fn percent_decode(uri: &str) -> Option<String> {
    let b = uri.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%' {
            let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(v) = hex {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// Push to a list unless it is full; returns false (and the caller notes truncation) when full.
pub(crate) fn push_capped<T>(list: &mut Vec<T>, item: T) -> bool {
    if list.len() >= MAX_LISTED {
        return false;
    }
    list.push(item);
    true
}
