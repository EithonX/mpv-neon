use super::clean;
use super::{Action, Choice, File, Result, SubTrack, parse_anime_episode, role};
use crate::worker::percent_encode_query;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Write;
use std::time::{Duration, SystemTime};

const API: &str = "https://api.opensubtitles.com/api/v1";
const AGENT: &str = concat!("Neon v", env!("CARGO_PKG_VERSION"));
const BAD: &str = "Invalid provider response";

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .new_agent()
}
fn key() -> Result<String> {
    std::env::var("NEON_OPENSUBTITLES_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or("OpenSubtitles key missing")
}
fn error(e: &ureq::Error) -> &'static str {
    match e {
        ureq::Error::StatusCode(401 | 403) => "OpenSubtitles denied access",
        ureq::Error::StatusCode(406 | 429) => "OpenSubtitles limit reached",
        _ => "OpenSubtitles unavailable",
    }
}
fn body(mut r: ureq::http::Response<ureq::Body>) -> Result<String> {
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
struct Query {
    url: String,
    lang: String,
    season: Option<u32>,
    episode: Option<u32>,
}
fn query(text: &str) -> Result<Query> {
    let bad = "Enter a title and language · Title | en";
    let (title, lang) = text.rsplit_once('|').ok_or(bad)?;
    let lang = lang.trim().to_ascii_lowercase();
    let title = title.trim();
    if title.is_empty()
        || title.len() > 200
        || title.contains(['|', '/', '\\', '?', '@', '=', '#', '%'])
        || title.chars().any(char::is_control)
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
        url,
        lang,
        season,
        episode,
    })
}
fn score(release: &str, candidate: &str) -> usize {
    let split = |c: char| !c.is_alphanumeric();
    let tokens: HashSet<_> = release.split(split).filter(|s| s.len() > 2).collect();
    let parts: HashSet<_> = candidate.split(split).collect();
    tokens.intersection(&parts).count()
}
fn choices(q: &Query, release: &str, data: &Value) -> Result<Vec<Choice>> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let release = release.to_lowercase();
    for item in data["data"].as_array().ok_or(BAD)?.iter().take(100) {
        let a = &item["attributes"];
        let f = &a["feature_details"];
        if a["language"] != q.lang || a["machine_translated"] == true || a["ai_translated"] == true
        {
            continue;
        }
        if [(q.season, "season_number"), (q.episode, "episode_number")]
            .iter()
            .any(|(expected, k)| {
                expected.is_some_and(|n| f[k].as_u64().is_some_and(|v| v != u64::from(n)))
            })
        {
            continue;
        }
        let Some(files) = a["files"].as_array() else {
            continue;
        };
        for file in files.iter().take(8) {
            let Some(id) = file["file_id"]
                .as_u64()
                .filter(|n| *n > 0 && seen.insert(*n))
            else {
                continue;
            };
            let filename = clean(file["file_name"].as_str().unwrap_or_default());
            let name = clean(
                a["release"]
                    .as_str()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or(&filename),
            );
            let suffix = filename
                .rsplit_once('.')
                .map_or("", |(s, _)| s)
                .rsplit_once(['.', '_', '-'])
                .map_or("", |(_, s)| s)
                .trim()
                .to_lowercase();
            let title = match suffix.as_str() {
                "sdh" | "cc" | "forced" | "dubtitles" | "dubtitle" | "signs" | "songs" | "full"
                | "signs and songs" => suffix,
                _ => String::new(),
            };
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
            let label = format!("{} · {kind} · {detail}{year}", q.lang.to_uppercase());
            let rank = score(&release, &name.to_lowercase())
                + usize::from(q.episode.is_some() && f["episode_number"].is_number()) * 100;
            rows.push((
                rank,
                Choice {
                    label,
                    action: Action::Download(
                        id,
                        format!("OpenSubtitles · {kind} · #{id}"),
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
pub(super) fn search(text: &str, release: &str) -> Result<Vec<Choice>> {
    let q = query(text)?;
    let response = agent()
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
fn store(data: &str, title: String, lang: String) -> Result<File> {
    let data = data.trim_start_matches('\u{feff}').trim();
    let mut lines = data.lines();
    if data.contains('\0')
        || !lines
            .next()
            .is_some_and(|s| s.trim().parse::<u32>().is_ok())
        || !lines.next().is_some_and(|s| s.contains("-->"))
        || neon_core::subs::search::parse_subtitles(data).is_empty()
    {
        return Err("Invalid SRT download");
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
    let file = File {
        path,
        online: true,
        title,
        lang,
    };
    let result = output.write_all(data.as_bytes());
    drop(output);
    result.map_err(|_| err)?;
    Ok(file)
}
pub(super) fn download(id: u64, title: String, lang: String) -> Result<File> {
    let agent = agent();
    let mut request = agent
        .post(format!("{API}/download"))
        .header("Api-Key", key()?)
        .header("User-Agent", AGENT)
        .header("Content-Type", "application/json");
    if let Ok(token) = std::env::var("NEON_OPENSUBTITLES_TOKEN")
        && !token.is_empty()
    {
        request = request.header("Authorization", format!("Bearer {token}"))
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
    let response = agent
        .get(url)
        .header("User-Agent", AGENT)
        .call()
        .map_err(|e| error(&e))?;
    store(&body(response)?, title, lang)
}

#[cfg(test)]
mod tests {
    use super::*;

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
                "language":"en","release":name,"feature_details":{"episode_number":ep,"season_number":1},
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
        let rows = choices(&q, "Signs.S01E02.BluRay.Group", &data).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].label.contains("SDH"));
        assert!(rows[1].label.contains("Type unknown"));
        assert!(rows[2].label.contains("Dub captions"));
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
        let path = f.path.clone();
        assert!(path.is_file());
        drop(f);
        assert!(!path.exists())
    }
}
