//! Runner for the optional rea-video engine (github.com/JuneYaooo/rea-video, Apache-2.0, Python):
//! it takes a video apart shot by shot on this computer. Three steps are used, each a separate
//! run of its command line:
//!
//! 1. `decompose`: cuts, frames, pixel statistics, OCR of on-screen text, audio and (optionally)
//!    voice and music separation, written to an output folder (`breakdown.json` and images);
//! 2. `review`: per-shot contact sheets and a `review_answers.json` template for someone who can
//!    look at pictures (the connected agent);
//! 3. `apply-review`: merges the filled answers into `breakdown.json` and the reports.
//!
//! Nothing is sent anywhere by these runs: the cloud vision model rea-video can call is always
//! switched off (`--no-vlm --no-whole`, and its `REA_VLM_*` variables removed). rea-video fetches
//! its own detector models from their publishers the first time it needs one; the speech and
//! stem models are checked here first ([`models_dir`]) so a run never starts a large download.

use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::cancel::CancelToken;
use craft_anything_platform::process::{Output, Process};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The engine id (settings key, `Requires::Engine`).
pub const ID: &str = "rea_video";
/// The analysis rea-video writes into its output folder.
pub const BREAKDOWN: &str = "breakdown.json";
/// What to look at, per shot, written by `review`.
pub const TASKS: &str = "review_tasks.json";
/// The answers template written by `review` and read by `apply-review`.
pub const ANSWERS: &str = "review_answers.json";
/// The largest JSON file read back from an output folder.
pub const MAX_JSON: u64 = 64 << 20;

/// The kinds of picture a shot can be made of (the keys of `label_probs`).
pub const LABELS: [&str; 11] =
    ["live_action", "ai_video", "avatar", "cg_3d", "code_render", "screen_capture", "still_motion", "static_hold", "anim_2d", "stop_motion", "film_footage"];
/// Where a still image in a shot came from.
pub const IMAGE_SOURCES: [&str; 5] = ["ai_image", "photo", "graphic", "screenshot", "unknown"];
/// Real material placed inside a shot.
pub const ASSET_KINDS: [&str; 7] = ["real_footage", "photo", "screenshot", "screen_recording", "product_photo", "logo", "ai_image"];
/// Generated edits made to filmed material.
pub const EDIT_KINDS: [&str; 7] = ["face_swap", "lip_sync", "restyle", "outfit_swap", "bg_replace", "object_edit", "beautify"];
/// What a shot does in the story.
pub const NARRATIVE_ROLES: [&str; 8] = ["hook", "context", "info", "proof", "turn", "payoff", "cta", "mood"];
/// Kinds of on-screen text.
pub const TEXT_KINDS: [&str; 6] = ["subtitle", "huazi", "title", "label", "counter", "scene"];

/// The stem-separation model rea-video uses (in [`models_dir`]).
pub const STEM_MODEL: &str = "UVR-MDX-NET-Inst_HQ_3.onnx";
/// The speech-recognition model folder and the files that show it is unpacked.
pub const SPEECH_MODEL_DIR: &str = "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17";
const SPEECH_MODEL_FILES: [&str; 2] = ["model.int8.onnx", "tokens.txt"];

/// What a person needs to do when rea-video (or the Python it runs on) is missing.
pub const INSTALL_HELP: &str = "Install rea-video by hand (github.com/JuneYaooo/rea-video, needs Python 3.10 or newer): clone it, create a virtual environment in it, run `pip install -e .`, then put its `rea-video` program on PATH or set its path in Settings → Engines.";

/// Where rea-video keeps its models: `REA_VIDEO_MODELS`, else `~/.cache/rea-video/models`.
pub fn models_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("REA_VIDEO_MODELS").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty())?;
    Some(Path::new(&home).join(".cache").join("rea-video").join("models"))
}

/// Whether the voice and music separation model is on disk, so separating starts no download.
pub fn stem_model_present(models: Option<&Path>) -> bool {
    models.is_some_and(|d| d.join(STEM_MODEL).is_file())
}

/// Whether the speech model is on disk, so a transcript starts no download (~160 MB).
pub fn speech_model_present(models: Option<&Path>) -> bool {
    models.is_some_and(|d| SPEECH_MODEL_FILES.iter().all(|f| d.join(SPEECH_MODEL_DIR).join(f).is_file()))
}

/// Which optional parts of `decompose` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecomposeOptions {
    /// Separate voice from music (slow).
    pub stems: bool,
    /// Transcribe speech locally.
    pub speech: bool,
    /// Read on-screen text.
    pub ocr: bool,
}

/// One rea-video program and the limits every run of it gets.
#[derive(Debug, Clone)]
pub struct ReaVideo {
    exe: PathBuf,
    timeout: Duration,
    cancel: CancelToken,
}

impl ReaVideo {
    pub fn new(exe: impl Into<PathBuf>, timeout: Duration, cancel: CancelToken) -> Self {
        ReaVideo { exe: exe.into(), timeout, cancel }
    }

    /// Take `video` apart into `out`. The report language is English.
    pub fn decompose(&self, video: &Path, out: &Path, opts: DecomposeOptions) -> Result<Output, ToolError> {
        let mut p = self.process().arg("decompose").arg("-o").arg(out).args(["--lang", "en", "--no-vlm", "--no-whole"]);
        if !opts.stems {
            p = p.arg("--no-stems");
        }
        if !opts.speech {
            p = p.arg("--no-asr");
        }
        if !opts.ocr {
            p = p.arg("--no-ocr");
        }
        self.finish(p.arg(video), "decompose")
    }

    /// Write the per-shot review tasks and a fresh answers template into `out`.
    pub fn review(&self, out: &Path) -> Result<Output, ToolError> {
        self.finish(self.process().arg("review").arg(out).arg("--force"), "review")
    }

    /// Merge `out/review_answers.json` into the breakdown, credited to `by`.
    pub fn apply_review(&self, out: &Path, by: &str) -> Result<Output, ToolError> {
        self.finish(self.process().arg("apply-review").arg(out).args(["--by", by, "--lang", "en"]), "apply-review")
    }

    fn process(&self) -> Process {
        let cancel = self.cancel.clone();
        Process::new(&self.exe)
            // Without these it stops at the first emoji it prints on a Windows console code page.
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            // Never the cloud vision model, whatever the person configured for rea-video itself.
            .env_remove("REA_VLM_BASE_URL")
            .env_remove("REA_VLM_API_KEY")
            .env_remove("REA_VLM_MODEL")
            .timeout(self.timeout)
            .stdout_cap(1 << 20)
            .stderr_cap(1 << 20)
            .cancel_when(move || cancel.is_cancelled())
            .label("rea-video")
            .remediation(INSTALL_HELP)
    }

    fn finish(&self, p: Process, step: &str) -> Result<Output, ToolError> {
        let out = p.run().map_err(|e| missing_or(e, step))?;
        if out.success {
            return Ok(out);
        }
        Err(failure(&out, step))
    }
}

/// A run that couldn't start: the program isn't there.
fn missing_or(e: ToolError, step: &str) -> ToolError {
    if e.code == ErrorCode::EngineMissing {
        return ToolError::new(ErrorCode::EngineMissing, format!("rea-video could not start ({step}): {}", e.message)).with_remediation(INSTALL_HELP);
    }
    e
}

/// Signs that the launcher ran but the Python behind it (or the package) is gone.
const NO_PYTHON: [&str; 7] = [
    "fatal error in launcher",
    "is not recognized as an internal or external command",
    "no python at",
    "no module named",
    "modulenotfounderror",
    "python: not found",
    "python3: not found",
];

/// A run that ended with an error: a missing Python is an engine problem, the rest a failure.
fn failure(out: &Output, step: &str) -> ToolError {
    let text = out.end_text();
    let lower = text.to_lowercase();
    let tail = craft_anything_platform::process::output_excerpt(&text);
    if matches!(out.code, Some(9009 | 127)) || NO_PYTHON.iter().any(|s| lower.contains(s)) {
        return ToolError::new(ErrorCode::EngineMissing, "rea-video was found, but the Python it runs on (or its package) is missing or broken.")
            .with_remediation(INSTALL_HELP)
            .with_details(serde_json::json!({"step": step, "exit_code": out.code, "output_end": tail}));
    }
    ToolError::new(ErrorCode::ProgramFailed, format!("rea-video {step} failed (exit code {}).", out.code.map_or_else(|| "none".to_string(), |c| c.to_string())))
        .with_remediation("Read output_end for its message. A video it cannot decode, a full disk or a broken install are the usual causes.")
        .with_details(serde_json::json!({"step": step, "exit_code": out.code, "output_end": tail}))
}

/// Read a JSON file rea-video wrote, bounded and checked: a missing file is `NotFound`, an
/// oversized one `OverLimit`, and bytes that aren't UTF-8 JSON `GarbledOutput`.
pub fn read_json(path: &Path) -> Result<Value, ToolError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ToolError::new(ErrorCode::NotFound, format!("{} is missing.", path.display())).with_remediation("Run video_decompose first; it writes this folder.")
        } else {
            ToolError::io(path.display(), e)
        }
    })?;
    if !meta.is_file() {
        return Err(ToolError::new(ErrorCode::NotFound, format!("{} is not a file.", path.display())));
    }
    if meta.len() > MAX_JSON {
        return Err(ToolError::new(ErrorCode::OverLimit, format!("{} is larger than {} MiB.", path.display(), MAX_JSON >> 20)));
    }
    let bytes = std::fs::read(path).map_err(|e| ToolError::io(path.display(), e))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        ToolError::new(ErrorCode::GarbledOutput, format!("{} is not UTF-8 text.", path.display()))
            .with_remediation("Run video_decompose again; the file may have been cut short or replaced.")
    })?;
    serde_json::from_str(text).map_err(|e| {
        ToolError::new(ErrorCode::GarbledOutput, format!("{} is not valid JSON: {e}", path.display()))
            .with_remediation("Run video_decompose again; the file may have been cut short or replaced.")
    })
}

/// rea-video's own version, as it records it in `breakdown.json`.
pub fn version_of(breakdown: &Value) -> Option<String> {
    breakdown.pointer("/tool/version").and_then(Value::as_str).map(|v| crate::capped_line(v, 64).to_string())
}

pub mod answers;

#[cfg(test)]
mod tests;
