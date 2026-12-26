use super::SkipInterval;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title {
    imdb: String,
    episode: Option<(u32, u32)>,
}

impl Title {
    pub fn new(imdb: &str, episode: Option<(u32, u32)>) -> Option<Self> {
        let digits = imdb.strip_prefix("tt")?;
        if !(7..=12).contains(&digits.len())
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || episode
                .is_some_and(|(season, episode)| season > 999 || !(1..=9999).contains(&episode))
        {
            return None;
        }
        Some(Self {
            imdb: imdb.to_owned(),
            episode,
        })
    }

    pub fn imdb(&self) -> &str {
        &self.imdb
    }
    pub fn episode(&self) -> Option<(u32, u32)> {
        self.episode
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub interval: SkipInterval,
    pub confidence: f64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub markers: Vec<Marker>,
    pub uncertain: usize,
    pub confirmed_absent: usize,
    pub unreported: usize,
}

pub fn parse(body: &str, title: &Title, duration: f64) -> Result<Report, &'static str> {
    let invalid = "SkipDB returned invalid data";
    if !duration.is_finite() || duration <= 0. {
        return Err(invalid);
    }
    let response: serde_json::Value = serde_json::from_str(body).map_err(|_| invalid)?;
    let optional_number = |key: &str| -> Result<Option<u64>, &'static str> {
        match response.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(v) => v.as_u64().map(Some).ok_or(invalid),
        }
    };
    let season = optional_number("season")?;
    let episode = optional_number("episode")?;
    let expected = title.episode.map(|(s, e)| (u64::from(s), u64::from(e)));
    if response.get("imdb_id").and_then(serde_json::Value::as_str) != Some(title.imdb())
        || match expected {
            Some((s, e)) => season != Some(s) || episode != Some(e),
            None => season.is_some() || episode.is_some(),
        }
    {
        return Err("SkipDB returned a different title or episode");
    }
    let items = response
        .get("segments")
        .and_then(serde_json::Value::as_object)
        .ok_or(invalid)?;
    let mut report = Report::default();
    for (kind, label) in [
        ("intro", "Skip Opening"),
        ("recap", "Skip Recap"),
        ("outro", "Skip Ending"),
        ("preview", "Skip Preview"),
    ] {
        let entry = items.get(kind).ok_or(invalid)?;
        if entry.is_null() {
            report.unreported += 1;
            continue;
        }
        let match_kind = entry
            .get("match")
            .and_then(serde_json::Value::as_str)
            .ok_or(invalid)?;
        let adjusted = entry
            .get("adjusted")
            .and_then(serde_json::Value::as_bool)
            .ok_or(invalid)?;
        let number = |name: &str| {
            entry
                .get(name)
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite())
                .ok_or(invalid)
        };
        let start = number("start_ms")? / 1000.;
        let end = number("end_ms")? / 1000.;
        let offset = number("offset_ms")?;
        let confidence = number("confidence")?;
        let absence = start == 0. && end == 0.;
        if !(0.0..=1.0).contains(&confidence) || start < 0. || (!absence && end <= start) {
            return Err(invalid);
        }
        match match_kind {
            "exact" => {}
            "shifted" | "agnostic" | "out-of-range" => {
                report.uncertain += 1;
                continue;
            }
            _ => return Err(invalid),
        }
        // Duration matching does not prove the edition; only unshifted high-confidence markers are offered.
        if adjusted || offset.abs() > 2000. || confidence < 0.7 || end > duration {
            report.uncertain += 1;
            continue;
        }
        if absence {
            report.confirmed_absent += 1;
            continue;
        }
        report.markers.push(Marker {
            interval: SkipInterval {
                label: label.to_owned(),
                start_secs: start,
                end_secs: end,
            },
            confidence,
        });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn title() -> Title {
        Title::new("tt0903747", Some((1, 1))).unwrap()
    }

    fn candidate(start: u32, end: u32, kind: &str, confidence: f64) -> serde_json::Value {
        json!({"start_ms":start,"end_ms":end,"match":kind,"adjusted":false,
            "offset_ms":0,"confidence":confidence})
    }

    fn response() -> serde_json::Value {
        json!({"imdb_id":"tt0903747","season":1,"episode":1,
            "segments":{"intro":candidate(61000,91000,"exact",0.93),
                        "recap":null,"outro":candidate(2760000,2820000,"shifted",0.99),
                        "preview":candidate(0,0,"exact",0.9)},
            "intro_length_estimate_ms":30000})
    }

    #[test]
    fn validates_identity_and_episode_without_accepting_url_injection() {
        for bad in [
            "tt123",
            "tt1234567&duration=0",
            "tt١٢٣٤٥٦٧",
            "https://imdb.com/title/tt1234567",
        ] {
            assert!(Title::new(bad, None).is_none());
        }
        assert!(Title::new("tt1234567", Some((0, 1))).is_some());
        assert!(Title::new("tt1234567", Some((1, 0))).is_none());
        let mut data = response();
        data["episode"] = json!(2);
        assert!(parse(&data.to_string(), &title(), 2820.).is_err());
        data["episode"] = json!(1);
        data["imdb_id"] = json!("tt1234567");
        assert!(parse(&data.to_string(), &title(), 2820.).is_err());
    }

    #[test]
    fn exact_markers_absent_unknown_and_uncertain_remain_distinct() {
        let report = parse(&response().to_string(), &title(), 2820.).unwrap();
        assert_eq!(report.markers.len(), 1);
        assert_eq!(report.markers[0].interval.start_secs, 61.);
        assert_eq!(report.markers[0].confidence, 0.93);
        assert_eq!(
            (report.uncertain, report.confirmed_absent, report.unreported),
            (1, 1, 1)
        );
    }

    #[test]
    fn never_turns_estimates_shifted_low_confidence_or_out_of_range_into_markers() {
        let mut data = response();
        for (kind, confidence, end) in [
            ("shifted", 0.99, 91000),
            ("agnostic", 0.99, 91000),
            ("out-of-range", 0.99, 91000),
            ("exact", 0.3, 91000),
            ("exact", 0.99, 2821000),
        ] {
            data["segments"]["intro"] = candidate(61000, end, kind, confidence);
            let result = parse(&data.to_string(), &title(), 2820.).unwrap();
            assert!(result.markers.is_empty(), "{kind}");
        }
        data["segments"]["intro"] = candidate(61000, 91000, "exact", 0.99);
        data["segments"]["intro"]["adjusted"] = json!(true);
        assert!(
            parse(&data.to_string(), &title(), 2820.)
                .unwrap()
                .markers
                .is_empty()
        );
        data["segments"]["intro"] = json!(null);
        assert!(
            parse(&data.to_string(), &title(), 2820.)
                .unwrap()
                .markers
                .is_empty()
        );
    }

    #[test]
    fn malformed_payload_is_not_an_empty_result() {
        let mut data = response();
        data["segments"]["intro"]["confidence"] = json!(2);
        assert!(parse(&data.to_string(), &title(), 2820.).is_err());
        assert!(parse(r#"{"segments":{}}"#, &title(), 2820.).is_err());
        assert!(parse("not JSON", &title(), 2820.).is_err());
    }
}
