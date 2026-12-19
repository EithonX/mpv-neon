use neon_core::skip::{Chapter, detect_chapter_skips};
use serde_json::{Value, json};
#[test]
fn protected_chapter_boundaries() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/chapter-cases.json")).unwrap();
    let mut report = serde_json::Map::new();
    for case in &cases {
        let chapters = case["chapters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| Chapter {
                start_secs: p[0].as_f64().unwrap() / 1000.,
                title: p[1].as_str().unwrap().into(),
            })
            .collect::<Vec<_>>();
        let intervals =
            detect_chapter_skips(&chapters, case["duration_ms"].as_f64().unwrap() / 1000.);
        let actual: Vec<_> = intervals
            .iter()
            .map(|i| {
                json!([
                    i.label.trim_start_matches("Skip ").to_lowercase(),
                    (i.start_secs * 1000.).round() as i64,
                    (i.end_secs * 1000.).round() as i64
                ])
            })
            .collect();
        assert_eq!(json!(actual), case["expected"], "{}", case["id"]);
        report.insert(case["id"].as_str().unwrap().into(), json!(actual));
    }
    assert_eq!(report.len(), 16);
    if let Ok(path) = std::env::var("NEON_CHAPTER_OUT") {
        std::fs::write(path, serde_json::to_vec(&report).unwrap()).unwrap();
    }
}
