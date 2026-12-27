use super::{Action, Answer, Choice, File, MatchContext, Result, SubTrack, clean, provider, role};
use crate::worker::percent_encode_query;
use serde_json::Value;
use std::collections::HashSet;

const API: &str = "https://api.subdl.com/api/v2";
const DOWNLOAD: &str = "https://dl.subdl.com";
const BAD: &str = "Invalid SubDL response";
const EMPTY: &str = "No SubDL matches · Check title, episode or language";
const LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Search {
    title: String,
    lang: String,
    episode: Option<(u32, u32)>,
    context: MatchContext,
}

#[derive(Clone)]
pub(crate) struct Title {
    id: u64,
    query_id: String,
    imdb: Option<String>,
}

#[derive(Clone)]
pub(crate) enum Task {
    Titles(Search),
    Tracks(Search, Title),
    Fetch {
        url: String,
        size: usize,
        title: String,
        lang: String,
    },
}

fn key() -> Result<String> {
    let key = std::env::var("NEON_SUBDL_KEY").map_err(|_| "SubDL key missing")?;
    if !valid_key(&key) {
        return Err("SubDL key invalid");
    }
    Ok(key)
}

fn valid_key(key: &str) -> bool {
    super::valid_header_key(key)
}

pub(super) fn configured() -> bool {
    key().is_ok()
}

pub(super) fn start(text: &str, context: MatchContext) -> Result<Task> {
    let query = provider::query(text)?;
    let raw = text.rsplit_once('|').ok_or(BAD)?.0.trim();
    let episode_token = |token: &str| {
        let upper = token.to_ascii_uppercase();
        let digits = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
        let digit_prefix = |word: &str| word.as_bytes().first().is_some_and(u8::is_ascii_digit);
        upper.strip_prefix('S').is_some_and(|tail| {
            digits(tail)
                || tail
                    .split_once('E')
                    .is_some_and(|(season, episode)| digits(season) && digit_prefix(episode))
        }) || upper
            .strip_prefix("EP")
            .or_else(|| upper.strip_prefix('E'))
            .is_some_and(digit_prefix)
            || upper
                .split_once('X')
                .is_some_and(|(season, episode)| digits(season) && digit_prefix(episode))
    };
    let contains_episode = |title: &str| {
        title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(episode_token)
    };
    let (title, episode) = if let Some((title, token)) = raw.rsplit_once(char::is_whitespace)
        && episode_token(token)
        && let Some((season, episode)) = token
            .to_ascii_uppercase()
            .strip_prefix('S')
            .and_then(|token| token.split_once('E'))
    {
        let number = |s: &str| {
            (!s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<u32>().ok())
                .flatten()
        };
        let season = number(season).ok_or("Specify the season · Title S01E03 | en")?;
        let episode = number(episode)
            .filter(|n| *n > 0)
            .ok_or("Ambiguous episode · Enter one title and episode")?;
        if contains_episode(title) {
            return Err("Enter one episode · Title S01E03 | en");
        }
        (title.trim(), Some((season, episode)))
    } else if query.episode.is_some() || contains_episode(raw) {
        return Err("Specify the season and episode · Title S01E03 | en");
    } else {
        (raw, None)
    };
    if matches!(title, "." | "..") || title.chars().count() < 2 {
        return Err("Enter a title · Title | en");
    }
    Ok(Task::Titles(Search {
        title: title.to_owned(),
        lang: query.lang,
        episode,
        context,
    }))
}

fn title_id(value: &Value) -> Option<(u64, String)> {
    if let Some(id) = value.as_u64().filter(|n| *n > 0) {
        return Some((id, id.to_string()));
    }
    let raw = value.as_str()?;
    let digits = raw.strip_prefix("sd").unwrap_or(raw);
    if digits.is_empty() || digits.len() > 18 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((
        digits.parse::<u64>().ok().filter(|n| *n > 0)?,
        raw.to_owned(),
    ))
}

fn imdb_id(value: &Value) -> Option<String> {
    let value = value.as_str()?;
    value
        .strip_prefix("tt")
        .filter(|s| (7..=10).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        .map(|_| value.to_owned())
}

fn file_id(raw: &str) -> bool {
    (1..=128).contains(&raw.len())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn direct_url(parent: &str, file: &str, url: &str) -> Result<String> {
    if !file_id(parent) || !file_id(file) {
        return Err(BAD);
    }
    let path = format!("/subtitle/{parent}/{file}");
    let absolute = format!("{DOWNLOAD}{path}");
    if url != path && url != absolute {
        return Err("Unsafe SubDL download link");
    }
    Ok(absolute)
}

fn rows<'a>(value: &'a Value, field: &str) -> Result<&'a [Value]> {
    if value["error"]["code"] == "quota_exceeded" {
        return Err("SubDL limit reached");
    }
    if value.get("error").is_some_and(|e| !e.is_null()) || value["status"] == false {
        return Err(BAD);
    }
    value[field].as_array().map(Vec::as_slice).ok_or(BAD)
}

impl Search {
    fn kind(&self) -> &'static str {
        if self.episode.is_some() {
            "tv"
        } else {
            "movie"
        }
    }

    fn titles_url(&self) -> String {
        format!(
            "{API}/movies/search?q={}&type={}&limit=20",
            percent_encode_query(&self.title),
            self.kind()
        )
    }

    fn tracks_url(&self, title: &Title) -> String {
        let id = if let Some(imdb) = &title.imdb {
            format!("imdb_id={imdb}")
        } else {
            format!("sd_id={}", title.query_id)
        };
        let mut url = format!(
            "{API}/subtitles/search?{id}&type={}&languages={}&unpack=1",
            self.kind(),
            self.lang
        );
        if let Some((season, episode)) = self.episode {
            url += &format!("&season={season}&episode={episode}");
        }
        url
    }

    fn titles(&self, value: &Value) -> Result<Answer> {
        let mut seen = HashSet::new();
        let mut choices = Vec::new();
        let mut malformed = false;
        for row in rows(value, "results")?.iter().take(30) {
            let (Some((id, query_id)), Some(name), Some(kind)) = (
                title_id(&row["sd_id"]),
                row["name"].as_str(),
                row["type"].as_str(),
            ) else {
                malformed = true;
                continue;
            };
            let name = clean(name);
            if name.is_empty() || name.contains("://") || !matches!(kind, "movie" | "tv") {
                malformed = true;
                continue;
            }
            if kind != self.kind() || !seen.insert(id) {
                continue;
            }
            let year = row["year"].as_u64().filter(|y| (1888..=2100).contains(y));
            let imdb = imdb_id(&row["imdb_id"]);
            let label = year.map_or_else(
                || format!("{name} · SD {id}"),
                |year| format!("{name} ({year}) · SD {id}"),
            );
            choices.push(Choice {
                label,
                display: None,
                action: Action::Subdl(Box::new(Task::Tracks(
                    self.clone(),
                    Title { id, query_id, imdb },
                ))),
            });
        }
        if choices.is_empty() {
            return Err(if malformed { BAD } else { EMPTY });
        }
        Ok(Answer::Choices(choices))
    }

    fn tracks(&self, title: &Title, value: &Value) -> Result<Answer> {
        let matches = rows(value, "results")?;
        let subtitles = rows(value, "subtitles")?;
        if matches.is_empty() && subtitles.is_empty() {
            return Err(EMPTY);
        }
        if matches.is_empty() {
            return Err(BAD);
        }
        if matches.iter().any(|matched| {
            title_id(&matched["sd_id"]).is_none_or(|(id, _)| id != title.id)
                || matched["type"] != self.kind()
                || title
                    .imdb
                    .as_ref()
                    .is_some_and(|imdb| imdb_id(&matched["imdb_id"]).as_ref() != Some(imdb))
        }) {
            return Err("SubDL returned a different title");
        }
        if subtitles.is_empty() {
            return Err(EMPTY);
        }

        let mut seen = HashSet::new();
        let mut ranked = Vec::new();
        let mut malformed = None;
        for subtitle in subtitles.iter().take(200) {
            let (Some(parent), Some(files)) = (
                subtitle["n_id"].as_str().filter(|s| file_id(s)),
                subtitle["unpack_files"].as_array(),
            ) else {
                malformed = Some(BAD);
                continue;
            };
            for file in files.iter().take(150) {
                let (Some(format), Some(language)) =
                    (file["format"].as_str(), file["language"].as_str())
                else {
                    malformed = Some(BAD);
                    continue;
                };
                if !format.eq_ignore_ascii_case("srt")
                    || !language.eq_ignore_ascii_case(&self.lang)
                    || !self.matches_episode(file)
                {
                    continue;
                }
                let Some(size) = file["size"].as_u64() else {
                    malformed = Some(BAD);
                    continue;
                };
                if size == 0 || size > LIMIT as u64 {
                    continue;
                }
                let (Some(id), Some(link), Some(name), Some(hearing)) = (
                    file["file_n_id"].as_str(),
                    file["url"].as_str(),
                    file["name"].as_str(),
                    file["hi"].as_bool(),
                ) else {
                    malformed = Some(BAD);
                    continue;
                };
                let url = match direct_url(parent, id, link) {
                    Ok(url) => url,
                    Err(error) => {
                        malformed = Some(error);
                        continue;
                    }
                };
                let filename = clean(name);
                if filename.is_empty() || filename.contains("://") {
                    malformed = Some(BAD);
                    continue;
                }
                let release = clean(file["release_name"].as_str().unwrap_or(&filename));
                let release = if release.is_empty() || release.contains("://") {
                    &filename
                } else {
                    &release
                };
                if !super::episode_hint_compatible(self.episode, &filename)
                    || !super::episode_hint_compatible(self.episode, release)
                    || !seen.insert(url.clone())
                {
                    continue;
                }
                let track = SubTrack {
                    title: super::public::role_hint(&filename, ""),
                    hearing_impaired: hearing,
                    ..Default::default()
                };
                let kind = role(&track);
                let label = format!("{} · {kind} · {release}", self.lang.to_uppercase());
                let choice = Choice {
                    label,
                    display: Some(super::ChoiceDisplay {
                        release: release.clone(),
                        role: kind,
                        fps: None,
                        episode: self.episode.map(|_| super::EpisodeEvidence::MetadataMatch),
                        title_unverified: false,
                    }),
                    action: Action::Subdl(Box::new(Task::Fetch {
                        url,
                        size: size as usize,
                        title: format!("SubDL · {kind} · {release}"),
                        lang: self.lang.clone(),
                    })),
                };
                ranked.push((self.context.rank(&self.lang, kind, release, None), choice));
            }
        }
        ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
        if ranked.is_empty() {
            return Err(malformed.unwrap_or("No matching SRT files on SubDL"));
        }
        Ok(Answer::Choices(
            ranked
                .into_iter()
                .take(40)
                .map(|(_, choice)| choice)
                .collect(),
        ))
    }

    fn matches_episode(&self, file: &Value) -> bool {
        match self.episode {
            Some((season, episode)) => {
                file["season"].as_u64() == Some(u64::from(season))
                    && file["episode"].as_u64() == Some(u64::from(episode))
            }
            None => ["season", "episode"]
                .iter()
                .all(|field| file[*field].is_null() || file[*field].as_u64() == Some(0)),
        }
    }
}

fn status(code: u16) -> &'static str {
    match code {
        300..=399 => "SubDL redirected the request · Refused",
        400 => "SubDL rejected the request",
        401..=403 => "SubDL denied access",
        404 => "SubDL result no longer available",
        429 => "SubDL limit reached",
        500..=599 => "SubDL unavailable",
        _ => BAD,
    }
}

fn network_error(error: &ureq::Error) -> &'static str {
    match error {
        ureq::Error::StatusCode(code) => status(*code),
        ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => status(302),
        ureq::Error::Timeout(_) => "SubDL timed out",
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "SubDL secure connection failed",
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => "SubDL timed out",
        ureq::Error::BodyExceedsLimit(_) | ureq::Error::Protocol(_) => BAD,
        _ => "SubDL unavailable",
    }
}

fn fetch(agent: &ureq::Agent, url: &str, download: bool) -> Result<Vec<u8>> {
    if download {
        let path = url.strip_prefix(DOWNLOAD).ok_or(BAD)?;
        let (parent, file) = path
            .strip_prefix("/subtitle/")
            .and_then(|path| path.split_once('/'))
            .ok_or(BAD)?;
        direct_url(parent, file, url)?;
    } else if !url
        .strip_prefix(API)
        .is_some_and(|tail| tail.starts_with('/'))
    {
        return Err(BAD);
    }
    let key = key()?;
    let request = agent.get(url).header("User-Agent", provider::AGENT);
    let mut response = if download {
        request.header("X-API-Key", key).call()
    } else {
        request
            .header("Authorization", format!("Bearer {key}"))
            .call()
    }
    .map_err(|error| network_error(&error))?;
    if response.status().as_u16() != 200 {
        return Err(status(response.status().as_u16()));
    }
    response
        .body_mut()
        .with_config()
        .limit(LIMIT as u64)
        .read_to_vec()
        .map_err(|error| network_error(&error))
}

fn json(agent: &ureq::Agent, url: &str) -> Result<Value> {
    serde_json::from_slice(&fetch(agent, url, false)?).map_err(|_| BAD)
}

fn timestamp(value: &str) -> Option<u32> {
    let b = value.as_bytes();
    if b.len() != 12 || b[2] != b':' || b[5] != b':' || b[8] != b',' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, b)| matches!(i, 2 | 5 | 8) || b.is_ascii_digit())
    {
        return None;
    }
    let hours = value[0..2].parse::<u32>().ok()?;
    let minutes = value[3..5].parse::<u32>().ok()?;
    let seconds = value[6..8].parse::<u32>().ok()?;
    let milliseconds = value[9..12].parse::<u32>().ok()?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    Some(((hours * 60 + minutes) * 60 + seconds) * 1000 + milliseconds)
}

fn valid_srt(data: &str) -> bool {
    let data = data.trim_start_matches('\u{feff}').trim();
    if data.len() > LIMIT
        || data
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || data.lines().any(|line| line.len() > 16384)
    {
        return false;
    }
    let mut lines = data.lines().peekable();
    let mut cues = 0;
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.trim().parse::<u32>().is_ok_and(|n| n > 0) {
            return false;
        }
        let Some((start, end)) = lines.next().and_then(|line| line.split_once(" --> ")) else {
            return false;
        };
        if !timestamp(start.trim())
            .zip(timestamp(end.trim()))
            .is_some_and(|(start, end)| end > start)
        {
            return false;
        }
        let mut caption = false;
        while lines.peek().is_some_and(|line| !line.trim().is_empty()) {
            let line = lines.next().unwrap_or_default().trim();
            if line.eq_ignore_ascii_case("[events]") || line.eq_ignore_ascii_case("[script info]") {
                return false;
            }
            caption = true;
        }
        if !caption {
            return false;
        }
        cues += 1;
    }
    cues > 0
}

fn store(bytes: &[u8], size: usize, title: String, lang: String) -> Result<File> {
    if bytes.len() != size || size > LIMIT {
        return Err("Invalid SubDL download size");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "Invalid SubDL SRT download")?;
    if !valid_srt(text) {
        return Err("Invalid SubDL SRT download");
    }
    let mut file = provider::store(text, title, lang)?;
    file.source = "SubDL";
    Ok(file)
}

pub(super) fn run(task: Task, agent: &ureq::Agent) -> Result<Answer> {
    match task {
        Task::Titles(search) => search.titles(&json(agent, &search.titles_url())?),
        Task::Tracks(search, title) => {
            search.tracks(&title, &json(agent, &search.tracks_url(&title))?)
        }
        Task::Fetch {
            url,
            size,
            title,
            lang,
        } => Ok(Answer::Subtitle(store(
            &fetch(agent, &url, true)?,
            size,
            title,
            lang,
        )?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn search(text: &str) -> Search {
        let Task::Titles(search) = start(text, MatchContext::default()).unwrap() else {
            panic!("Expected title search");
        };
        search
    }

    fn title() -> Title {
        Title {
            id: 123456,
            query_id: "sd123456".into(),
            imdb: Some("tt1375666".into()),
        }
    }

    fn part(id: &str, season: u32, episode: u32, format: &str, lang: &str) -> Value {
        json!({
            "file_n_id": id, "name": "Episode.One.srt", "release_name": "Episode One",
            "season": season, "episode": episode, "language": lang, "hi": false,
            "format": format, "size": 12345, "md5": "example-md5",
            "url": format!("/subtitle/parent_n_id/{id}")
        })
    }

    fn payload(files: &[Value], kind: &str) -> Value {
        json!({
            "status": true,
            "results": [{"sd_id":123456,"imdb_id":"tt1375666","type":kind,"name":"Example"}],
            "subtitles": [{"n_id":"parent_n_id","url":"/subtitle/parent_n_id.zip","unpack_files":files}]
        })
    }

    #[test]
    fn query_uses_only_explicit_title_language_and_episode() {
        let q = search("A & B S02E03 | EN");
        assert_eq!(
            q.titles_url(),
            format!("{API}/movies/search?q=A%20%26%20B&type=tv&limit=20")
        );
        assert_eq!(
            q.tracks_url(&title()),
            format!(
                "{API}/subtitles/search?imdb_id=tt1375666&type=tv&languages=en&unpack=1&season=2&episode=3"
            )
        );
        assert!(
            start(
                "https://cdn.invalid/v?token=secret | en",
                MatchContext::default()
            )
            .is_err()
        );
        assert!(start("C:\\Library\\A | en", MatchContext::default()).is_err());
        assert!(start("Example - 03 | en", MatchContext::default()).is_err());
        assert!(start("A & B EP03 | en", MatchContext::default()).is_err());
        assert!(start("Example S01E02 S01E03 | en", MatchContext::default()).is_err());
        assert!(start("Example S01E02-03 | en", MatchContext::default()).is_err());
        assert_eq!(search("A Scene | en").kind(), "movie");
        assert_eq!(search("S1m0ne | en").kind(), "movie");
        assert_eq!(search("S1m0ne | en").title, "S1m0ne");
        assert!(start("Example S01E02E03 | en", MatchContext::default()).is_err());
        assert!(start("Example S01E02-EP03 | en", MatchContext::default()).is_err());
        assert!(start("Example E01E02 | en", MatchContext::default()).is_err());
        assert!(start("Example | en&key=secret", MatchContext::default()).is_err());
    }

    #[test]
    fn title_choices_require_provider_identity_and_confirm_selected_id() {
        let q = search("Example | en");
        let fixture = json!({"results":[
            {"sd_id":"sd123456","type":"movie","name":"Example","year":2010,"imdb_id":"tt1375666"},
            {"sd_id":"sd123457","type":"tv","name":"Example","year":2011},
            {"sd_id":123458,"type":"movie","name":"Example sequel","year":2012}
        ]});
        let Answer::Choices(choices) = q.titles(&fixture).unwrap() else {
            panic!()
        };
        assert_eq!(choices.len(), 2);
        let Action::Subdl(task) = &choices[0].action else {
            panic!()
        };
        let Task::Tracks(q, title) = task.as_ref() else {
            panic!()
        };
        assert_eq!(title.id, 123456);
        assert!(q.tracks_url(title).contains("imdb_id=tt1375666"));
        let wrong = json!({"results":[{"sd_id":"../../bad","type":"movie","name":"Example"}]});
        assert!(q.titles(&wrong).is_err());
        assert!(
            q.titles(&json!({"results":[{"name":"Only name"}]}))
                .is_err()
        );
        assert_eq!(q.titles(&json!({"results":[]})).err(), Some(EMPTY));
        assert_eq!(
            q.titles(&json!({"error":{"code":"quota_exceeded"}})).err(),
            Some("SubDL limit reached")
        );
    }

    #[test]
    fn replay_individual_pack_file_episode_contract() {
        let data = serde_json::from_str(include_str!("../../tests/fixtures/providers/subdl.json"))
            .unwrap();
        let q = search("Example Series S02E03 | en");
        let Answer::Choices(rows) = q.tracks(&title(), &data).unwrap() else {
            panic!("subtitle list")
        };
        assert_eq!(rows.len(), 1);
        let Action::Subdl(task) = &rows[0].action else {
            panic!("fetch")
        };
        assert!(
            matches!(task.as_ref(), Task::Fetch {url,..} if url=="https://dl.subdl.com/subtitle/pack_demo/correct")
        );
        assert_eq!(
            rows[0].display.as_ref().unwrap().episode,
            Some(super::super::EpisodeEvidence::MetadataMatch)
        );
    }

    #[test]
    fn tracks_match_exact_episode_and_only_use_individual_srt_files() {
        let q = search("Example S01E02 | en");
        let mut duplicate = part("correct", 1, 2, "srt", "EN");
        duplicate["release_name"] = json!("Alternative duplicate");
        let data = payload(
            &[
                part("wrong", 1, 3, "srt", "EN"),
                part("archive", 1, 2, "zip", "EN"),
                part("french", 1, 2, "srt", "FR"),
                part("correct", 1, 2, "srt", "EN"),
                duplicate,
            ],
            "tv",
        );
        let Answer::Choices(choices) = q.tracks(&title(), &data).unwrap() else {
            panic!()
        };
        assert_eq!(choices.len(), 1);
        let Action::Subdl(task) = &choices[0].action else {
            panic!()
        };
        let Task::Fetch {
            url, size, lang, ..
        } = task.as_ref()
        else {
            panic!()
        };
        assert_eq!(url, "https://dl.subdl.com/subtitle/parent_n_id/correct");
        assert_eq!(*size, 12345);
        assert_eq!(lang, "en");
        assert_eq!(
            q.tracks(&title(), &payload(&[part("x", 1, 3, "srt", "EN")], "tv"))
                .err(),
            Some("No matching SRT files on SubDL")
        );
        let mut wrong_title = data;
        wrong_title["results"][0]["sd_id"] = json!(99999);
        assert_eq!(
            q.tracks(&title(), &wrong_title).err(),
            Some("SubDL returned a different title")
        );
        assert_eq!(
            q.tracks(
                &title(),
                &json!({"status":true,"results":[],"subtitles":[]})
            )
            .err(),
            Some(EMPTY)
        );
        assert_eq!(
            q.tracks(&title(), &json!({"status":false})).err(),
            Some(BAD)
        );
        let mut file = part("correct", 1, 2, "srt", "EN");
        file["size"] = json!(LIMIT + 1);
        assert_eq!(
            q.tracks(&title(), &payload(&[file], "tv")).err(),
            Some("No matching SRT files on SubDL")
        );
        let mut file = part("correct", 1, 2, "srt", "EN");
        file["url"] = json!("https://evil.invalid/subtitle/parent_n_id/correct");
        assert_eq!(
            q.tracks(&title(), &payload(&[file], "tv")).err(),
            Some("Unsafe SubDL download link")
        );
    }

    #[test]
    fn malformed_individual_rows_do_not_hide_verified_subtitle_candidates() {
        let q = search("Example S01E02 | en");
        let good = part("correct", 1, 2, "srt", "EN");
        let mut bad = good.clone();
        bad["url"] = json!("https://evil.invalid/wrong");
        let data = payload(&[bad, json!({"format":"srt"}), good], "tv");
        let Answer::Choices(found) = q.tracks(&title(), &data).unwrap() else {
            panic!("valid subtitle list")
        };
        assert_eq!(found.len(), 1);
        let mut contradictory = data;
        let wrong = json!({"sd_id":99999,"type":"tv"});
        contradictory["results"].as_array_mut().unwrap().push(wrong);
        assert_eq!(
            q.tracks(&title(), &contradictory).err(),
            Some("SubDL returned a different title")
        );
    }

    #[test]
    fn download_links_are_exact_https_host_and_parent_file_pairs() {
        assert_eq!(
            direct_url("parent_n_id", "file123", "/subtitle/parent_n_id/file123"),
            Ok("https://dl.subdl.com/subtitle/parent_n_id/file123".into())
        );
        for url in [
            "https://dl.subdl.com.evil.invalid/subtitle/parent_n_id/file123",
            "http://dl.subdl.com/subtitle/parent_n_id/file123",
            "https://evil@dl.subdl.com/subtitle/parent_n_id/file123",
            "https://dl.subdl.com:443/subtitle/parent_n_id/file123",
            "/subtitle/parent_n_id/file123?api_key=secret",
            "/subtitle/parent_n_id/otherfile",
            "/subtitle/parent_n_id/../file123",
            "/subtitle/parent_n_id/%66ile123",
        ] {
            assert!(direct_url("parent_n_id", "file123", url).is_err());
        }
        assert!(direct_url("../x", "file123", "/subtitle/../x/file123").is_err());
        assert!(direct_url("x", "file#123", "/subtitle/x/file#123").is_err());
    }

    #[test]
    fn strict_srt_size_content_and_temporary_ownership() {
        let valid = b"1\r\n00:00:00,100 --> 00:00:01,200\r\nHello\r\n\r\n2\r\n00:00:02,000 --> 00:00:03,200\r\nWorld\r\n";
        let file = store(valid, valid.len(), "SubDL".into(), "en".into()).unwrap();
        assert_eq!(file.source, "SubDL");
        assert!(file.path.exists());
        assert!(file.path.extension().is_some_and(|e| e == "srt"));
        let path = file.path.clone();
        drop(file);
        assert!(!path.exists());
        assert!(store(valid, valid.len() + 1, "SubDL".into(), "en".into()).is_err());
        for data in [
            "<html>denied</html>",
            "PK\x03\x04\x00file",
            "1\n00:00:05,000 --> 00:00:01,000\nBackwards",
            "1\n00:70:05,000 --> 00:80:01,000\nInvalid minutes",
            "1\n00:00:01,000 --> 00:00:02,000\n\n2\n00:00:02,000 --> 00:00:03,000\nText",
            "1\n00:00:01,000 --> 00:00:02,000\nGood\n\n[Script Info]\nJunk",
            "1\n00:00:01,000 --> 00:00:02,000\n[Events]",
        ] {
            assert!(
                store(data.as_bytes(), data.len(), "SubDL".into(), "en".into()).is_err(),
                "{data}"
            );
        }
        let bytes = vec![b'x'; LIMIT + 1];
        assert!(store(&bytes, bytes.len(), "SubDL".into(), "en".into()).is_err());
    }

    #[test]
    fn api_key_is_never_interpreted_as_a_header_or_url() {
        assert!(valid_key("test-key_123"));
        for key in ["", "key with spaces", "key\r\nInjected:1", "clé"] {
            assert!(!valid_key(key));
        }
        assert!(!valid_key(&"x".repeat(513)));
    }

    #[test]
    fn http_failures_remain_specific() {
        for (code, expected) in [
            (401, "SubDL denied access"),
            (403, "SubDL denied access"),
            (429, "SubDL limit reached"),
            (404, "SubDL result no longer available"),
            (302, "SubDL redirected the request · Refused"),
            (502, "SubDL unavailable"),
            (400, "SubDL rejected the request"),
        ] {
            assert_eq!(network_error(&ureq::Error::StatusCode(code)), expected);
        }
        assert_eq!(
            network_error(&ureq::Error::Io(std::io::Error::from(
                std::io::ErrorKind::TimedOut
            ))),
            "SubDL timed out"
        );
    }
}
