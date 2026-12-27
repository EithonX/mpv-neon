use super::{Action, Answer, Choice, File, Result, SubTrack, clean, provider, role};
use crate::worker::percent_encode_query;
use neon_core::subs::scorer::LangTag;
use serde_json::Value;
use std::collections::HashSet;

const GEST: &str = "https://api.gestdown.info";
const META: &str = "https://v3-cinemeta.strem.io";
const ADDON: &str = "https://opensubtitles-v3.strem.io";
const BAD: &str = "Invalid subtitle response";
const EMPTY: &str = "No matches · Check the title, episode or language";

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Source {
    Gest,
    Stremio,
}
impl Source {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Gest => "Gestdown",
            Self::Stremio => "Stremio · OpenSubtitles",
        }
    }
}
#[derive(Clone)]
pub(crate) struct Search {
    source: Source,
    title: String,
    lang: String,
    context: super::MatchContext,
    episode: Option<(u32, u32)>,
}
#[derive(Clone)]
pub(crate) enum Task {
    Titles(Search),
    Tracks(Search, String),
    Fetch {
        source: Source,
        url: String,
        title: String,
        lang: String,
    },
}
fn gest_language(code: &str) -> Result<&'static str> {
    match code {
        "en" => Ok("English"),
        "es" => Ok("Spanish"),
        "fr" => Ok("French"),
        "it" => Ok("Italian"),
        "de" => Ok("German"),
        "pt" => Ok("Portuguese"),
        "nl" => Ok("Dutch"),
        "tr" => Ok("Turkish"),
        "pl" => Ok("Polish"),
        "ro" => Ok("Romanian"),
        "ru" => Ok("Russian"),
        "el" => Ok("Greek"),
        "ar" => Ok("Arabic"),
        "hu" => Ok("Hungarian"),
        "sv" => Ok("Swedish"),
        "fi" => Ok("Finnish"),
        "da" => Ok("Danish"),
        "he" => Ok("Hebrew"),
        "bg" => Ok("Bulgarian"),
        "hr" => Ok("Croatian"),
        _ => Err("Language unavailable on Gestdown · Try Stremio"),
    }
}
fn imdb(id: &str) -> bool {
    id.strip_prefix("tt")
        .is_some_and(|s| (7..=10).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
}
fn gest_id(id: &str) -> bool {
    id.len() == 22
        && id
            .bytes()
            .try_fold(0_u128, |value, byte| {
                let digit = match byte {
                    b'0'..=b'9' => byte - b'0',
                    b'A'..=b'Z' => byte - b'A' + 10,
                    b'a'..=b'z' => byte - b'a' + 36,
                    _ => return None,
                };
                value.checked_mul(62)?.checked_add(u128::from(digit))
            })
            .is_some()
}

fn gest_subtitle_id(id: &str, episode: u32) -> bool {
    if gest_id(id) {
        return true;
    }
    let Some((pack, file)) = id.strip_prefix("sp_").and_then(|id| id.split_once('_')) else {
        return false;
    };
    gest_id(pack)
        && (file
            .strip_prefix("ep_")
            .is_some_and(|number| number == episode.to_string())
            || file.strip_prefix("entry_").is_some_and(gest_id))
}
impl Search {
    fn kind(&self) -> &'static str {
        if self.episode.is_some() {
            "series"
        } else {
            "movie"
        }
    }
    fn titles_url(&self) -> String {
        let title = percent_encode_query(&self.title);
        match self.source {
            Source::Gest => format!("{GEST}/shows/search/{title}"),
            Source::Stremio => format!("{META}/catalog/{}/top/search={title}.json", self.kind()),
        }
    }
    fn tracks_url(&self, id: &str) -> Result<String> {
        match self.source {
            Source::Gest if gest_id(id) => {
                let (s, e) = self.episode.ok_or(BAD)?;
                let language = gest_language(&self.lang)?;
                Ok(format!("{GEST}/subtitles/get/{id}/{s}/{e}/{language}"))
            }
            Source::Stremio if imdb(id) => {
                let suffix = self
                    .episode
                    .map_or_else(String::new, |(s, e)| format!(":{s}:{e}"));
                Ok(format!(
                    "{ADDON}/subtitles/{}/{id}{suffix}.json",
                    self.kind()
                ))
            }
            _ => Err(BAD),
        }
    }
    fn titles(&self, data: &Value) -> Result<Answer> {
        let gest = self.source == Source::Gest;
        let rows = data[if gest { "shows" } else { "metas" }]
            .as_array()
            .ok_or(BAD)?;
        let mut seen = HashSet::new();
        let mut choices = vec![];
        for r in rows.iter().take(40) {
            let Some(id) = r["id"].as_str() else { continue };
            let Some(raw_name) = r["name"]
                .as_str()
                .filter(|name| super::same_title(name, name))
            else {
                continue;
            };
            let name = clean(raw_name);
            if name.is_empty() || !seen.insert(id) {
                continue;
            }
            let detail = if gest {
                if !gest_id(id)
                    || self.episode.is_some_and(|(s, _)| {
                        r["seasons"].as_array().is_some_and(|seasons| {
                            !seasons.is_empty() && !seasons.iter().any(|n| *n == s)
                        })
                    })
                {
                    continue;
                }
                r["tvDbId"]
                    .as_u64()
                    .map_or_else(|| id.to_owned(), |n| format!("TVDB {n}"))
            } else {
                if !imdb(id) || r["type"] != self.kind() {
                    continue;
                }
                let year = clean(r["releaseInfo"].as_str().unwrap_or_default());
                if year.is_empty() {
                    id.to_owned()
                } else {
                    format!("{year} · {id}")
                }
            };
            let label = format!("{name} · {detail}");
            let mut choice = self.clone();
            choice.title = raw_name.to_owned();
            choices.push(Choice {
                label,
                action: Action::Public(Box::new(Task::Tracks(choice, id.to_owned()))),
                display: None,
            });
        }
        if choices.is_empty() {
            return Err(EMPTY);
        }
        Ok(Answer::Choices(choices))
    }
    fn tracks(&self, data: &Value) -> Result<Answer> {
        let gest = self.source == Source::Gest;
        if gest {
            let Some((season, episode)) = self.episode else {
                return Err(BAD);
            };
            if data["episode"]["season"].as_u64() != Some(u64::from(season))
                || data["episode"]["number"].as_u64() != Some(u64::from(episode))
            {
                return Err("Source returned missing or different episode metadata");
            }
            if !data["episode"]["show"]
                .as_str()
                .is_some_and(|show| super::same_title(&self.title, show))
            {
                return Err("Source returned missing or different title metadata");
            }
        }
        let rows = data[if gest {
            "matchingSubtitles"
        } else {
            "subtitles"
        }]
        .as_array()
        .ok_or(BAD)?;
        let mut seen = HashSet::new();
        let mut choices = vec![];

        for r in rows.iter().take(1500) {
            let field = |k: &str| r[k].as_str().unwrap_or_default();
            let (url, desc, filename, hearing, evidence) = if gest {
                let id = field("subtitleId");
                if !self
                    .episode
                    .is_some_and(|(_, episode)| gest_subtitle_id(id, episode))
                    || r["completed"] != true
                    || !field("language").eq_ignore_ascii_case(gest_language(&self.lang)?)
                {
                    continue;
                }
                (
                    format!("{GEST}/subtitles/download/{id}"),
                    field("version"),
                    "",
                    r["hearingImpaired"] == true,
                    Some(super::EpisodeEvidence::MetadataMatch),
                )
            } else {
                let lang = LangTag::parse(field("lang"));
                let Some(evidence) =
                    super::episode_metadata(self.episode, &r["season"], &r["episode"])
                else {
                    continue;
                };
                if lang.is_none_or(|l| l.base != self.lang) {
                    continue;
                }
                let url = field("url");
                if !stremio_file(url) {
                    continue;
                }
                let filename = field("subtitleFileName");
                let name = field("movieReleaseName");
                (
                    url.to_owned(),
                    if name.is_empty() { filename } else { name },
                    filename,
                    r["hearingImpaired"] == true,
                    evidence,
                )
            };
            if !super::episode_hint_compatible(self.episode, desc)
                || !super::episode_hint_compatible(self.episode, filename)
            {
                continue;
            }
            if !seen.insert(url.clone()) {
                continue;
            }
            let description = clean(desc);
            let name = if description.is_empty() || description.contains("://") {
                "Release unknown"
            } else {
                &description
            };
            let hint = role_hint(filename, if gest { name } else { "" });
            let track = SubTrack {
                title: hint,
                hearing_impaired: hearing,
                forced: r["foreignPartsOnly"] == true,
                ..Default::default()
            };
            let kind = if track.hearing_impaired && track.forced {
                "Type unknown"
            } else {
                role(&track)
            };
            let rate = r["fpsMilli"]
                .as_u64()
                .filter(|v| (10000..=120000).contains(v))
                .and_then(|v| u32::try_from(v).ok());
            let fps = rate.map_or_else(String::new, |v| {
                format!(" · {}.{:03} fps", v / 1000, v % 1000)
            });
            let warning = if evidence == Some(super::EpisodeEvidence::Unverified) {
                " · Episode unverified"
            } else {
                ""
            };
            let label = format!(
                "{} · {kind} · {name}{fps}{warning}",
                self.lang.to_uppercase()
            );
            let title = format!("{} · {kind} · {name}{warning}", self.source.name());
            let task = Task::Fetch {
                source: self.source,
                url,
                title,
                lang: self.lang.clone(),
            };
            choices.push((
                (
                    evidence != Some(super::EpisodeEvidence::Unverified),
                    self.context
                        .rank(&self.lang, kind, name, rate.map(|v| f64::from(v) / 1000.)),
                ),
                Choice {
                    label,
                    action: Action::Public(Box::new(task)),
                    display: Some(super::ChoiceDisplay {
                        release: name.to_owned(),
                        role: kind,
                        fps: rate.map(|v| f64::from(v) / 1000.),
                        episode: evidence,
                        title_unverified: false,
                    }),
                },
            ));
        }
        choices.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        if choices.is_empty() {
            return Err(EMPTY);
        }
        Ok(Answer::Choices(
            choices.into_iter().take(40).map(|(_, c)| c).collect(),
        ))
    }
}
pub(super) fn role_hint(file: &str, version: &str) -> String {
    let stem = file.rsplit_once('.').map_or("", |(s, _)| s);
    let mut words = Vec::new();
    let suffix = stem.split_once(['.', '_', '-']).map_or("", |(_, s)| s);
    for raw in [suffix, version] {
        let lower = raw.to_ascii_lowercase();
        let parts: Vec<_> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        let mut tags = Vec::new();
        for &part in parts.iter().rev().take(8) {
            match part {
                "sdh" | "cc" | "forced" | "dubtitles" | "dubtitle" | "signs" | "full" | "songs"
                | "dialogue" | "commentary" => tags.push(part.to_owned()),
                "english" | "eng" | "en" | "and" | "srt" | "ass" | "vtt" | "sub" | "subs"
                | "subtitles" | "hi" => {}
                "closed" if tags.last().is_some_and(|s| s == "captions") => {
                    tags.pop();
                    tags.push("cc".into());
                }
                "captions" => tags.push(part.to_owned()),
                _ => break,
            }
        }
        if tags.iter().any(|t| t == "signs") && tags.iter().any(|t| t == "songs") {
            tags.retain(|t| t != "songs");
        }
        words.extend(tags.into_iter().rev().filter(|word| word != "captions"));
    }
    words.join(" ")
}
fn stremio_file(url: &str) -> bool {
    let Some(raw) = url.strip_prefix("https://") else {
        return false;
    };
    let Some((host, path)) = raw.split_once('/') else {
        return false;
    };
    let Some(n) = host
        .strip_prefix("subs")
        .and_then(|s| s.strip_suffix(".strem.io"))
    else {
        return false;
    };
    let Some((locale, path)) = path.split_once('/') else {
        return false;
    };
    let language = |code: &str| code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase());
    let locale_ok = language(locale)
        || locale
            .split_once('-')
            .is_some_and(|(lang, region)| language(lang) && language(region));
    n.len() <= 2
        && n.bytes().all(|b| b.is_ascii_digit())
        && locale_ok
        && path
            .strip_prefix("download/subencoding-stremio-utf8/src-api/file/")
            .is_some_and(|id| {
                !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
            })
}
pub(super) fn start(source: Source, text: &str, context: super::MatchContext) -> Result<Task> {
    let query = provider::query(text)?;
    if query.episode.is_none() && super::has_episode_marker(&query.title) {
        return Err("Ambiguous episode · Enter one title and episode");
    }
    if query.episode.is_some() && query.season.is_none() {
        return Err("Specify the season · Title S01E03 | en");
    }
    let episode = query.season.zip(query.episode);
    if source == Source::Gest {
        if episode.is_none() {
            return Err("Gestdown needs an episode · Title S01E03 | en");
        }
        gest_language(&query.lang)?;
    }
    let title = query.title;
    if matches!(title.as_str(), "." | "..") {
        return Err(EMPTY);
    }
    let search = Search {
        source,
        title,
        lang: query.lang,
        context,
        episode,
    };
    if source == Source::Stremio && imdb(&search.title) {
        let id = search.title.clone();
        return Ok(Task::Tracks(search, id));
    }
    Ok(Task::Titles(search))
}
fn request_error(error: &ureq::Error) -> &'static str {
    match error {
        ureq::Error::StatusCode(401 | 403) => "Source denied access",
        ureq::Error::StatusCode(404) => "Source resource not found",
        ureq::Error::StatusCode(423) => "Source preparing subtitles · Try again later",
        ureq::Error::StatusCode(429) => "Rate limited · Try another source",
        ureq::Error::Timeout(_) => "Subtitle source timed out",
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "Subtitle source secure connection failed",
        ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => {
            "Subtitle source redirected the request · Refused"
        }
        _ => "Source unavailable · Try another source",
    }
}

fn fetch(agent: &ureq::Agent, url: &str) -> Result<String> {
    let response = agent
        .get(url)
        .header("User-Agent", provider::AGENT)
        .call()
        .map_err(|e| request_error(&e))?;
    provider::body(response)
}
pub(super) fn run(task: Task, agent: &ureq::Agent) -> Result<Answer> {
    match task {
        Task::Titles(q) => {
            q.titles(&serde_json::from_str(&fetch(agent, &q.titles_url())?).map_err(|_| BAD)?)
        }
        Task::Tracks(q, id) => {
            q.tracks(&serde_json::from_str(&fetch(agent, &q.tracks_url(&id)?)?).map_err(|_| BAD)?)
        }
        Task::Fetch {
            source,
            url,
            title,
            lang,
        } => {
            let mut file: File = provider::store(&fetch(agent, &url)?, title, lang)?;
            file.source = source.name();
            Ok(Answer::Subtitle(file))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn query(source: Source, text: &str) -> Search {
        let Task::Titles(q) = start(
            source,
            text,
            super::super::MatchContext {
                release: "breaking.bad.s01e01.dvdrip.orpheus".into(),
                ..Default::default()
            },
        )
        .unwrap() else {
            panic!()
        };
        q
    }
    #[test]
    fn provider_failures_are_not_empty_results() {
        for (code, expected) in [
            (401, "Source denied access"),
            (404, "Source resource not found"),
            (423, "Source preparing subtitles · Try again later"),
            (429, "Rate limited · Try another source"),
            (503, "Source unavailable · Try another source"),
        ] {
            assert_eq!(request_error(&ureq::Error::StatusCode(code)), expected);
            assert_ne!(expected, EMPTY);
        }
    }

    fn rows(answer: Answer) -> Vec<Choice> {
        let Answer::Choices(rows) = answer else {
            panic!()
        };
        rows
    }
    #[test]
    #[ignore = "contacts Gestdown"]
    fn live_public_lists_gestdown() {
        live_listing(Source::Gest, "Breaking Bad S01E01 | en");
    }
    #[test]
    #[ignore = "contacts Cinemeta and the Stremio subtitle add-on"]
    fn live_public_lists_series() {
        live_listing(Source::Stremio, "Frieren S01E01 | en");
    }
    #[test]
    #[ignore = "contacts Cinemeta and the Stremio subtitle add-on"]
    fn live_public_lists_film() {
        live_listing(Source::Stremio, "Interstellar | en");
    }
    fn live_listing(source: Source, term: &str) {
        let query = start(source, term, Default::default()).unwrap();
        let mut shows = rows(run(query, &provider::agent().unwrap()).expect("title list"));
        let Action::Public(task) = shows.remove(0).action else {
            panic!()
        };
        let tracks = rows(run(*task, &provider::agent().unwrap()).expect("subtitle list"));
        assert!(!tracks.is_empty());
        eprintln!("{} · {term} · {} tracks", source.name(), tracks.len());
    }

    #[test]
    fn suffixes_distinguish_accessibility_from_release_titles() {
        for (file, expected) in [
            ("Show.S01E02.en.[Signs & Songs].ass", "signs"),
            ("Show - English (Dubtitles) [CC].srt", "dubtitles cc"),
            ("Film.1080p.WEB-DL.en.Closed-Captions.vtt", "cc"),
            ("Film.en.SDH.srt", "sdh"),
            ("Film.en.commentary.srt", "commentary"),
            ("Signs.2002.1080p.en.srt", ""),
            ("A.Full.House.S01E02.en.srt", ""),
            ("Show.Dub.1080p.srt", ""),
        ] {
            assert_eq!(role_hint(file, ""), expected, "{file}");
        }
    }

    #[test]
    fn direct_id_preserves_season_and_language() {
        let Task::Tracks(q, id) = start(
            Source::Stremio,
            "tt22248376 S01E01 | nl",
            Default::default(),
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            q.tracks_url(&id).unwrap(),
            "https://opensubtitles-v3.strem.io/subtitles/series/tt22248376:1:1.json"
        );
        assert_eq!(LangTag::parse("nld").unwrap().base, q.lang);
        let data = json!({"subtitles":[{"lang":"nld","url":"https://subs5.strem.io/nl/download/subencoding-stremio-utf8/src-api/file/1","season":1,"episode":1}]});
        assert_eq!(rows(q.tracks(&data).unwrap()).len(), 1);
    }

    #[test]
    fn gestdown_requires_episode_and_exact_selected_show() {
        let q = query(Source::Gest, "Breaking Bad S01E01 | en");
        assert_eq!(
            q.titles_url(),
            "https://api.gestdown.info/shows/search/Breaking%20Bad"
        );
        assert_eq!(
            q.tracks_url("1WLU6zJky4nlJQa5oojv5R").unwrap(),
            "https://api.gestdown.info/subtitles/get/1WLU6zJky4nlJQa5oojv5R/1/1/English"
        );
        assert!(q.tracks_url("../other").is_err());
        assert!(start(Source::Gest, "Film | en", Default::default()).is_err());
        let results=q.tracks(&json!({"episode":{"season":1,"number":1,"title":"Pilot","show":"Breaking Bad"},"matchingSubtitles":[
            {"subtitleId":"3Df15bUM1njyzL2GHv0PaX","completed":true,"language":"English","version":"WEB","downloadUri":"https://untrusted.invalid/"},
            {"subtitleId":"5pkWMgtuHKfnWq8LTFbTpI","completed":true,"language":"English","version":"DVDRip ORPHEUS","hearingImpaired":true},
            {"subtitleId":"aaaaaaaaaaaaaaaaaaaaaa","completed":false,"language":"English"},
            {"subtitleId":"bbbbbbbbbbbbbbbbbbbbbb","completed":true,"language":"French"}
        ]})).unwrap();
        let r = rows(results);
        assert_eq!(r.len(), 2);
        assert!(r[0].label.contains("CC / SDH") && !r[0].label.contains("Dub"));
        let Action::Public(t) = &r[1].action else {
            panic!()
        };
        assert!(
            matches!(t.as_ref(),Task::Fetch{url,..} if url=="https://api.gestdown.info/subtitles/download/3Df15bUM1njyzL2GHv0PaX")
        );
    }
    #[test]
    fn gestdown_lists_only_single_episode_pack_results() {
        let q = query(Source::Gest, "Example Series S02E03 | en");
        let pack = "0000000000000000000006";
        let entry = "0000000000000000000007";
        let valid = [
            format!("sp_{pack}_ep_3"),
            format!("sp_{pack}_entry_{entry}"),
        ];
        let bad = [
            format!("sp_{pack}"),
            format!("sp_{pack}_ep_4"),
            format!("sp_{pack}_ep_03"),
            format!("sp_{pack}_ep_3/../4"),
            format!("sp_{pack}_entry_../../other"),
            format!("sp_{pack}_entry_{entry}?x=1"),
            format!("sp_{pack}_entry_{entry}_ep_3"),
            "sp_zzzzzzzzzzzzzzzzzzzzzz_ep_3".into(),
            format!("sp_{pack}_entry_zzzzzzzzzzzzzzzzzzzzzz"),
        ];
        let item = |id: &str| {
            json!({
                "subtitleId":id, "completed":true, "language":"English",
                "version":"WEB", "downloadUri":"https://untrusted.invalid/unsafe"
            })
        };
        let mut subtitles: Vec<_> = valid.iter().chain(&bad).map(|id| item(id)).collect();
        let mut wrong_language = item("sp_0000000000000000000008_ep_3");
        wrong_language["language"] = json!("French");
        let mut incomplete = item("sp_0000000000000000000009_ep_3");
        incomplete["completed"] = json!(false);
        subtitles.extend([wrong_language, incomplete]);
        let mut data = json!({
            "episode":{"season":2,"number":3,"show":"Example Series"},
            "matchingSubtitles":subtitles
        });
        let choices = rows(q.tracks(&data).unwrap());
        let urls: HashSet<_> = choices
            .iter()
            .map(|choice| {
                let Action::Public(task) = &choice.action else {
                    panic!()
                };
                let Task::Fetch { url, .. } = task.as_ref() else {
                    panic!()
                };
                url.clone()
            })
            .collect();
        assert_eq!(choices.len(), valid.len());
        assert_eq!(
            urls,
            valid
                .iter()
                .map(|id| format!("{GEST}/subtitles/download/{id}"))
                .collect()
        );
        data["episode"]["number"] = json!(4);
        assert!(q.tracks(&data).is_err());
        data["episode"]["number"] = json!(3);
        data["episode"]["show"] = json!("Different Series");
        assert!(q.tracks(&data).is_err());
    }

    #[test]
    fn movie_series_and_unsafe_urls() {
        let q = query(Source::Stremio, "Interstellar | en");
        assert_eq!(
            q.tracks_url("tt0816692").unwrap(),
            "https://opensubtitles-v3.strem.io/subtitles/movie/tt0816692.json"
        );
        let q = query(Source::Stremio, "Frieren S01E01 | en");
        assert_eq!(
            q.tracks_url("tt22248376").unwrap(),
            "https://opensubtitles-v3.strem.io/subtitles/series/tt22248376:1:1.json"
        );
        for bad in [
            "http://subs5.strem.io/download",
            "https://subs5.strem.io.evil/en/download/subencoding-stremio-utf8/src-api/file/1",
            "https://127.0.0.1/file",
            "https://subs5.strem.io/en/download/subencoding-stremio-utf8/src-api/file/../token",
        ] {
            assert!(!stremio_file(bad));
        }
        let mut item = json!({"lang":"eng","url":"https://subs5.strem.io/en/download/subencoding-stremio-utf8/src-api/file/1958299561","season":1,"episode":1,"subtitleFileName":"Frieren.S01E01.Dubtitles.en.srt","movieReleaseName":"Frieren","fpsMilli":23976});
        let r = rows(q.tracks(&json!({"subtitles":[item,item]})).unwrap());
        assert_eq!(r.len(), 1);
        assert!(r[0].label.contains("Dub captions") && r[0].label.contains("23.976"));
        item["episode"] = json!(2);
        assert!(q.tracks(&json!({"subtitles":[item]})).is_err());
    }
    #[test]
    fn replay_bundled_provider_contracts() {
        let data: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/providers/public.json"))
                .unwrap();
        for (source, term, titles, tracks, expected_id, expected_urls) in [
            (
                Source::Gest,
                "Example Series S02E03 | en",
                "gest_titles",
                "gest_tracks",
                "0000000000000000000001",
                vec!["https://api.gestdown.info/subtitles/download/0000000000000000000002"],
            ),
            (
                Source::Stremio,
                "Example Series S02E03 | en",
                "cine_series",
                "stremio_series",
                "tt0000001",
                vec![
                    "https://subs5.strem.io/en/download/subencoding-stremio-utf8/src-api/file/101",
                    "https://subs5.strem.io/en/download/subencoding-stremio-utf8/src-api/file/102",
                ],
            ),
            (
                Source::Stremio,
                "Example Movie | en",
                "cine_movie",
                "stremio_movie",
                "tt0000003",
                vec![
                    "https://subs5.strem.io/en/download/subencoding-stremio-utf8/src-api/file/201",
                ],
            ),
        ] {
            let q = query(source, term);
            let titles = rows(q.titles(&data[titles]).unwrap());
            assert_eq!(titles.len(), 1);
            let Action::Public(task) = &titles[0].action else {
                panic!("title action")
            };
            let Task::Tracks(selected, id) = task.as_ref() else {
                panic!("selected title")
            };
            assert_eq!(id, expected_id);
            assert!(selected.tracks_url(id).unwrap().contains(expected_id));
            let matches = rows(selected.tracks(&data[tracks]).unwrap());
            let urls: Vec<_> = matches
                .iter()
                .map(|choice| {
                    let Action::Public(task) = &choice.action else {
                        panic!("download action")
                    };
                    let Task::Fetch { url, .. } = task.as_ref() else {
                        panic!("fetch action")
                    };
                    url.as_str()
                })
                .collect();
            assert_eq!(urls, expected_urls);
            if source == Source::Gest {
                let mut invalid = data[tracks].clone();
                invalid["episode"]["show"] = json!("Another Series");
                assert!(selected.tracks(&invalid).is_err());
                invalid = data[tracks].clone();
                invalid["episode"].as_object_mut().unwrap().remove("show");
                assert!(selected.tracks(&invalid).is_err());
                invalid = data[tracks].clone();
                invalid["episode"]["number"] = json!(4);
                assert!(selected.tracks(&invalid).is_err());
                invalid.as_object_mut().unwrap().remove("episode");
                assert!(selected.tracks(&invalid).is_err());
            } else if selected.episode.is_some() {
                assert_eq!(
                    matches[0].display.as_ref().unwrap().episode,
                    Some(super::super::EpisodeEvidence::MetadataMatch)
                );
                assert_eq!(
                    matches[1].display.as_ref().unwrap().episode,
                    Some(super::super::EpisodeEvidence::Unverified)
                );
                assert!(matches[1].label.contains("Episode unverified"));
            } else {
                assert_eq!(matches[0].display.as_ref().unwrap().episode, None);
            }
            let file = provider::store(
                include_str!("../../tests/fixtures/providers/sample.srt"),
                "Fixture".into(),
                q.lang,
            )
            .unwrap();
            let path = file.path.clone();
            assert!(path.is_file());
            assert!(
                std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("Synthetic caption.")
            );
            drop(file);
            assert!(!path.exists());
        }
    }
}
