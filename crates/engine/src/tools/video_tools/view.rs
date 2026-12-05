//! Reading a rea-video output folder into summary-first records. Every value read from the
//! folder is untrusted: missing or odd fields become `null`, lists and text are capped, and an
//! image path is only shown when it stays inside the folder.

use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

/// Below this the merged confidence of a shot counts as uncertain.
pub const UNSURE_BELOW: f64 = 0.6;
/// Most on-screen text items listed per shot.
const TEXT_PER_SHOT: usize = 5;
/// Most transcript lines listed in a summary.
const TRANSCRIPT_LINES: usize = 40;
/// Longest piece of text from the video kept in a record.
const TEXT_CAP: usize = 200;
/// Most shots read from one breakdown.
pub const MAX_SHOTS: usize = 5000;

fn num(v: &Value, ptr: &str) -> Option<f64> {
    v.pointer(ptr).and_then(Value::as_f64).filter(|x| x.is_finite())
}

fn text(v: &Value, ptr: &str) -> Option<String> {
    v.pointer(ptr).and_then(Value::as_str).map(cap)
}

/// Text cut to [`TEXT_CAP`] characters.
pub fn cap(s: &str) -> String {
    let mut out: String = s.chars().take(TEXT_CAP).collect();
    if s.chars().nth(TEXT_CAP).is_some() {
        out.push('…');
    }
    out
}

fn round(x: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (x * f).round() / f
}

/// A kind of picture and how likely it is.
pub type Kind = Option<(String, f64)>;

/// The most and second most likely kinds in a `{kind: probability}` object.
pub fn top_two(probs: Option<&Value>) -> (Kind, Kind) {
    let mut all: Vec<(String, f64)> =
        probs.and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (cap(k), x))).collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut it = all.into_iter();
    (it.next(), it.next())
}

fn kind(pair: Kind) -> Value {
    pair.map_or(Value::Null, |(label, p)| json!({"label": label, "probability": round(p, 3)}))
}

/// The shot records of a breakdown, capped.
pub fn shots(bd: &Value) -> &[Value] {
    let all = bd.get("shots").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    all.get(..all.len().min(MAX_SHOTS)).unwrap_or_default()
}

/// A path from the folder's own JSON, made absolute, only when it stays inside `dir` and exists.
pub fn inside_path(dir: &Path, rel: Option<&str>) -> Option<PathBuf> {
    let rel = Path::new(rel?);
    if rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return None;
    }
    // Joined part by part, so a path written with `/` reads with this computer's separator.
    let p = rel.components().fold(dir.to_path_buf(), |p, c| p.join(c));
    p.is_file().then_some(p)
}

/// The review priority rea-video gave each shot (`review_tasks.json`).
fn priority<'a>(tasks: Option<&'a Value>, id: &str) -> Option<&'a Value> {
    tasks?.get("shots")?.as_array()?.iter().find(|t| t.get("id").and_then(Value::as_str) == Some(id))
}

/// One shot: time range, the pixel verdict, the agent's judgement when there is one, the merged
/// verdict, what was measured, text read from it and the pictures to look at.
pub fn shot(dir: &Path, bd: &Value, tasks: Option<&Value>, s: &Value) -> Value {
    let id = text(s, "/id").unwrap_or_default();
    let (pixel, second) = top_two(s.pointer("/deterministic/probs"));
    let (agent, _) = top_two(s.pointer("/review/raw_probs"));
    let agrees = match (&pixel, &agent) {
        (Some(p), Some(a)) => Value::Bool(p.0 == a.0),
        _ => Value::Null,
    };
    let index = s.get("index").and_then(Value::as_u64);
    let on_screen: Vec<Value> = bd
        .pointer("/packaging/text_cues")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| index.is_some() && c.get("shot").and_then(Value::as_u64) == index)
        .take(TEXT_PER_SHOT)
        .map(|c| json!({"text": text(c, "/text"), "kind": text(c, "/kind"), "from": num(c, "/t0"), "to": num(c, "/t1")}))
        .collect();
    let images: serde_json::Map<String, Value> = ["sheet", "strip", "first_frame", "last_frame"]
        .into_iter()
        .filter_map(|k| inside_path(dir, s.pointer(&format!("/assets/{k}")).and_then(Value::as_str)).map(|p| (k.to_string(), json!(p))))
        .collect();
    let task = priority(tasks, &id);
    json!({
        "id": id,
        "start": num(s, "/start"),
        "end": num(s, "/end"),
        "duration": num(s, "/duration"),
        "transition_in": text(s, "/transition_in"),
        "pixel_verdict": kind(pixel),
        "pixel_second": kind(second),
        "agent_verdict": s.pointer("/review").filter(|r| r.is_object()).map(|r| json!({
            "kind": kind(agent.clone()),
            "image_source": text(r, "/image_source"),
            "description": text(r, "/description"),
            "evidence": r.get("evidence").and_then(Value::as_array).map(|e| e.iter().take(8).filter_map(Value::as_str).map(cap).collect::<Vec<_>>()),
        })),
        "agrees_with_pixels": agrees,
        "merged_verdict": {
            "label": text(s, "/base/label"),
            "confidence": num(s, "/base/confidence").map(|c| round(c, 3)),
            "decided_by": text(s, "/base/decided_by"),
        },
        "measured": {
            "camera": text(s, "/features/camera"),
            "faces": num(s, "/faces"),
            "overlay_boxes": s.pointer("/overlay/boxes").and_then(Value::as_array).map(Vec::len),
            "pixel_evidence": s.pointer("/deterministic/evidence").and_then(Value::as_array).map(|e| e.iter().take(4).filter_map(Value::as_str).map(cap).collect::<Vec<_>>()),
        },
        "review_priority": task.and_then(|t| t.get("priority")).and_then(Value::as_str),
        "on_screen_text": on_screen,
        "images": images,
    })
}

/// Why a shot is uncertain, if it is.
pub fn unsure(s: &Value, tasks: Option<&Value>) -> Option<String> {
    let id = s.get("id").and_then(Value::as_str).unwrap_or_default();
    let reviewed = s.pointer("/review").is_some_and(Value::is_object);
    let conf = num(s, "/base/confidence");
    let (pixel, _) = top_two(s.pointer("/deterministic/probs"));
    let (agent, _) = top_two(s.pointer("/review/raw_probs"));
    if let (Some(p), Some(a)) = (&pixel, &agent)
        && p.0 != a.0
    {
        return Some(format!("the agent saw {} where the pixel statistics lean to {}", a.0, p.0));
    }
    if conf.is_some_and(|c| c < UNSURE_BELOW) {
        return Some(format!("the merged confidence is {:.0}%", conf.unwrap_or_default() * 100.0));
    }
    if !reviewed && priority(tasks, id).and_then(|t| t.get("priority")).and_then(Value::as_str) == Some("high") {
        return Some("rea-video marked it for a close look and nobody has reviewed it yet".into());
    }
    None
}

/// The whole video: length, shot count, mix of kinds, edit rhythm, sound and text read from it.
pub fn summary(bd: &Value) -> Value {
    let duration = num(bd, "/summary/duration").or_else(|| num(bd, "/source/duration"));
    let count = shots(bd).len();
    let cuts_per_minute = duration.filter(|d| *d > 0.0).map(|d| round(count.saturating_sub(1) as f64 * 60.0 / d, 2));
    let mix: Vec<Value> = bd
        .pointer("/summary/production_mix")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(20)
        .map(|m| json!({"label": text(m, "/label"), "seconds": num(m, "/seconds"), "share": num(m, "/ratio")}))
        .collect();
    let transcript: Vec<Value> = bd
        .pointer("/speech/lines")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(TRANSCRIPT_LINES)
        .map(|l| json!({"from": num(l, "/start"), "to": num(l, "/end"), "text": text(l, "/text")}))
        .collect();
    let cues = bd.pointer("/packaging/text_cues").and_then(Value::as_array);
    json!({
        "video": {
            "file": text(bd, "/source/filename"),
            "width": bd.pointer("/source/width").and_then(Value::as_u64),
            "height": bd.pointer("/source/height").and_then(Value::as_u64),
            "fps": num(bd, "/source/fps"),
            "duration_s": duration,
            "has_audio": bd.pointer("/source/has_audio").and_then(Value::as_bool),
        },
        "shots": count,
        "verdict": text(bd, "/summary/verdict"),
        "confidence": num(bd, "/summary/confidence"),
        "production_mix": mix,
        "rhythm": {
            "average_shot_s": num(bd, "/summary/avg_shot_s"),
            "cuts_per_minute": cuts_per_minute,
            "cuts_on_audio_onsets": num(bd, "/audio/cuts_on_onset_ratio"),
            "beat_synced_edit": bd.pointer("/audio/beat_synced_edit").and_then(Value::as_bool),
            "tempo_bpm": num(bd, "/audio/tempo_bpm"),
        },
        "audio": {
            "voice": bd.pointer("/audio/voice/present").and_then(Value::as_bool),
            "music": bd.pointer("/audio/music/present").and_then(Value::as_bool),
            "sound_effects": bd.pointer("/audio/sfx/count").and_then(Value::as_u64),
            "stems_separated": bd.pointer("/stems/ok").and_then(Value::as_bool),
        },
        "overlays": {
            "kinds": bd.pointer("/summary/overlay_kinds").and_then(Value::as_array).map(|k| k.iter().take(20).filter_map(Value::as_str).map(cap).collect::<Vec<_>>()),
            "text_items": cues.map(Vec::len),
        },
        "transcript": transcript,
        "review": bd.pointer("/analysis/review").map(|r| json!({
            "by": text(r, "/by"),
            "shots": r.get("shots").and_then(Value::as_u64),
            "of": r.get("of").and_then(Value::as_u64),
            "problems": r.get("problems").and_then(Value::as_array).map(|p| p.iter().take(20).filter_map(Value::as_str).map(cap).collect::<Vec<_>>()),
        })),
    })
}

/// The figures two videos are compared on.
pub fn pacing(bd: &Value) -> Value {
    let s = summary(bd);
    let duration = num(&s, "/video/duration_s").unwrap_or_default();
    let per_minute = |n: Option<u64>| (duration > 0.0).then(|| round(n.unwrap_or_default() as f64 * 60.0 / duration, 2));
    let stickers = bd.pointer("/packaging/stickers").and_then(Value::as_array).map(|a| a.len() as u64);
    json!({
        "duration_s": s.pointer("/video/duration_s"),
        "shots": s.get("shots"),
        "average_shot_s": s.pointer("/rhythm/average_shot_s"),
        "cuts_per_minute": s.pointer("/rhythm/cuts_per_minute"),
        "text_items_per_minute": per_minute(s.pointer("/overlays/text_items").and_then(Value::as_u64)),
        "stickers_per_minute": per_minute(stickers),
        "overlay_kinds": s.pointer("/overlays/kinds"),
        "production_mix": s.get("production_mix"),
        "voice": s.pointer("/audio/voice"),
        "music": s.pointer("/audio/music"),
    })
}
