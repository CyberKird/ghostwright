//! Where video tools write and what they may read.
//!
//! Output always goes into the open project, never beside the video: `capture/video/<name>` for
//! a video being studied, `checks/video/<name>` for a rebuilt one being checked. Without a
//! project there is nowhere to write, and the tools say so.
//!
//! Clean room: a video is pictures and sound, watched as a viewer watches it, but a video file
//! someone hands over is still the original's own file. It is read in Clean room only when the
//! person added it to the project themselves, as a reference (`reference/`) or a message
//! attachment (`attachments/`), the same places their pictures of the original go; any other
//! video needs Deep mode. Reading the tools' own output folders touches no target and runs in
//! both modes.

use crate::tool::Ctx;
use crate::tools::interaction_tools::{inbox, really_inside, workspace_of};
use craft_anything_evidence::{ErrorCode, ToolError};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Written next to rea-video's files: which video the folder is about.
pub const SIDECAR: &str = "ghostwright-video.json";

/// What a video is in the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// A video being studied (output in `capture/video/`).
    #[default]
    Reference,
    /// A rebuilt video being checked (output in `checks/video/`).
    Rebuild,
}

/// The project folders video tools use.
pub struct Places {
    pub capture: PathBuf,
    pub checks: PathBuf,
    /// Folders holding what the person added themselves (pictures and videos of the original).
    pub added_by_person: Vec<PathBuf>,
}

/// The open project's folders, or why there are none.
pub fn places(ctx: &Ctx<'_>) -> Result<Places, ToolError> {
    if let Some(ws) = inbox(ctx).as_ref().and_then(workspace_of) {
        return Ok(Places { capture: ws.capture_dir(), checks: ws.checks_dir(), added_by_person: vec![ws.reference_dir(), ws.attachments_dir()] });
    }
    if let Some(p) = ctx.session.project.as_ref() {
        return Ok(Places { capture: p.root.join("capture"), checks: p.root.join("checks"), added_by_person: Vec::new() });
    }
    Err(ToolError::new(ErrorCode::FeatureMissing, "Video tools write their results into a project, and none is open.")
        .with_remediation("Open or start a project first; the results go into its capture/ or checks/ folder."))
}

/// Refuse a video Clean room may not read (see the module docs).
pub fn check_mode(ctx: &Ctx<'_>, places: &Places, video: &Path) -> Result<(), ToolError> {
    if !ctx.session.clean_room() || places.added_by_person.iter().any(|d| really_inside(d, video)) {
        return Ok(());
    }
    Err(ToolError::new(
        ErrorCode::FeatureMissing,
        "This video wasn't added to the project as a reference, so reading it means looking inside the original, which Clean room never does.",
    )
    .with_remediation("Add the video to the project's references (or attach it to a message) and use that copy, or turn on Deep mode.")
    .with_details(serde_json::json!({"reason": "clean_room", "tool": ctx.tool})))
}

/// An absolute path to an existing, non-empty regular file.
pub fn video_file(raw: &str) -> Result<PathBuf, ToolError> {
    let p = PathBuf::from(raw.trim());
    if raw.trim().is_empty() || !p.is_absolute() {
        return Err(ToolError::invalid(format!("path must be an absolute path to a video file (got {raw:?})")));
    }
    let meta = std::fs::metadata(&p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ToolError::new(ErrorCode::NotFound, format!("There is no file at {}.", p.display()))
        } else {
            ToolError::io(p.display(), e)
        }
    })?;
    if !meta.is_file() {
        return Err(ToolError::invalid(format!("{} is not a file.", p.display())));
    }
    if meta.len() == 0 {
        return Err(ToolError::invalid(format!("{} is empty.", p.display())));
    }
    Ok(p)
}

/// The output folder for a video: a readable stem plus the start of its hash, so two videos
/// with one name never share a folder and the same video always lands in the same one.
pub fn out_dir(places: &Places, purpose: Purpose, video: &Path, sha256: &str) -> PathBuf {
    let stem: String = video
        .file_stem()
        .map(|s| s.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(40).collect())
        .unwrap_or_default();
    let stem = if stem.trim_matches('_').is_empty() { "video".to_string() } else { stem };
    let base = match purpose {
        Purpose::Reference => &places.capture,
        Purpose::Rebuild => &places.checks,
    };
    base.join("video").join(format!("{stem}-{}", sha256.get(..12).unwrap_or(sha256)))
}

/// A folder named by the caller: it must be one of the project's video output folders.
pub fn existing_out(places: &Places, raw: &str) -> Result<PathBuf, ToolError> {
    let p = PathBuf::from(raw.trim());
    if !p.is_absolute() {
        return Err(ToolError::invalid(format!("folder must be an absolute path (got {raw:?})")));
    }
    let ok = [places.capture.join("video"), places.checks.join("video")].iter().any(|d| really_inside(d, &p) && p.is_dir());
    if !ok {
        return Err(ToolError::invalid(format!("{} is not a video folder of this project.", p.display()))
            .with_remediation("Pass the `folder` video_decompose returned (inside the project's capture/video or checks/video)."));
    }
    Ok(p)
}

/// SHA-256 of a file, read in chunks, stopping when cancelled.
pub fn sha256_file(path: &Path, cancel: &crate::tool::CancelToken) -> Result<String, ToolError> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(|e| ToolError::io(path.display(), e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        cancel.check()?;
        let n = f.read(&mut buf).map_err(|e| ToolError::io(path.display(), e))?;
        if n == 0 {
            break;
        }
        h.update(buf.get(..n).unwrap_or_default());
    }
    Ok(hex::encode(h.finalize()))
}

/// Which video a folder is about.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sidecar {
    pub video: PathBuf,
    pub name: String,
    pub sha256: String,
    pub purpose: Purpose,
}

pub fn write_sidecar(dir: &Path, s: &Sidecar) -> Result<(), ToolError> {
    let bytes = serde_json::to_vec_pretty(s).map_err(|e| ToolError::internal(e.to_string()))?;
    craft_anything_platform::fs::write_atomic(&dir.join(SIDECAR), &bytes)
}

/// The sidecar, when the folder has a readable one.
pub fn read_sidecar(dir: &Path) -> Option<Sidecar> {
    let p = dir.join(SIDECAR);
    let small = std::fs::metadata(&p).ok().is_some_and(|m| m.is_file() && m.len() <= 64 * 1024);
    small.then(|| std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok())).flatten()
}
