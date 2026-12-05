use super::answers::check;
use super::*;
use craft_anything_platform::process::Output;
use serde_json::json;

fn template() -> Value {
    json!({"shots": [{"id": "shot_001"}, {"id": "shot_002"}], "packaging": {"text": [{"id": "text_001"}]}})
}

fn problems(answers: Value) -> Vec<String> {
    check(&template(), &answers, "agent").unwrap_err()
}

#[test]
fn good_answers_pass_and_are_credited() {
    let a = json!({"by": "someone", "shots": [
        {"id": "shot_001", "label_probs": {"live_action": 0.6, "ai_video": 0.4}, "image_source": "photo", "evidence": ["natural hand shake"],
         "narrative": {"role": "hook", "point": "opens on a question"}, "split_suggestion": {"cuts": [1.5], "labels": ["live_action", "code_render"]}},
        {"id": "shot_002", "label_probs": {}}
    ], "packaging": {"text": [{"id": "text_001", "kind": "subtitle"}], "stickers": [], "missed": [{"t0": 1.0}]}});
    let c = check(&template(), &a, "agent").unwrap();
    assert_eq!(c.answered, ["shot_001"]);
    assert_eq!(c.unanswered, ["shot_002"]);
    assert_eq!(c.answers["by"], "agent");
}

#[test]
fn every_problem_is_named_by_its_pointer() {
    let p = problems(json!({"shots": [
        {"id": "shot_001", "label_probs": {"live_action": 60, "ai_video": 40}},
        {"id": "shot_002", "label_probs": {"live_action": 0.5, "ai_video": 0.2}, "image_source": "film", "narrative": {"role": "climax"},
         "ai_edits": [{"kind": "deepfake"}], "split_suggestion": {"cuts": [1.0], "labels": ["live_action"]}},
        {"id": "shot_002", "label_probs": {"live_action": 1.0}},
        {"id": "shot_404"},
        "not an object"
    ], "packaging": {"text": [{"id": "text_999", "kind": "banner"}], "stickers": [{"is_overlay": "yes"}]}}));
    for at in [
        "/shots/0/label_probs/live_action",
        "/shots/1/label_probs:",
        "/shots/1/image_source",
        "/shots/1/narrative/role",
        "/shots/1/ai_edits/0/kind",
        "/shots/1/split_suggestion:",
        "/shots/2/id",
        "/shots/3/id",
        "/shots/4:",
        "/packaging/text/0/id",
        "/packaging/text/0/kind",
        "/packaging/stickers/0/is_overlay",
    ] {
        assert!(problems_has(&p, at), "no problem at {at}: {p:?}");
    }
}

fn problems_has(p: &[String], at: &str) -> bool {
    p.iter().any(|x| x.starts_with(at))
}

#[test]
fn nothing_judged_or_not_an_object_is_refused() {
    assert!(!problems(json!({"shots": [{"id": "shot_001", "label_probs": {}}]})).is_empty());
    assert!(!problems(json!([1, 2])).is_empty());
    assert!(!problems(json!({"shots": {}})).is_empty());
    assert!(!problems(json!({})).is_empty());
}

#[test]
fn a_flood_of_problems_is_capped() {
    let shots: Vec<Value> = (0..500).map(|i| json!({"id": format!("x{i}")})).collect();
    let p = problems(json!({"shots": shots}));
    assert!(p.len() < 100 && p.last().is_some_and(|l| l.starts_with("and ")), "{}", p.len());
}

#[test]
fn json_files_are_read_bounded_and_checked() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(read_json(&d.path().join("missing.json")).unwrap_err().code, ErrorCode::NotFound);
    std::fs::write(d.path().join("bad.json"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    assert_eq!(read_json(&d.path().join("bad.json")).unwrap_err().code, ErrorCode::GarbledOutput);
    std::fs::write(d.path().join("cut.json"), b"{\"shots\": [").unwrap();
    assert_eq!(read_json(&d.path().join("cut.json")).unwrap_err().code, ErrorCode::GarbledOutput);
    assert_eq!(read_json(d.path()).unwrap_err().code, ErrorCode::NotFound);
    std::fs::write(d.path().join("ok.json"), b"{\"tool\": {\"version\": \"0.1.0\"}}").unwrap();
    assert_eq!(version_of(&read_json(&d.path().join("ok.json")).unwrap()).as_deref(), Some("0.1.0"));
}

#[test]
fn a_launcher_without_python_is_a_missing_engine() {
    let out = Output { code: Some(101), stderr: b"Fatal error in launcher: Unable to create process".to_vec(), ..Default::default() };
    assert_eq!(failure(&out, "decompose").code, ErrorCode::EngineMissing);
    let out = Output { code: Some(9009), ..Default::default() };
    assert_eq!(failure(&out, "decompose").code, ErrorCode::EngineMissing);
    let out = Output { code: Some(1), stderr: b"cv2.error: could not decode".to_vec(), ..Default::default() };
    assert_eq!(failure(&out, "decompose").code, ErrorCode::ProgramFailed);
}

#[test]
fn models_are_found_only_when_complete() {
    let d = tempfile::tempdir().unwrap();
    assert!(!stem_model_present(Some(d.path())) && !speech_model_present(Some(d.path())));
    assert!(!stem_model_present(None));
    std::fs::write(d.path().join(STEM_MODEL), b"x").unwrap();
    assert!(stem_model_present(Some(d.path())));
    let speech = d.path().join(SPEECH_MODEL_DIR);
    std::fs::create_dir_all(&speech).unwrap();
    std::fs::write(speech.join("model.int8.onnx"), b"x").unwrap();
    assert!(!speech_model_present(Some(d.path())), "half an unpacked model doesn't count");
    std::fs::write(speech.join("tokens.txt"), b"x").unwrap();
    assert!(speech_model_present(Some(d.path())));
}
