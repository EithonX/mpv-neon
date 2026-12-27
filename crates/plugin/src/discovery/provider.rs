use super::clean;
use super::{Action, Choice, File, Result, SubTrack, parse_anime_episode, role};
use crate::worker::percent_encode_query;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Write;
use std::time::{Duration, SystemTime};

const API: &str = "https://api.opensubtitles.com/api/v1";
pub(super) const AGENT: &str = concat!("Neon v", env!("CARGO_PKG_VERSION"));
const BAD: &str = "Invalid provider response";

pub(super) fn agent() -> Result<ureq::Agent> {
    let mut builder = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(4)))
        .timeout_global(Some(Duration::from_secs(5)));
    if let Some(path) = std::env::var_os("NEON_SUBTITLE_CA_BUNDLE") {
        builder = builder
            .timeout_global(Some(Duration::from_secs(10)))
            .tls_config(
                crate::http_tls::trust_bundle(std::path::Path::new(&path))
                    .map_err(|_| "Invalid subtitle CA bundle")?,
            );
    }
    Ok(crate::http_transport::agent(builder.build()))
}
fn key() -> Result<String> {
    let key = std::env::var("NEON_OPENSUBTITLES_KEY").map_err(|error| match error {
        std::env::VarError::NotPresent => "OpenSubtitles key missing",
        std::env::VarError::NotUnicode(_) => "OpenSubtitles key invalid",
    })?;
    if !super::valid_header_key(&key) {
        return Err("OpenSubtitles key invalid");
    }
    Ok(key)
}
fn token() -> Result<Option<String>> {
    match std::env::var("NEON_OPENSUBTITLES_TOKEN") {
        Ok(value) if value.is_empty() => Ok(None),
        Ok(value) if super::valid_header_key(&value) => Ok(Some(value)),
        Ok(_) | Err(std::env::VarError::NotUnicode(_)) => Err("OpenSubtitles token invalid"),
        Err(std::env::VarError::NotPresent) => Ok(None),
    }
}
pub(super) fn configured() -> bool {
    key().is_ok()
}
fn error(e: &ureq::Error) -> &'static str {
    match e {
        ureq::Error::StatusCode(401 | 403) => "OpenSubtitles denied access",
        ureq::Error::StatusCode(406 | 429) => "OpenSubtitles limit reached",
        ureq::Error::StatusCode(404) => "OpenSubtitles result unavailable",
        ureq::Error::Timeout(_) => "OpenSubtitles timed out",
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "OpenSubtitles secure connection failed",
        ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => {
            "OpenSubtitles redirected the request · Refused"
        }
        _ => "OpenSubtitles unavailable",
    }
}
pub(super) fn body(mut r: ureq::http::Response<ureq::Body>) -> Result<String> {
    if !r.status().is_success() {
        return Err(BAD);
    }
    let b = r
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_vec()
        .map_err(|_| BAD)?;
    String::from_utf8(b).map_err(|_| BAD)
}
pub(super) struct Query {
    pub(super) title: String,
    url: String,
    pub(super) lang: String,
    pub(super) season: Option<u32>,
    pub(super) episode: Option<u32>,
}
pub(super) fn query(text: &str) -> Result<Query> {
    let bad = "Enter a title and language · Title | en";
    let (title, lang) = text.rsplit_once('|').ok_or(bad)?;
    let lang = lang.trim().to_ascii_lowercase();
    let title = title.trim();
    if title.is_empty()
        || title.len() > 200
        || title.contains(['|', '/', '\\', '?', '@', '=', '#', '%'])
        || title.chars().any(neon_core::title::unsafe_display_char)
        || lang.len() != 2
        || !lang.bytes().all(|b| b.is_ascii_lowercase())
    {
        return Err(bad);
    }
    let ep = parse_anime_episode(title);
    let season = ep.as_ref().and_then(|e| e.season);
    let episode = ep.as_ref().map(|e| e.episode);
    let mut url = format!(
        "{API}/subtitles?languages={lang}&query={}",
        percent_encode_query(ep.as_ref().map_or(title, |e| &e.title))
    );
    if let Some(s) = season {
        url += &format!("&season_number={s}")
    }
    if let Some(n) = episode {
        url += &format!("&episode_number={n}")
    }
    Ok(Query {
        title: ep.map_or_else(|| title.to_owned(), |e| e.title),
        url,
        lang,
        season,
        episode,
    })
}
pub(super) fn score(release: &str, candidate: &str) -> usize {
    let split = |c: char| !c.is_alphanumeric();
    let tokens: HashSet<_> = release.split(split).filter(|s| s.len() > 2).collect();
    let parts: HashSet<_> = candidate.split(split).collect();
    tokens.intersection(&parts).count()
}
fn choices(q: &Query, context: &super::MatchContext, data: &Value) -> Result<Vec<Choice>> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for item in data["data"].as_array().ok_or(BAD)?.iter().take(100) {
        let a = &item["attributes"];
        let f = &a["feature_details"];
        if a["language"] != q.lang || a["machine_translated"] == true || a["ai_translated"] == true
        {
            continue;
        }
        if q.episode.is_some() && q.season.is_none() {
            return Err("Specify the season · Title S01E03 | en");
        }
        let wanted = q.season.zip(q.episode);
        let expected_type = if wanted.is_some() { "Episode" } else { "Movie" };
        if !f["feature_type"].is_null()
            && !f["feature_type"]
                .as_str()
                .is_some_and(|kind| kind.eq_ignore_ascii_case(expected_type))
        {
            continue;
        }
        let Some(evidence) =
            super::episode_metadata(wanted, &f["season_number"], &f["episode_number"])
        else {
            continue;
        };
        let identity = &f[if wanted.is_some() {
            "parent_title"
        } else {
            "title"
        }];
        let title_unverified = match identity {
            Value::Null => true,
            Value::String(name) if name.trim().is_empty() => true,
            Value::String(name) => {
                let year = f["year"].as_u64().map(|year| year.to_string());
                let query_matches_year = wanted.is_none()
                    && year.as_deref().is_some_and(|year| {
                        let query = q.title.trim_end_matches(')').trim_end();
                        query.strip_suffix(year).is_some_and(|base| {
                            base.ends_with([' ', '(', '-', '.'])
                                && super::same_title(
                                    base.trim_end_matches([' ', '(', '-', '.']),
                                    name,
                                )
                        })
                    });
                if !super::same_title(&q.title, name) && !query_matches_year {
                    continue;
                }
                false
            }
            _ => continue,
        };

        let Some(files) = a["files"].as_array() else {
            continue;
        };
        for file in files.iter().take(8) {
            let Some(id) = file["file_id"].as_u64().filter(|n| *n > 0) else {
                continue;
            };
            let filename = clean(file["file_name"].as_str().unwrap_or_default());
            let name = clean(
                a["release"]
                    .as_str()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or(&filename),
            );
            if !super::episode_hint_compatible(wanted, &filename)
                || !super::episode_hint_compatible(wanted, &name)
                || !seen.insert(id)
            {
                continue;
            }
            let title = super::public::role_hint(&filename, "");
            let track = SubTrack {
                title,
                hearing_impaired: a["hearing_impaired"] == true,
                forced: a["foreign_parts_only"] == true,
                ..Default::default()
            };
            let kind = if track.forced && track.hearing_impaired {
                "Type unknown"
            } else {
                role(&track)
            };
            let detail = if files.len() > 1 { &filename } else { &name };
            let detail = if detail.is_empty() || detail.contains("://") {
                format!("File {id}")
            } else {
                detail.to_owned()
            };
            let year = f["year"]
                .as_u64()
                .map_or(String::new(), |y| format!(" ({y})"));
            let episode_warning = if evidence == Some(super::EpisodeEvidence::Unverified) {
                " · Episode unverified"
            } else {
                ""
            };
            let title_warning = if title_unverified {
                " · Title unverified"
            } else {
                ""
            };
            let warning = format!("{title_warning}{episode_warning}");
            let label = format!(
                "{} · {kind} · {detail}{year}{warning}",
                q.lang.to_uppercase()
            );
            let rank = (
                !title_unverified,
                evidence != Some(super::EpisodeEvidence::Unverified),
                context.rank(&q.lang, kind, &name, a["fps"].as_f64()),
            );
            rows.push((
                rank,
                Choice {
                    label,
                    display: Some(super::ChoiceDisplay {
                        release: format!("{detail}{year}"),
                        role: kind,
                        fps: a["fps"].as_f64().filter(|v| (10.0..=120.0).contains(v)),
                        episode: evidence,
                        title_unverified,
                    }),
                    action: Action::Download(
                        id,
                        format!("OpenSubtitles · {kind} · {detail}{warning}"),
                        q.lang.clone(),
                    ),
                },
            ));
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    if rows.is_empty() {
        return Err("No matching subtitles");
    }
    Ok(rows.into_iter().take(40).map(|r| r.1).collect())
}
pub(super) fn search(
    text: &str,
    release: &super::MatchContext,
    agent: &ureq::Agent,
) -> Result<Vec<Choice>> {
    let q = query(text)?;
    if q.episode.is_none() && super::has_episode_marker(&q.title) {
        return Err("Ambiguous episode · Enter one title and episode");
    }
    if q.episode.is_some() && q.season.is_none() {
        return Err("Specify the season · Title S01E03 | en");
    }
    let response = agent
        .get(&q.url)
        .header("Api-Key", key()?)
        .header("User-Agent", AGENT)
        .call()
        .map_err(|e| error(&e))?;
    choices(
        &q,
        release,
        &serde_json::from_str(&body(response)?).map_err(|_| BAD)?,
    )
}
fn allowed(link: &str) -> bool {
    let Ok(uri) = link.parse::<ureq::http::Uri>() else {
        return false;
    };
    let Some(authority) = uri.authority() else {
        return false;
    };
    uri.scheme_str() == Some("https")
        && authority.as_str() == authority.host()
        && ["opensubtitles.com", "opensubtitles.org"]
            .iter()
            .any(|d| authority.host() == *d || authority.host().ends_with(&format!(".{d}")))
}
pub(super) fn store(data: &str, title: String, lang: String) -> Result<File> {
    let data = data.trim_start_matches('\u{feff}').trim();
    neon_core::subs::search::validate_downloaded_srt(data)?;
    let mut digest = Sha256::new();
    let mut rendered = String::with_capacity(data.len() + 1);
    for line in data.lines() {
        digest.update(line.trim_end().as_bytes());
        digest.update(b"\n");
        if !line.trim().is_empty() {
            rendered.push_str(line);
        }
        rendered.push('\n');
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| BAD)?
        .as_nanos();
    let path = std::env::temp_dir().join(format!("neon-{}-{stamp}.srt", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let err = "Cannot save temporary subtitles";
    let mut output = opts
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|_| err)?;
    let result = output.write_all(rendered.as_bytes());
    drop(output);
    if result.is_err() {
        let _ = std::fs::remove_file(&path);
        return Err(err);
    }
    Ok(File {
        path,
        online: true,
        content_id: Some(digest.finalize().into()),
        owned_digest: Some(Sha256::digest(rendered.as_bytes()).into()),
        source: "OpenSubtitles",
        title,
        lang,
    })
}
pub(super) fn download(
    id: u64,
    title: String,
    lang: String,
    cancelled: &dyn Fn() -> bool,
    agent: &ureq::Agent,
) -> Result<File> {
    let mut request = agent
        .post(format!("{API}/download"))
        .header("Api-Key", key()?)
        .header("User-Agent", AGENT)
        .header("Content-Type", "application/json");
    if let Some(token) = token()? {
        request = request.header("Authorization", format!("Bearer {token}"))
    }
    if cancelled() {
        return Err("Discovery cancelled");
    }
    let response = request
        .send(
            json!({"file_id":id,"sub_format":"srt"})
                .to_string()
                .as_str(),
        )
        .map_err(|e| error(&e))?;
    let result: Value = serde_json::from_str(&body(response)?).map_err(|_| BAD)?;
    let url = result["link"].as_str().filter(|s| allowed(s)).ok_or(BAD)?;
    if cancelled() {
        return Err("Discovery cancelled");
    }
    let response = agent
        .get(url)
        .header("User-Agent", AGENT)
        .call()
        .map_err(|e| error(&e))?;
    if cancelled() {
        return Err("Discovery cancelled");
    }
    let payload = body(response)?;
    if cancelled() {
        return Err("Discovery cancelled");
    }
    store(&payload, title, lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_trust_rejects_relative_and_empty_files() {
        assert!(crate::http_tls::trust_bundle(std::path::Path::new("ca.pem")).is_err());
        let path = std::env::temp_dir().join(format!("neon-ca-{}", std::process::id()));
        std::fs::File::create_new(&path).unwrap();
        assert!(crate::http_tls::trust_bundle(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn query_omits_release_and_rejects_paths() {
        let q = query("Frieren S02E03 | EN").unwrap();
        assert!(
            q.url
                .ends_with("languages=en&query=Frieren&season_number=2&episode_number=3"),
            "{}",
            q.url
        );
        assert!(
            query("A & B | fr")
                .unwrap()
                .url
                .ends_with("query=A%20%26%20B")
        );
        for s in [
            "https://cdn.invalid/video?token=abc | en",
            "C:\\Media\\Video | en",
            "Show | eng",
            " | en",
            "Show | en&x=1",
        ] {
            assert!(query(s).is_err())
        }
    }

    #[test]
    fn filters_wrong_episode_and_ranks_release_without_guessing_roles() {
        let q = query("Signs S01E02 | en").unwrap();
        let item = |id: u64, name: &str, ep: u64, file: &str| {
            json!({"attributes":{
                "language":"en","release":name,"feature_details":{"episode_number":ep,"season_number":1,"parent_title":"Signs"},
                "files":[{"file_id":id,"file_name":file}]
            }})
        };
        let mut machine = item(4, "BluRay", 2, "Show.cc.srt");
        machine["attributes"]["machine_translated"] = json!(true);
        let mut other = item(6, "DVD", 2, "Show.cc.srt");
        other["attributes"]["language"] = json!("de");
        let data = json!({"data":[item(1,"Signs",2,"Signs.srt"),item(2,"BluRay",3,"Show.srt"),
            item(3,"Signs.BluRay.Group",2,"Show.sdh.srt"),machine,item(1,"Dup",2,"Show.srt"),
            item(5,"DVD",2,"Show.dubtitles.srt"),other]});
        let rows = choices(
            &q,
            &super::super::MatchContext {
                release: "signs.s01e02.bluray.group".into(),
                secondary: true,
                audio: Some("en".into()),
                fps: None,
            },
            &data,
        )
        .unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].label.contains("Dub captions"));
        assert!(rows[1].label.contains("SDH"));
        assert!(rows[2].label.contains("Type unknown"));
    }

    #[test]
    fn replay_keyed_provider_episode_contract() {
        let data = serde_json::from_str(include_str!(
            "../../tests/fixtures/providers/opensubtitles.json"
        ))
        .unwrap();
        let q = query("Example Series S02E03 | en").unwrap();
        let found = choices(&q, &Default::default(), &data).unwrap();
        let ids: Vec<_> = found
            .iter()
            .map(|row| match &row.action {
                Action::Download(id, _, _) => *id,
                _ => panic!("download action"),
            })
            .collect();
        assert_eq!(ids, [301, 302, 309]);
        assert!(found[2].display.as_ref().unwrap().title_unverified);
        assert!(found[2].label.contains("Title unverified"));
        assert!(!found[0].display.as_ref().unwrap().title_unverified);
        assert_eq!(
            found[0].display.as_ref().unwrap().episode,
            Some(super::super::EpisodeEvidence::MetadataMatch)
        );
        assert_eq!(
            found[1].display.as_ref().unwrap().episode,
            Some(super::super::EpisodeEvidence::Unverified)
        );
        assert!(found[1].label.contains("Episode unverified"));
    }

    #[test]
    fn movie_identity_uses_provider_title_and_explicit_year_only() {
        let q = query("Example Movie (2024) | en").unwrap();
        let row = |id, title: Value, year| {
            json!({"attributes":{"language":"en",
            "feature_details":{"feature_type":"Movie","title":title,"year":year},
            "files":[{"file_id":id,"file_name":"Movie.en.srt"}]}})
        };
        let data = json!({"data":[row(1,json!("Example Movie"),2024),row(2,json!("Another Movie"),2024),
            row(3,Value::Null,2024),row(4,json!("Example Movie"),2025)]});
        let results = choices(&q, &Default::default(), &data).unwrap();
        assert_eq!(results.len(), 2);
        assert!(matches!(results[0].action, Action::Download(1, ..)));
        assert!(matches!(results[1].action, Action::Download(3, ..)));
        assert!(results[1].label.contains("Title unverified"));
        assert!(results[1].display.as_ref().unwrap().title_unverified);
    }

    #[test]
    fn link_is_https_and_host_scoped() {
        assert!(allowed("https://dl.opensubtitles.com/file.srt?token=a"));
        for url in [
            "https://evilopensubtitles.com/f",
            "http://dl.opensubtitles.org/f",
            "https://x@dl.opensubtitles.com/f",
            "https://opensubtitles.com.evil.com/f",
            "file:///tmp/file",
        ] {
            assert!(!allowed(url))
        }
    }

    #[test]
    fn temporary_subtitles_validate_and_expire() {
        for bad in [
            "<html>Access denied</html>",
            "1\n00:00:00,000 --> 00:00:01,000\nhello\x01",
            "1\n00:00:00,000 --> 00:00:01,000\nhello\n[Events]",
            "1\n00:00:00,000 --> 00:00:01,000\nhello\n[Script Info]",
            "1\nx --> x\ntext",
            "1\n00:00:00,000 --> 00:00:01,000\n\0",
        ] {
            assert!(store(bad, String::new(), String::new()).is_err())
        }
        let f = store(
            "1\n00:00:00,000 --> 00:00:01,000\nCaption",
            String::new(),
            String::new(),
        )
        .unwrap();
        let other = store(
            "1\r\n00:00:00,000 --> 00:00:01,000\r\nCaption",
            String::new(),
            String::new(),
        )
        .unwrap();
        assert_eq!(f.content_id, other.content_id);
        let path = f.path.clone();
        assert!(path.is_file());
        drop(f);
        assert!(!path.exists())
    }

    #[test]
    fn online_srt_rejects_render_resource_amplification_and_malformed_tail() {
        let overlapping: String = (1..=40_000)
            .map(|n| format!("{n}\n00:00:00,000 --> 00:00:01,000\n{n:x}\n\n"))
            .collect();
        assert!(overlapping.len() < 2 * 1024 * 1024);
        assert!(store(&overlapping, "Dense".into(), "en".into()).is_err());
        let malformed =
            "1\n00:00:00,000 --> 00:00:01,000\nGood\n\n2\n00:00:00,000 --> nonsense\nBad";
        assert!(store(malformed, "Malformed".into(), "en".into()).is_err());
        let giant = format!(
            "1\n00:00:00,000 --> 00:00:01,000\n{}\n",
            "aaaaaaaa\n".repeat(3000)
        );
        assert!(giant.len() < 2 * 1024 * 1024);
        assert!(store(&giant, "Large single caption".into(), "en".into()).is_err());
    }

    #[test]
    fn online_srt_store_preserves_multiline_text_and_normalizes_validated_boundaries() {
        let raw = "\u{feff}1\r\n00:00:00,000 --> 00:00:02,000\r\n<i>Été</i>\r\n世界\r\n    \r\n2\r\n00:00:01.000 --> 00:00:03.000 X1:10 X2:120 Y1:10 Y2:40\r\nTime: A --> B\r\n";
        let file = store(raw, "Valid".into(), "en".into()).unwrap();
        let data = std::fs::read_to_string(&file.path).unwrap();
        assert_eq!(
            data,
            "1\n00:00:00,000 --> 00:00:02,000\n<i>Été</i>\n世界\n\n2\n00:00:01.000 --> 00:00:03.000 X1:10 X2:120 Y1:10 Y2:40\nTime: A --> B\n"
        );
        assert_eq!(
            file.owned_digest,
            Some(Sha256::digest(data.as_bytes()).into())
        );
        let path = file.path.clone();
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn x46_store_rejects_archive_binary_oversized_and_traversal_payloads() {
        let oversized_line = format!("1\n00:00:00,000 --> 00:00:01,000\n{}\n", "a".repeat(16385));
        let oversized_body = format!(
            "1\n00:00:00,000 --> 00:00:01,000\n{}\n",
            "line\n".repeat(450_000)
        );
        for bad in [
            "PK\x03\x04\x14\x00\x00\x00../../evil.srt",
            "Rar!\x1a\x07\x00archive",
            "../../etc/passwd",
            "[Script Info]\nTitle: test\n[Events]\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,hi",
            oversized_line.as_str(),
            oversized_body.as_str(),
        ] {
            assert!(store(bad, "../../evil.srt".into(), "en".into()).is_err());
        }
        let f = store(
            "1\n00:00:00,000 --> 00:00:01,000\nSafe",
            "../../evil.srt".into(),
            "en".into(),
        )
        .unwrap();
        let file_name = f.path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!file_name.contains(".."));
        assert!(file_name.ends_with(".srt"));
        let path = f.path.clone();
        drop(f);
        assert!(!path.exists());
    }
}
