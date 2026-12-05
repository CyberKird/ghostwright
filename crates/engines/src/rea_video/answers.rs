//! Checking the review answers someone filled in before `apply-review` reads them.
//!
//! rea-video's own merge skips what it can't use and still exits successfully, so a typo would
//! silently drop a judgement. Here every problem is reported with the JSON pointer it is at,
//! and nothing is written until the answers are clean.

use super::{ASSET_KINDS, EDIT_KINDS, IMAGE_SOURCES, LABELS, NARRATIVE_ROLES, TEXT_KINDS};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// The most problems listed in one refusal.
const MAX_PROBLEMS: usize = 40;
/// How far `label_probs` may be from summing to 1 (people round).
const SUM_SLACK: f64 = 0.05;
/// The longest free-text value kept in one field.
pub const MAX_TEXT: usize = 4000;

/// Answers that passed every check, with the shots they judge.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    /// The answers as they will be written (credited to `by`).
    pub answers: Value,
    /// Shots with a judgement, in the order given.
    pub answered: Vec<String>,
    /// Template shots left blank.
    pub unanswered: Vec<String>,
}

/// Check `answers` against the template `review` wrote (its shot ids and text ids).
/// `Err` lists every problem found, each starting with its JSON pointer.
pub fn check(template: &Value, answers: &Value, by: &str) -> Result<Checked, Vec<String>> {
    let mut p = Problems::default();
    let Some(top) = answers.as_object() else {
        return Err(vec!["/: the answers must be a JSON object with a `shots` list".into()]);
    };
    let known: Vec<&str> = template.get("shots").and_then(Value::as_array).into_iter().flatten().filter_map(|s| s.get("id")?.as_str()).collect();
    let mut seen = BTreeSet::new();
    let mut answered = Vec::new();
    match top.get("shots") {
        Some(Value::Array(shots)) => {
            for (i, shot) in shots.iter().enumerate() {
                let at = format!("/shots/{i}");
                let Some(obj) = shot.as_object() else {
                    p.add(&at, "each shot must be an object");
                    continue;
                };
                let Some(id) = obj.get("id").and_then(Value::as_str) else {
                    p.add(&format!("{at}/id"), "missing the shot id (for example \"shot_001\")");
                    continue;
                };
                if !known.contains(&id) {
                    p.add(&format!("{at}/id"), &format!("{id:?} is not a shot of this video (it has {} shots: {})", known.len(), sample(&known)));
                    continue;
                }
                if !seen.insert(id.to_string()) {
                    p.add(&format!("{at}/id"), &format!("{id} is answered twice"));
                    continue;
                }
                if shot_answer(obj, &at, &mut p) {
                    answered.push(id.to_string());
                }
            }
        }
        Some(_) => p.add("/shots", "must be a list"),
        None => p.add("/shots", "is missing"),
    }
    if let Some(pk) = top.get("packaging") {
        packaging(template, pk, &mut p);
    }
    if p.list.is_empty() && answered.is_empty() {
        p.add("/shots", "no shot has label_probs filled in; judge at least one shot (leave a shot's label_probs {} to skip it)");
    }
    if !p.list.is_empty() {
        return Err(p.finish());
    }
    let mut out = top.clone();
    out.insert("by".into(), Value::String(by.to_string()));
    let unanswered = known.iter().filter(|id| !answered.iter().any(|a| a == *id)).map(|s| s.to_string()).collect();
    Ok(Checked { answers: Value::Object(out), answered, unanswered })
}

/// Check one shot; true when it carries a judgement.
fn shot_answer(obj: &Map<String, Value>, at: &str, p: &mut Problems) -> bool {
    let probs_at = format!("{at}/label_probs");
    let answered = match obj.get("label_probs") {
        None | Some(Value::Null) => false,
        Some(Value::Object(probs)) => {
            let mut sum = 0.0;
            let mut ok = true;
            for (k, v) in probs {
                if !LABELS.contains(&k.as_str()) {
                    p.add(&format!("{probs_at}/{k}"), &format!("unknown kind; use one of {}", LABELS.join(", ")));
                    ok = false;
                    continue;
                }
                match v.as_f64() {
                    Some(x) if x.is_finite() && (0.0..=1.0).contains(&x) => sum += x,
                    _ => {
                        p.add(&format!("{probs_at}/{k}"), "must be a number from 0 to 1");
                        ok = false;
                    }
                }
            }
            if ok && sum > 0.0 && (sum - 1.0).abs() > SUM_SLACK {
                p.add(&probs_at, &format!("the probabilities must add up to 1 (they add up to {sum:.3})"));
            }
            ok && sum > 0.0
        }
        Some(_) => {
            p.add(&probs_at, "must be an object of kind → probability");
            false
        }
    };
    one_of(obj, "image_source", &IMAGE_SOURCES, at, p);
    text(obj, "description", at, p);
    strings(obj, "evidence", at, p);
    kinds(obj, "embedded_assets", &ASSET_KINDS, at, p);
    kinds(obj, "ai_edits", &EDIT_KINDS, at, p);
    if let Some(n) = obj.get("narrative") {
        match n.as_object() {
            Some(n) => {
                let nat = format!("{at}/narrative");
                if let Some(role) = n.get("role")
                    && !(role.as_str().is_some_and(|r| r.is_empty() || NARRATIVE_ROLES.contains(&r)))
                {
                    p.add(&format!("{nat}/role"), &format!("use one of {} (or \"\")", NARRATIVE_ROLES.join(", ")));
                }
                text(n, "point", &nat, p);
            }
            None => p.add(&format!("{at}/narrative"), "must be an object with role and point"),
        }
    }
    if let Some(r) = obj.get("replication") {
        match r.as_object() {
            Some(r) => {
                for k in ["image_prompt", "video_prompt", "video_prompt_en"] {
                    text(r, k, &format!("{at}/replication"), p);
                }
            }
            None => p.add(&format!("{at}/replication"), "must be an object of prompts"),
        }
    }
    if let Some(s) = obj.get("split_suggestion").filter(|s| !s.is_null()) {
        split(s, &format!("{at}/split_suggestion"), p);
    }
    answered
}

fn split(s: &Value, at: &str, p: &mut Problems) {
    let cuts = s.get("cuts").and_then(Value::as_array);
    let labels = s.get("labels").and_then(Value::as_array);
    let (Some(cuts), Some(labels)) = (cuts, labels) else {
        p.add(at, "needs `cuts` (seconds) and `labels` lists");
        return;
    };
    if cuts.iter().any(|c| !c.as_f64().is_some_and(f64::is_finite)) {
        p.add(&format!("{at}/cuts"), "every cut must be a number of seconds");
    }
    if labels.iter().any(|l| !l.as_str().is_some_and(|l| LABELS.contains(&l))) {
        p.add(&format!("{at}/labels"), &format!("every label must be one of {}", LABELS.join(", ")));
    }
    if labels.len() != cuts.len() + 1 {
        p.add(at, &format!("needs one more label than cuts ({} cuts, {} labels)", cuts.len(), labels.len()));
    }
}

fn packaging(template: &Value, pk: &Value, p: &mut Problems) {
    let Some(pk) = pk.as_object() else {
        p.add("/packaging", "must be an object");
        return;
    };
    let ids: Vec<&str> = template.pointer("/packaging/text").and_then(Value::as_array).into_iter().flatten().filter_map(|t| t.get("id")?.as_str()).collect();
    if let Some(list) = pk.get("text") {
        match list.as_array() {
            Some(list) => {
                for (i, t) in list.iter().enumerate() {
                    let at = format!("/packaging/text/{i}");
                    let id = t.get("id").and_then(Value::as_str);
                    if !id.is_some_and(|id| ids.contains(&id)) {
                        p.add(&format!("{at}/id"), "is not a text id of this video");
                    }
                    if let Some(k) = t.get("kind")
                        && !k.as_str().is_some_and(|k| k.is_empty() || TEXT_KINDS.contains(&k))
                    {
                        p.add(&format!("{at}/kind"), &format!("use one of {} (or \"\")", TEXT_KINDS.join(", ")));
                    }
                }
            }
            None => p.add("/packaging/text", "must be a list"),
        }
    }
    if let Some(list) = pk.get("stickers") {
        match list.as_array() {
            Some(list) => {
                for (i, s) in list.iter().enumerate() {
                    if !s.get("is_overlay").is_some_and(Value::is_boolean) {
                        p.add(&format!("/packaging/stickers/{i}/is_overlay"), "must be true or false");
                    }
                }
            }
            None => p.add("/packaging/stickers", "must be a list"),
        }
    }
    if let Some(list) = pk.get("missed") {
        match list.as_array() {
            Some(list) => {
                for (i, m) in list.iter().enumerate() {
                    if !m.get("t0").and_then(Value::as_f64).is_some_and(f64::is_finite) {
                        p.add(&format!("/packaging/missed/{i}/t0"), "must be a number of seconds");
                    }
                }
            }
            None => p.add("/packaging/missed", "must be a list"),
        }
    }
}

fn one_of(obj: &Map<String, Value>, key: &str, allowed: &[&str], at: &str, p: &mut Problems) {
    if let Some(v) = obj.get(key)
        && !v.as_str().is_some_and(|s| allowed.contains(&s))
    {
        p.add(&format!("{at}/{key}"), &format!("use one of {}", allowed.join(", ")));
    }
}

fn text(obj: &Map<String, Value>, key: &str, at: &str, p: &mut Problems) {
    match obj.get(key) {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s.chars().count() <= MAX_TEXT => {}
        Some(Value::String(_)) => p.add(&format!("{at}/{key}"), &format!("is longer than {MAX_TEXT} characters")),
        Some(_) => p.add(&format!("{at}/{key}"), "must be text"),
    }
}

fn strings(obj: &Map<String, Value>, key: &str, at: &str, p: &mut Problems) {
    match obj.get(key) {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                if !item.as_str().is_some_and(|s| s.chars().count() <= MAX_TEXT) {
                    p.add(&format!("{at}/{key}/{i}"), &format!("must be text of at most {MAX_TEXT} characters"));
                }
            }
        }
        Some(_) => p.add(&format!("{at}/{key}"), "must be a list of text"),
    }
}

fn kinds(obj: &Map<String, Value>, key: &str, allowed: &[&str], at: &str, p: &mut Problems) {
    match obj.get(key) {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                if !item.get("kind").and_then(Value::as_str).is_some_and(|k| allowed.contains(&k)) {
                    p.add(&format!("{at}/{key}/{i}/kind"), &format!("use one of {}", allowed.join(", ")));
                }
            }
        }
        Some(_) => p.add(&format!("{at}/{key}"), "must be a list"),
    }
}

/// The first few ids, for a message.
fn sample(ids: &[&str]) -> String {
    let mut s = ids.iter().take(5).copied().collect::<Vec<_>>().join(", ");
    if ids.len() > 5 {
        s.push_str(", …");
    }
    s
}

#[derive(Default)]
struct Problems {
    list: Vec<String>,
    more: usize,
}

impl Problems {
    fn add(&mut self, at: &str, what: &str) {
        if self.list.len() < MAX_PROBLEMS {
            self.list.push(format!("{at}: {what}"));
        } else {
            self.more += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.more > 0 {
            self.list.push(format!("and {} more", self.more));
        }
        self.list
    }
}
