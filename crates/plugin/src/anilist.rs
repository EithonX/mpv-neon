use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    time::{Duration, Instant, SystemTime},
};

use crate::mpv_abi::MpvHandle;

const API: &str = "https://graphql.anilist.co";
const QUERY: &str = "query ($title: String!) { Page(page: 1, perPage: 15) { pageInfo { hasNextPage } media(search: $title, type: ANIME, isAdult: false, sort: SEARCH_MATCH) { id idMal title { romaji english native } format seasonYear startDate { year } episodes } } }";
const MAX_BODY: u64 = 128 * 1024;
const MAX_TITLE: usize = 240;
const PAGE_SIZE: usize = 15;
const INVALID: &str = "AniList returned invalid data";

#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub id: u32,
    pub mal_id: Option<u32>,
    pub title: String,
    pub romaji: Option<String>,
    pub native: Option<String>,
    pub format: Option<String>,
    pub year: Option<u32>,
    pub episodes: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct SearchResult {
    pub candidates: Vec<Candidate>,
    pub more: bool,
}

#[derive(Debug)]
pub struct Failure {
    pub status: &'static str,
    pub retry_after: Option<Duration>,
}

impl Failure {
    pub fn new(status: &'static str) -> Self {
        Self {
            status,
            retry_after: None,
        }
    }

    fn rate_limited(retry_after: Option<Duration>) -> Self {
        let retry_after = retry_after.unwrap_or(Duration::from_secs(60));
        Self {
            status: if retry_after == Duration::MAX {
                "AniList retry time unavailable"
            } else {
                "AniList rate limited; try again later"
            },
            retry_after: Some(retry_after),
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<GraphError>,
}

#[derive(Deserialize)]
struct GraphError {
    status: Option<u16>,
}

#[derive(Deserialize)]
struct Data {
    #[serde(rename = "Page")]
    page: Page,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page_info: PageInfo,
    media: Vec<Media>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Media {
    id: u32,
    id_mal: Option<u32>,
    title: Titles,
    format: Option<String>,
    season_year: Option<u32>,
    start_date: Option<Date>,
    episodes: Option<u32>,
}

#[derive(Deserialize)]
struct Date {
    year: Option<u32>,
}

#[derive(Deserialize)]
struct Titles {
    romaji: Option<String>,
    english: Option<String>,
    native: Option<String>,
}

fn clean_title(title: &str) -> Option<String> {
    let title = title.trim();
    (!title.is_empty()
        && title.chars().count() <= MAX_TITLE
        && !title.chars().any(neon_core::title::unsafe_display_char))
    .then(|| title.to_owned())
}

pub fn query_title(input: &str) -> Option<String> {
    clean_title(input)
}

fn parse(body: &str) -> Result<SearchResult, Failure> {
    let envelope: Envelope = serde_json::from_str(body).map_err(|_| Failure::new(INVALID))?;
    if !envelope.errors.is_empty() {
        return Err(if envelope.errors.iter().any(|e| e.status == Some(429)) {
            Failure::rate_limited(None)
        } else {
            Failure::new("AniList request failed")
        });
    }
    let page = envelope.data.ok_or_else(|| Failure::new(INVALID))?.page;
    if page.media.len() > PAGE_SIZE {
        return Err(Failure::new(INVALID));
    }
    let mut ids = HashSet::new();
    let mut mal_counts = HashMap::new();
    let mut candidates = Vec::new();
    for media in page.media {
        if media.id == 0 || !ids.insert(media.id) || media.episodes.is_some_and(|n| n == 0) {
            return Err(Failure::new(INVALID));
        }
        let english = media.title.english.as_deref().and_then(clean_title);
        let romaji = media.title.romaji.as_deref().and_then(clean_title);
        let native = media.title.native.as_deref().and_then(clean_title);
        let Some(title) = english
            .or_else(|| romaji.clone())
            .or_else(|| native.clone())
        else {
            return Err(Failure::new(INVALID));
        };
        let mal_id = media.id_mal.filter(|id| (1..=99_999_999).contains(id));
        if let Some(id) = mal_id {
            *mal_counts.entry(id).or_insert(0u32) += 1;
        }
        let format = media.format.filter(|f| {
            matches!(
                f.as_str(),
                "TV" | "TV_SHORT" | "MOVIE" | "SPECIAL" | "OVA" | "ONA" | "MUSIC"
            )
        });
        candidates.push(Candidate {
            id: media.id,
            mal_id,
            romaji: romaji.filter(|value| *value != title),
            native: native.filter(|value| *value != title),
            title,
            format,
            year: media
                .season_year
                .or_else(|| media.start_date.and_then(|d| d.year))
                .filter(|year| (1900..=2200).contains(year)),
            episodes: media.episodes,
        });
    }
    for candidate in &mut candidates {
        if candidate.mal_id.is_some_and(|id| mal_counts[&id] > 1) {
            candidate.mal_id = None;
        }
    }
    Ok(SearchResult {
        candidates,
        more: page.page_info.has_next_page,
    })
}

pub fn search(agent: &ureq::Agent, title: &str) -> Result<SearchResult, Failure> {
    search_at(agent, API, title)
}

fn search_at(agent: &ureq::Agent, url: &str, title: &str) -> Result<SearchResult, Failure> {
    let title = query_title(title).ok_or_else(|| Failure::new("Enter an anime title"))?;
    let payload = serde_json::json!({"query":QUERY,"variables":{"title":title}}).to_string();
    let mut response = agent
        .post(url)
        .header("User-Agent", "mpv-neon/0.1")
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .send(payload.as_str())
        .map_err(|_| Failure::new("AniList unavailable"))?;
    let mut retry_headers = response.headers().get_all("retry-after").iter();
    let retry = retry_headers.next().map(|value| {
        if retry_headers.next().is_some() {
            return Duration::MAX;
        }
        value
            .to_str()
            .ok()
            .and_then(|v| crate::http_retry::seconds(v, SystemTime::now()))
            .map_or(Duration::MAX, Duration::from_secs)
    });
    match response.status().as_u16() {
        200 => {}
        429 => return Err(Failure::rate_limited(retry)),
        403 => return Err(Failure::new("AniList access denied")),
        _ => return Err(Failure::new("AniList unavailable")),
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::new(INVALID))?;
    if bytes.len() as u64 > MAX_BODY {
        return Err(Failure::new(INVALID));
    }
    parse(std::str::from_utf8(&bytes).map_err(|_| Failure::new(INVALID))?).map_err(|mut error| {
        if error.retry_after.is_some() && retry.is_some() {
            error.retry_after = retry;
        }
        error
    })
}

#[derive(Default)]
pub struct Session {
    pending: Option<(u64, u64, Instant)>,
    generation: u64,
    request: u64,
    result: Option<SearchResult>,
    status: Option<&'static str>,
    retry_until: Option<Instant>,
    retry_blocked: bool,
    next_allowed: Option<Instant>,
}

impl Session {
    pub fn clear(&mut self, mpv: &MpvHandle) {
        self.pending = None;
        self.result = None;
        self.status = None;
        let _ = mpv.set_property_string("user-data/neon/anilist", "");
        let _ = mpv.set_property_string("user-data/neon/anilist-title-hint", "");
    }

    pub fn begin(&mut self, mpv: &MpvHandle, generation: u64, request: u64) -> bool {
        if self.pending.is_some() {
            mpv.show_text("AniList search already running", 1500);
            return false;
        }
        let now = Instant::now();
        if self.next_allowed.is_some_and(|until| now < until) {
            mpv.show_text("Wait before searching AniList again", 1500);
            return false;
        }
        self.generation = generation;
        self.request = request;
        self.result = None;
        if self.retry_blocked || self.retry_until.is_some_and(|until| now < until) {
            self.status = Some(if self.retry_blocked {
                "AniList retry time unavailable"
            } else {
                "AniList rate limited; try again later"
            });
            self.publish(mpv);
            return false;
        }
        self.next_allowed = now.checked_add(Duration::from_secs(2));
        self.pending = Some((generation, request, now));
        self.status = Some("Searching AniList");
        self.publish(mpv);
        true
    }

    pub fn finish(
        &mut self,
        mpv: &MpvHandle,
        generation: u64,
        request: u64,
        result: Result<SearchResult, Failure>,
    ) {
        if !self
            .pending
            .is_some_and(|(g, r, _)| g == generation && r == request)
        {
            return;
        }
        self.pending = None;
        match result {
            Ok(result) => {
                self.status = Some(if result.candidates.is_empty() {
                    "No AniList titles found"
                } else {
                    "Choose the matching season or entry"
                });
                self.result = Some(result);
            }
            Err(error) => {
                if let Some(delay) = error.retry_after {
                    self.retry_until = Instant::now().checked_add(delay);
                    self.retry_blocked = self.retry_until.is_none();
                }
                self.status = Some(if self.retry_blocked {
                    "AniList retry time unavailable"
                } else {
                    error.status
                });
                self.result = None;
            }
        }
        self.publish(mpv);
    }

    pub fn timed_out(&self) -> bool {
        self.pending
            .is_some_and(|(_, _, start)| start.elapsed() >= Duration::from_secs(10))
    }

    pub fn timeout(&mut self, mpv: &MpvHandle) {
        self.pending = None;
        self.status = Some("AniList search timed out");
        self.result = None;
        self.publish(mpv);
    }

    pub fn choose(
        &self,
        generation: u64,
        request: u64,
        id: u32,
        episode: u32,
    ) -> Result<u64, &'static str> {
        if self.generation != generation || self.request != request || self.pending.is_some() {
            return Err("AniList results changed");
        }
        let candidate = self
            .result
            .as_ref()
            .and_then(|r| r.candidates.iter().find(|c| c.id == id))
            .ok_or("AniList results changed")?;
        let id = candidate
            .mal_id
            .ok_or("AniList entry has no verified MAL ID")?;
        if !(1..=4999).contains(&episode) || candidate.episodes.is_some_and(|count| episode > count)
        {
            return Err("Episode not in selected AniList entry");
        }
        Ok(u64::from(id))
    }

    fn publish(&self, mpv: &MpvHandle) {
        let payload = serde_json::json!({
            "generation": self.generation, "request": self.request, "status": self.status,
            "candidates": self.result.as_ref().map_or(&[][..], |r| r.candidates.as_slice()),
            "more": self.result.as_ref().is_some_and(|r| r.more)
        });
        let _ = mpv.set_property_string("user-data/neon/anilist", &payload.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpv_abi::test_support::MockMpv;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    const FIXTURE: &str = include_str!("../tests/fixtures/anilist/search.json");

    fn mock_server(
        status: &str,
        extra: &str,
        body: &str,
    ) -> (String, thread::JoinHandle<serde_json::Value>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
            body.len()
        );
        let handle = thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST / HTTP/1.1"));
            let mut len = None;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut bytes = vec![0; len.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            socket.write_all(response.as_bytes()).unwrap();
            serde_json::from_slice(&bytes).unwrap()
        });
        (url, handle)
    }

    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(3)))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .new_agent()
    }

    #[test]
    fn graph_transport_uses_only_confirmed_title_and_preserves_ambiguous_entries() {
        let (url, server) = mock_server("200 OK", "", FIXTURE);
        let result = search_at(&agent(), &url, "Fixture \"Story\"").unwrap();
        let request = server.join().unwrap();
        assert_eq!(
            request["variables"],
            serde_json::json!({"title":"Fixture \"Story\""})
        );
        assert!(request["query"].as_str().unwrap().contains("type: ANIME"));
        assert_eq!(result.candidates.len(), 4);
        assert_eq!(result.candidates[0].title, result.candidates[1].title);
        assert_eq!(
            result.candidates[1].romaji.as_deref(),
            Some("Fixture Story 2nd Season")
        );
        assert_eq!(result.candidates[1].mal_id, Some(502));
        assert_eq!(result.candidates[2].mal_id, None);
        assert_eq!(result.candidates[2].year, Some(2024));
        assert_eq!(result.candidates[2].episodes, None);
        assert!(result.more);
    }

    #[test]
    fn errors_and_no_match_are_not_success_or_fallback() {
        let (url, server) = mock_server(
            "429 Too Many Requests",
            "Retry-After: 27\r\n",
            r#"{"errors":[{"status":429}]}"#,
        );
        let failure = search_at(&agent(), &url, "Fixture").unwrap_err();
        server.join().unwrap();
        assert_eq!(failure.retry_after, Some(Duration::from_secs(27)));
        let (url, server) =
            mock_server("429 Too Many Requests", "Retry-After: not-a-date\r\n", "{}");
        let invalid = search_at(&agent(), &url, "Fixture").unwrap_err();
        server.join().unwrap();
        assert_eq!(invalid.retry_after, Some(Duration::MAX));
        assert_eq!(invalid.status, "AniList retry time unavailable");
        let date = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(30));
        let (url, server) = mock_server(
            "429 Too Many Requests",
            &format!("Retry-After: {date}\r\n"),
            "{}",
        );
        let dated = search_at(&agent(), &url, "Fixture").unwrap_err();
        server.join().unwrap();
        assert!((29..=30).contains(&dated.retry_after.unwrap().as_secs()));
        let (url, server) = mock_server(
            "200 OK",
            "",
            r#"{"data":{"Page":{"pageInfo":{"hasNextPage":false},"media":[]}}}"#,
        );
        assert!(
            search_at(&agent(), &url, "Fixture")
                .unwrap()
                .candidates
                .is_empty()
        );
        server.join().unwrap();
        assert_eq!(parse(r#"{"data":{"Page":{"pageInfo":{"hasNextPage":false},"media":[]}},"errors":[{"status":403}]}"#).unwrap_err().status,"AniList request failed");
        let duplicate = FIXTURE.replace("\"idMal\": 502", "\"idMal\": 501");
        let result = parse(&duplicate).unwrap();
        assert_eq!(result.candidates[0].mal_id, None);
        assert_eq!(result.candidates[1].mal_id, None);
        assert_eq!(parse("not JSON").unwrap_err().status, INVALID);
        assert_eq!(query_title("bad\nquery"), None);
    }

    #[test]
    fn selection_requires_current_native_result_and_entry_relative_episode() {
        let mock = MockMpv::new(&[]);
        let mut session = Session::default();
        assert!(session.begin(mock.handle(), 7, 8));
        assert!(session.choose(7, 8, 102, 3).is_err());
        assert!(!session.begin(mock.handle(), 7, 9));
        session.finish(mock.handle(), 6, 8, Ok(parse(FIXTURE).unwrap()));
        assert!(session.choose(7, 8, 102, 3).is_err());
        session.finish(mock.handle(), 7, 8, Ok(parse(FIXTURE).unwrap()));
        assert_eq!(session.choose(7, 8, 102, 17), Ok(502));
        assert!(session.choose(7, 8, 101, 17).is_err());
        assert!(session.choose(7, 8, 103, 1).is_err());
        assert!(session.choose(7, 8, 502, 3).is_err());
        assert!(session.choose(7, 9, 102, 3).is_err());
        session.clear(mock.handle());
        assert!(session.choose(7, 8, 102, 3).is_err());
        session.next_allowed = None;
        assert!(session.begin(mock.handle(), 8, 9));
        session.finish(
            mock.handle(),
            8,
            9,
            Err(Failure::rate_limited(Some(Duration::from_secs(90)))),
        );
        session.clear(mock.handle());
        session.next_allowed = None;
        assert!(!session.begin(mock.handle(), 9, 10));
    }
}
