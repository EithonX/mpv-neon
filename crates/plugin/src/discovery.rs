use crate::{BackgroundWorker, MpvHandle, WorkerTask, publish, subs_ctrl};
use neon_core::skip::parse_anime_episode;
use neon_core::subs::scorer::{SubTrack, TrackCoverage, TrackWording, extract_track_evidence};
use neon_core::title::{clean_local_basename, title_from_url};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod provider;
mod public;
mod subdl;
type Result<T> = std::result::Result<T, &'static str>;

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !neon_core::title::unsafe_display_char(*c))
        .take(120)
        .collect()
}

fn valid_header_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 512 && key.bytes().all(|b| b.is_ascii_graphic())
}

fn title_key(name: &str) -> Option<String> {
    if name.len() > 512 || name.chars().any(neon_core::title::unsafe_display_char) {
        return None;
    }
    let key = name
        .to_lowercase()
        .split(|c: char| {
            c.is_ascii_punctuation() || c.is_whitespace() || matches!(c, '\u{2013}' | '\u{2014}')
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!key.is_empty()).then_some(key)
}

fn same_title(expected: &str, actual: &str) -> bool {
    title_key(expected).is_some_and(|key| title_key(actual).as_ref() == Some(&key))
}

fn media_name(path: &str) -> Option<String> {
    if path.contains("://") {
        title_from_url(path)
    } else {
        clean_local_basename(path)
    }
}

fn has_episode_marker(value: &str) -> bool {
    value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            let word = word.to_ascii_uppercase();
            let digit_prefix = |v: &str| v.as_bytes().first().is_some_and(u8::is_ascii_digit);
            word.strip_prefix("EP")
                .or_else(|| word.strip_prefix('E'))
                .is_some_and(digit_prefix)
                || word
                    .strip_prefix('S')
                    .and_then(|v| v.split_once('E'))
                    .is_some_and(|(season, episode)| {
                        !season.is_empty()
                            && season.bytes().all(|b| b.is_ascii_digit())
                            && digit_prefix(episode)
                    })
                || word.split_once('X').is_some_and(|(season, episode)| {
                    !season.is_empty()
                        && season.bytes().all(|b| b.is_ascii_digit())
                        && digit_prefix(episode)
                })
        })
}

fn release_year(token: &str) -> bool {
    let Ok(year) = token.parse::<u32>() else {
        return false;
    };
    let Ok(elapsed) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return false;
    };
    let mut days = elapsed.as_secs() / 86400;
    let mut current = 1970u32;
    loop {
        let leap = current.is_multiple_of(4)
            && (!current.is_multiple_of(100) || current.is_multiple_of(400));
        let year_days = if leap { 366 } else { 365 };
        if days < year_days {
            break;
        }
        days -= year_days;
        current += 1;
    }
    (1888..=current.saturating_add(1)).contains(&year)
}

fn movie_hint(name: &str) -> Option<String> {
    let path = Path::new(name);
    if !video(path) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    if has_episode_marker(stem)
        || stem
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                matches!(
                    word.to_ascii_lowercase().as_str(),
                    "sample" | "trailer" | "extras" | "featurette"
                )
            })
    {
        return None;
    }
    let cleaned;
    let stem = if stem.contains('@') {
        let (first, rest) = stem.split_once('.')?;
        let (alias, tail) = rest.split_once('.')?;
        if first.len() < 3
            || !first.chars().all(char::is_alphabetic)
            || !alias.replace('@', "a").eq_ignore_ascii_case(first)
            || !tail
                .split('.')
                .next()?
                .parse::<u32>()
                .is_ok_and(|y| (1888..=2100).contains(&y))
        {
            return None;
        }
        cleaned = format!("{first}.{tail}");
        &cleaned
    } else {
        stem
    };
    if stem.contains(['@', '?', '%', '#', '=', ':', '/', '\\']) || stem.len() > 240 {
        return None;
    }
    let stem = stem.trim();
    let stem = if let Some(rest) = stem.strip_prefix('[') {
        let (_, title) = rest.split_once(']')?;
        title.trim_start_matches([' ', '.', '_'])
    } else {
        stem
    };
    let mut title = Vec::new();
    let mut release_boundary = false;
    for word in stem.split(['.', '_', ' ']).filter(|s| !s.is_empty()) {
        let token = word.trim_matches(['[', ']', '(', ')']);
        let lower = token.to_ascii_lowercase();
        if !title.is_empty()
            && matches!(
                lower.as_str(),
                "480p"
                    | "576p"
                    | "720p"
                    | "1080p"
                    | "1440p"
                    | "2160p"
                    | "4320p"
                    | "bluray"
                    | "bdrip"
                    | "dvdrip"
                    | "webrip"
                    | "web-dl"
                    | "remux"
                    | "x264"
                    | "x265"
                    | "h264"
                    | "h265"
                    | "hevc"
                    | "av1"
                    | "hdtv"
            )
        {
            release_boundary = true;
            break;
        }
        if token.len() > 23 && token.bytes().any(|b| b.is_ascii_digit()) {
            return None;
        }
        if !word.starts_with('[') || token.parse::<u32>().is_ok() {
            title.push(token)
        }
    }
    if title.is_empty() {
        return None;
    }
    if let Some(year) = title
        .iter()
        .enumerate()
        .skip(1)
        .rev()
        .find_map(|(i, token)| release_year(token).then_some(i))
    {
        let year_token = title[year];
        let explicit_year =
            stem.contains(&format!("({year_token})")) || stem.contains(&format!("[{year_token}]"));
        if release_boundary
            || explicit_year
            || title[..year].iter().any(|word| {
                word.parse::<u32>()
                    .is_ok_and(|n| (1888..=2100).contains(&n))
            })
        {
            title.truncate(year);
        }
    }
    (!title.is_empty()).then(|| title.join(" "))
}

fn external_paths_from_value(list: &serde_json::Value) -> Result<BTreeMap<i64, PathBuf>> {
    let entries = list.as_array().ok_or("Could not read subtitle tracks")?;
    let mut paths = BTreeMap::new();
    for entry in entries {
        let kind = entry
            .get("type")
            .and_then(serde_json::Value::as_str)
            .ok_or("Could not verify subtitle tracks")?;
        if kind != "sub" {
            continue;
        }
        let external = entry
            .get("external")
            .and_then(serde_json::Value::as_bool)
            .ok_or("Could not verify subtitle tracks")?;
        if !external {
            continue;
        }
        let path = entry
            .get("external-filename")
            .and_then(serde_json::Value::as_str)
            .filter(|path| !path.is_empty())
            .ok_or("Could not verify external subtitle path")?;
        if path.starts_with("file://") {
            return Err("Could not verify external subtitle path");
        }
        if path.contains("://") {
            continue;
        }
        let id = entry
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or("Could not verify subtitle track ID")?;
        if paths.insert(id, PathBuf::from(path)).is_some() {
            return Err("Could not verify subtitle track IDs");
        }
    }
    Ok(paths)
}

fn external_paths(mpv: &MpvHandle) -> Result<BTreeMap<i64, PathBuf>> {
    external_paths_from_value(
        &mpv.get_property_json("track-list")
            .ok_or("Could not read subtitle tracks")?,
    )
}

fn same_file_path(a: &Path, b: &Path) -> bool {
    a == b
        || fs::canonicalize(a)
            .ok()
            .zip(fs::canonicalize(b).ok())
            .is_some_and(|(a, b)| a == b)
}

fn valid_subtitle(path: &Path) -> bool {
    path.is_absolute()
        && extension(path, &["srt", "ass", "ssa", "vtt"])
        && fs::symlink_metadata(path)
            .is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= 16 * 1024 * 1024)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    ids: [Option<i64>; 2],
    tracks: [Option<serde_json::Value>; 3],
}

fn selection(mpv: &MpvHandle) -> Option<Selection> {
    let ids = [
        crate::continuity::observed_slot(mpv, "sid")?,
        crate::continuity::observed_slot(mpv, "secondary-sid")?,
    ];
    let aids = crate::continuity::observed_slot(mpv, "aid")?;
    let inventory = mpv.get_property_json("track-list")?;
    let inventory = inventory.as_array()?;
    let mut tracks = [None, None, None];
    for (slot, (id, kind)) in [(ids[0], "sub"), (ids[1], "sub"), (aids, "audio")]
        .into_iter()
        .enumerate()
    {
        if let Some(id) = id {
            let mut matches = inventory
                .iter()
                .filter(|t| t["type"].as_str() == Some(kind) && t["id"].as_i64() == Some(id));
            let t = matches.next()?;
            if matches.next().is_some()
                || t["codec"].as_str().is_none_or(str::is_empty)
                || if t["external"].as_bool() == Some(true) {
                    t["external-filename"].as_str().is_none_or(str::is_empty)
                } else {
                    t["ff-index"].as_u64().is_none() && t["src-id"].as_i64().is_none()
                }
            {
                return None;
            }
            tracks[slot] = Some(json!([
                id,
                t["src-id"],
                t["ff-index"],
                t["external"],
                t["external-filename"],
                t["codec"],
                t["lang"],
                t["title"],
                t["forced"],
                t["commentary"],
                t["hearing-impaired"],
                t["original"],
                t["visual-impaired"]
            ]));
        }
    }
    Some(Selection { ids, tracks })
}

fn role(t: &SubTrack) -> &'static str {
    classify(t, &extract_track_evidence(t))
}

fn classify(t: &SubTrack, e: &neon_core::subs::scorer::TrackEvidence) -> &'static str {
    if e.is_commentary {
        return "Commentary";
    }
    if e.contradictory_forced_full {
        return "Type unknown";
    }
    match e.coverage {
        TrackCoverage::SongOnly => "Songs",
        TrackCoverage::Signs if t.forced || t.title.to_lowercase().contains("forced") => "Forced",
        TrackCoverage::Signs => "Signs / songs",
        TrackCoverage::Combined => "Dialogue + signs",
        _ if e.wording == TrackWording::Dubbed && e.is_accessible => "Dub captions · CC/SDH",
        _ if e.wording == TrackWording::Dubbed => "Dub captions",
        _ if e.is_sdh => "SDH",
        _ if e.is_accessible => "CC / SDH",
        TrackCoverage::Dialogue => "Dialogue",
        TrackCoverage::Unknown => "Type unknown",
    }
}

#[derive(Clone, Default)]
pub struct MatchContext {
    release: String,
    audio: Option<String>,
    secondary: bool,
    fps: Option<f64>,
}
impl MatchContext {
    fn rank(
        &self,
        language: &str,
        kind: &str,
        release: &str,
        fps: Option<f64>,
    ) -> (u8, usize, bool) {
        let same = self.audio.as_deref() == Some(language);
        let role = match kind {
            "Dub captions" | "Dub captions · CC/SDH" if self.secondary && same => 5,
            "Signs / songs" | "Forced" if !self.secondary && same => 5,
            "Songs" if !self.secondary && same => 3,
            "Signs / songs" | "Forced" | "Songs" if self.secondary => 0,
            "CC / SDH" | "SDH" if self.secondary => 4,
            "Dialogue" | "Dialogue + signs" if !same => 4,
            "Type unknown" | "Commentary" => 1,
            _ => 2,
        };
        let timing = fps.zip(self.fps).is_some_and(|(a, b)| (a - b).abs() < 0.01);
        (
            role,
            provider::score(&self.release, &release.to_lowercase()),
            timing,
        )
    }
}

pub enum Job {
    Public(Box<public::Task>),
    Subdl(Box<subdl::Task>),
    Local(PathBuf),
    Episodes(Arc<EpisodeQueue>),
    Search(String, MatchContext),
    Download(u64, String, String),
}
pub struct File {
    path: PathBuf,
    source: &'static str,
    online: bool,
    content_id: Option<[u8; 32]>,
    owned_digest: Option<[u8; 32]>,
    title: String,
    lang: String,
}
impl File {
    fn owns_current_contents(&self) -> bool {
        let Some(digest) = self.owned_digest else {
            return false;
        };
        if !fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.is_file() && m.len() <= 2 * 1024 * 1024)
        {
            return false;
        }
        let mut data = Vec::new();
        fs::File::open(&self.path)
            .and_then(|file| file.take(2 * 1024 * 1024 + 1).read_to_end(&mut data))
            .is_ok()
            && <[u8; 32]>::from(Sha256::digest(&data)) == digest
    }

    fn same_download(&self, incoming: &Self) -> bool {
        self.content_id.is_some()
            && self.content_id == incoming.content_id
            && self.lang == incoming.lang
            && self.owns_current_contents()
    }
}

impl Drop for File {
    fn drop(&mut self) {
        if self.owns_current_contents() {
            let _ = fs::remove_file(&self.path);
        }
    }
}
pub enum Answer {
    Choices(Vec<Choice>),
    Subtitle(File),
}
#[derive(Clone)]
pub struct Choice {
    label: String,
    action: Action,
    display: Option<ChoiceDisplay>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum EpisodeEvidence {
    MetadataMatch,
    Unverified,
}

fn episode_metadata(
    wanted: Option<(u32, u32)>,
    season: &serde_json::Value,
    episode: &serde_json::Value,
) -> Option<Option<EpisodeEvidence>> {
    let (s, e) = wanted.unwrap_or_default();
    if [(season, s), (episode, e)]
        .iter()
        .any(|(value, number)| !value.is_null() && value.as_u64() != Some(u64::from(*number)))
    {
        return None;
    }
    Some(wanted.map(|_| {
        if season.is_null() || episode.is_null() {
            EpisodeEvidence::Unverified
        } else {
            EpisodeEvidence::MetadataMatch
        }
    }))
}

fn episode_hint_compatible(wanted: Option<(u32, u32)>, name: &str) -> bool {
    if !has_episode_marker(name) {
        return true;
    }
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let first = base.split([' ', '.', '_']).next().unwrap_or_default();
    let parsed = parse_anime_episode(name).or_else(|| {
        // The core parser requires a title; bare provider filenames carry only an episode hint.
        has_episode_marker(first)
            .then(|| parse_anime_episode(&format!("Provider {base}")))
            .flatten()
    });
    let Some(parsed) = parsed else {
        return wanted.is_none();
    };
    match wanted {
        Some((season, episode)) => {
            parsed.episode == episode && parsed.season.is_none_or(|value| value == season)
        }
        None => parsed.season.is_none(),
    }
}

#[derive(Clone, serde::Serialize)]
struct ChoiceDisplay {
    release: String,
    role: &'static str,
    fps: Option<f64>,
    episode: Option<EpisodeEvidence>,
    title_unverified: bool,
}
#[derive(Clone)]
enum Action {
    Public(Box<public::Task>),
    Subdl(Box<subdl::Task>),
    Append(Vec<PathBuf>, Arc<EpisodeQueue>),
    Download(u64, String, String),
}
impl Action {
    fn is_download(&self) -> bool {
        matches!(self, Self::Download(..))
            || matches!(self, Self::Public(task) if matches!(task.as_ref(), public::Task::Fetch { .. }))
            || matches!(self, Self::Subdl(task) if matches!(task.as_ref(), subdl::Task::Fetch { .. }))
    }
    fn is_commit(&self) -> bool {
        self.is_download() || matches!(self, Self::Append(..))
    }
}

fn extension(path: &Path, allowed: &[&str]) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| allowed.iter().any(|e| s.eq_ignore_ascii_case(e)))
}
fn video(path: &Path) -> bool {
    extension(
        path,
        &["mkv", "mp4", "webm", "m4v", "avi", "mov", "ts", "m2ts"],
    )
}
fn episode(path: &Path) -> Option<(String, Option<u32>, u32)> {
    if !video(path) {
        return None;
    }
    let e = parse_anime_episode(path.file_name()?.to_str()?)?;
    Some((e.title.to_lowercase(), e.season, e.episode))
}
#[derive(Debug, PartialEq, Eq)]
pub struct EpisodeQueue {
    entries: Vec<(i64, String)>,
    base: PathBuf,
    queued: BTreeSet<u32>,
}

fn playlist_entries(mpv: &MpvHandle) -> Result<Vec<(i64, String)>> {
    let value = mpv
        .get_property_json("playlist")
        .ok_or("Playlist unavailable")?;
    let entries = value
        .as_array()
        .filter(|items| !items.is_empty() && items.len() <= 2000)
        .ok_or("Playlist unavailable")?;
    entries
        .iter()
        .map(|item| {
            let id = item["id"]
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or("Playlist unavailable")?;
            let name = item["filename"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Playlist unavailable")?;
            Ok((id, name.to_owned()))
        })
        .collect()
}

impl EpisodeQueue {
    fn capture(mpv: &MpvHandle) -> Result<Self> {
        let entries = playlist_entries(mpv)?;
        if mpv.get_property_i64("playlist-playing-pos") != Some(entries.len() as i64 - 1) {
            return Err("Playlist changed · Reopen More episodes");
        }
        let path = mpv
            .get_property_string("path")
            .and_then(|p| crate::history::local_path(&p))
            .map(PathBuf::from)
            .ok_or("Folder unavailable")?;
        let tail = crate::history::local_path(&entries.last().ok_or("Playlist unavailable")?.1)
            .map(PathBuf::from)
            .ok_or("Playlist unavailable")?;
        if !same_file_path(&path, &tail) {
            return Err("Playlist changed · Reopen More episodes");
        }
        let (title, season, _) = episode(&path).ok_or("Episode not recognized")?;
        let dir = path.parent().ok_or("Folder unavailable")?;
        let queued = entries
            .iter()
            .filter_map(|(_, name)| {
                let file = PathBuf::from(crate::history::local_path(name)?);
                let (t, s, n) = episode(&file)?;
                (t == title && s == season && same_file_path(file.parent()?, dir)).then_some(n)
            })
            .collect();
        Ok(Self {
            entries,
            base: path,
            queued,
        })
    }

    #[cfg(test)]
    fn fixture(base: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            entries: Vec::new(),
            base,
            queued: BTreeSet::new(),
        })
    }
}

fn following(queue: Arc<EpisodeQueue>) -> Result<Vec<Choice>> {
    let path = &queue.base;
    let (title, season, current) = episode(path).ok_or("Episode not recognized")?;
    let dir = path.parent().ok_or("Folder unavailable")?;
    let mut found = BTreeMap::<u32, Vec<PathBuf>>::new();
    for (idx, entry) in fs::read_dir(dir)
        .map_err(|_| "Folder unavailable")?
        .enumerate()
    {
        if idx >= 2000 {
            return Err("Too many files in folder");
        }
        let entry = entry.map_err(|_| "Folder unavailable")?;
        let p = entry.path();
        if !entry.file_type().is_ok_and(|f| f.is_file()) || p.to_str().is_none() {
            continue;
        }
        if let Some((name, s, n)) = episode(&p)
            && name == title
            && season == s
            && n > current
            && !queue.queued.contains(&n)
        {
            found.entry(n).or_default().push(p)
        }
    }
    let mut run = vec![];
    let mut choices = vec![];
    for (n, mut paths) in found {
        paths.sort();
        if n == current + 1 + run.len() as u32 && paths.len() == 1 {
            run.push(paths[0].clone())
        }
        for p in paths {
            let label = format!(
                "Append E{n:02} · {}",
                clean(&p.file_name().unwrap_or_default().to_string_lossy())
            );
            choices.push(Choice {
                label,
                action: Action::Append(vec![p], queue.clone()),
                display: None,
            });
            if choices.len() == 50 {
                break;
            }
        }
        if choices.len() == 50 {
            break;
        }
    }
    if run.len() > 1 {
        choices.insert(
            0,
            Choice {
                label: format!("Queue next {} episodes", run.len()),
                action: Action::Append(run, queue),
                display: None,
            },
        )
    }
    if choices.is_empty() {
        return Err("No later episodes found");
    }
    Ok(choices)
}
fn append_episodes(mpv: &MpvHandle, queue: &EpisodeQueue, paths: &[PathBuf]) -> Result<()> {
    if EpisodeQueue::capture(mpv).as_ref() != Ok(queue) {
        return Err("Playlist changed · Reopen More episodes");
    }
    if queue.entries.len() + paths.len() > 2000 {
        return Err("Playlist too large to extend");
    }
    let paths = paths
        .iter()
        .map(|path| {
            if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
                return Err("Episode file unavailable · Reopen More episodes");
            }
            path.to_str().ok_or("Invalid filename")
        })
        .collect::<Result<Vec<_>>>()?;
    let mut expected = queue.entries.clone();
    for (i, path) in paths.iter().enumerate() {
        let error = if i == 0 {
            "Could not append episode"
        } else {
            "Only some episodes appended · Check playlist"
        };
        if mpv.command(&["loadfile", path, "append"]) < 0 {
            return Err(error);
        }
        let observed = playlist_entries(mpv).map_err(|_| error)?;
        if observed.len() != expected.len() + 1
            || observed[..expected.len()] != expected
            || !observed
                .last()
                .is_some_and(|(_, name)| same_file_path(Path::new(name), Path::new(path)))
        {
            return Err("Playlist changed · Check playlist");
        }
        expected = observed;
    }
    Ok(())
}

pub fn run(
    job: Job,
    cancelled: &dyn Fn() -> bool,
    register: &dyn Fn(ureq::Agent) -> Result<ureq::Agent>,
) -> Result<Answer> {
    if cancelled() {
        return Err("Discovery cancelled");
    }
    let agent = || register(provider::agent()?);
    match job {
        Job::Public(task) => public::run(*task, &agent()?),
        Job::Subdl(task) => subdl::run(*task, &agent()?),
        Job::Episodes(queue) => following(queue).map(Answer::Choices),
        Job::Search(query, release) => {
            provider::search(&query, &release, &agent()?).map(Answer::Choices)
        }
        Job::Download(id, title, lang) => {
            provider::download(id, title, lang, cancelled, &agent()?).map(Answer::Subtitle)
        }
        Job::Local(path) => {
            if !valid_subtitle(&path) {
                return Err("Choose a local SRT, ASS, SSA or VTT file");
            }
            Ok(Answer::Subtitle(File {
                path,
                online: false,
                content_id: None,
                owned_digest: None,
                source: "External",
                title: String::new(),
                lang: String::new(),
            }))
        }
    }
}
#[derive(Default)]
pub struct Finder {
    online: bool,
    gest: bool,
    stremio: bool,
    keyed: bool,
    subdl: bool,
    language: String,
    prompt: &'static str,
    online_job: bool,
    selection: Option<Selection>,
    request: Option<u64>,
    started: Option<Instant>,
    ui_ticket: Option<String>,
    slot: usize,
    choices: Vec<Choice>,
    download_choices: Vec<Choice>,
    files: Vec<File>,
}
impl Finder {
    pub fn new(private: bool, langs: &[String]) -> Self {
        let enabled = |key: &str| std::env::var(key).as_deref() != Ok("0");
        let online = !private
            && std::env::var("NEON_OFFLINE").as_deref() != Ok("1")
            && enabled("NEON_ONLINE_SUBS");
        let gest = online && enabled("NEON_GESTDOWN");
        let stremio = online && enabled("NEON_STREMIO_SUBS");
        let keyed = online && provider::configured();
        let subdl = online && subdl::configured();
        let language = langs
            .first()
            .and_then(|s| neon_core::subs::scorer::LangTag::parse(s))
            .map(|tag| tag.base)
            .filter(|s| s.len() == 2)
            .unwrap_or_else(|| "en".into());
        Self {
            online: gest || stremio || keyed || subdl,
            gest,
            stremio,
            keyed,
            subdl,
            language,
            ..Default::default()
        }
    }
    fn selection_matches(&self, mpv: &MpvHandle) -> bool {
        self.selection.is_some() && self.selection == selection(mpv)
    }

    pub fn cancel(&mut self) {
        self.request = None;
        self.started = None;
        self.ui_ticket = None;
        self.choices.clear();
        self.download_choices.clear();
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        if self.started.is_some_and(|started| {
            now.saturating_duration_since(started) >= Duration::from_secs(90)
        }) {
            self.cancel();
            true
        } else {
            false
        }
    }

    pub fn reject_stale_result(&mut self, mpv: &MpvHandle, generation: u64, request: u64) -> bool {
        if self.request != Some(request) {
            return false;
        }
        self.cancel_active(mpv, generation, "Playback changed");
        true
    }

    pub fn cancel_ui(&mut self, ticket: &str) -> bool {
        if self.ui_ticket.as_deref() == Some(ticket) {
            self.cancel();
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self, mpv: &MpvHandle, retained: &[PathBuf]) {
        self.cancel();
        self.files
            .retain(|file| retained.iter().any(|path| same_file_path(path, &file.path)));
        for key in ["user-data/neon/catalog", "user-data/neon/finder"] {
            publish(mpv, key, &json!({}))
        }
    }
    fn reconcile_files(&mut self, external: &BTreeMap<i64, PathBuf>) {
        self.files.retain(|file| {
            external
                .values()
                .any(|path| same_file_path(path, &file.path))
        });
    }

    fn reconcile_inventory(
        &mut self,
        inventory: &serde_json::Value,
    ) -> Result<BTreeMap<i64, PathBuf>> {
        let external = external_paths_from_value(inventory)?;
        self.reconcile_files(&external);
        Ok(external)
    }

    fn saved_file(&self, path: &Path) -> Option<&File> {
        self.files
            .iter()
            .find(|file| same_file_path(path, &file.path))
    }

    pub fn catalog(&mut self, mpv: &MpvHandle, generation: u64) {
        let mut tracks = BTreeMap::new();
        let inventory = mpv.get_property_json("track-list");
        let external = inventory
            .as_ref()
            .and_then(|value| self.reconcile_inventory(value).ok());
        let path = mpv.get_property_string("path").unwrap_or_default();
        let subtitle_tracks = inventory
            .as_ref()
            .map(|value| subs_ctrl::parse_track_list_value(value, Some(&path)).2)
            .unwrap_or_default();
        for t in subtitle_tracks {
            let source = if let Some(file) = external
                .as_ref()
                .and_then(|paths| paths.get(&t.id))
                .and_then(|path| self.saved_file(path))
            {
                file.source
            } else if t.external {
                "External"
            } else {
                "Embedded"
            };
            let evidence = extract_track_evidence(&t);
            let role = classify(&t, &evidence);
            let lang = evidence.lang.map(|l| l.base);
            tracks.insert(
                t.id.to_string(),
                json!({"role":role,"source":source,"lang":lang}),
            );
        }
        let local = !path.contains("://");
        let name = media_name(&path);
        let parsed = name.as_deref().and_then(parse_anime_episode);
        let hint = parsed.as_ref().map(|e| {
            format!(
                "{} {}E{:02}",
                e.title,
                e.season.map(|s| format!("S{s:02}")).unwrap_or_default(),
                e.episode
            )
        });
        let hint = if self.online {
            hint.or_else(|| name.as_deref().and_then(movie_hint))
        } else {
            None
        };
        let episodes = local && video(Path::new(&path)) && parsed.is_some();
        publish(
            mpv,
            "user-data/neon/catalog",
            &json!({"generation":generation,"tracks":tracks,"online":self.online,"gest":self.gest,"stremio":self.stremio,"keyed":self.keyed,"subdl":self.subdl,"language":self.language,"episodes":episodes,"hint":hint}),
        );
    }
    fn slot_name(&self) -> &'static str {
        if self.slot == 1 {
            "secondary-sid"
        } else {
            "sid"
        }
    }

    fn publish_outcome(
        &self,
        mpv: &MpvHandle,
        generation: u64,
        request: u64,
        ticket: Option<&str>,
        outcome: &serde_json::Value,
    ) {
        publish(
            mpv,
            "user-data/neon/finder",
            &json!({
                "generation":generation, "request":request, "ui_ticket":ticket,
                "slot":self.online_job.then(|| self.slot_name()), "prompt":self.prompt,
                "outcome":outcome
            }),
        );
    }

    pub fn cancel_active(&mut self, mpv: &MpvHandle, generation: u64, reason: &'static str) {
        if self.online_job
            && let Some(request) = self.request
        {
            self.publish_outcome(
                mpv,
                generation,
                request,
                self.ui_ticket.as_deref(),
                &json!({"status":"failed","error":reason,"invalidated":true}),
            );
        }
        self.cancel();
    }

    pub fn expire_visible(&mut self, mpv: &MpvHandle, generation: u64, now: Instant) -> bool {
        let request = self.request;
        let ticket = self.ui_ticket.clone();
        let expired = self.expire(now);
        if expired && let Some(request) = request {
            self.publish_outcome(
                mpv,
                generation,
                request,
                ticket.as_deref(),
                &json!({"status":"failed","error":"Discovery timed out: try again"}),
            );
        }
        expired
    }

    pub fn start(
        &mut self,
        mpv: &MpvHandle,
        args: &[String],
        worker: &BackgroundWorker,
        request: u64,
    ) -> Result<()> {
        let generation: u64 = args
            .get(1)
            .and_then(|v| v.parse().ok())
            .ok_or("Invalid generation")?;
        let kind = args.get(2).map(String::as_str);
        let ticket = args
            .get(5)
            .filter(|s| !s.is_empty() && s.len() <= 32)
            .cloned();
        let direct_slot = match args.get(4).map(String::as_str) {
            Some("sid") => Some("sid"),
            Some("secondary-sid") => Some("secondary-sid"),
            _ => None,
        };
        let online_slot = match kind {
            Some("gest" | "stremio" | "search" | "subdl") => direct_slot,
            Some("pick")
                if self.online_job
                    && ticket == self.ui_ticket
                    && args.get(3).and_then(|s| s.parse::<u64>().ok()) == self.request
                    && self.request.is_some() =>
            {
                Some(self.slot_name())
            }
            _ => None,
        };
        let result = self.start_job(mpv, args, worker, request);
        if let (Some(slot), Err(error)) = (online_slot, result) {
            publish(
                mpv,
                "user-data/neon/finder",
                &json!({
                    "generation":generation, "request":request, "ui_ticket":ticket,
                    "slot":slot, "prompt":self.prompt,
                    "outcome":{"status":"failed","error":error}
                }),
            );
        }
        result
    }

    fn start_job(
        &mut self,
        mpv: &MpvHandle,
        args: &[String],
        worker: &BackgroundWorker,
        request: u64,
    ) -> Result<()> {
        let path = mpv.get_property_string("path").unwrap_or_default();
        let value = args.get(3).map_or("", |s| s.trim());
        let ticket = args
            .get(5)
            .filter(|s| !s.is_empty() && s.len() <= 32)
            .cloned();
        if self.request.is_some() && self.choices.is_empty() {
            return Err("Already searching");
        }
        let mut download_choices = Vec::new();
        let job = match args.get(2).map(String::as_str) {
            Some("pick") => {
                if value.parse().ok() != self.request
                    || self.request.is_none()
                    || ticket != self.ui_ticket
                {
                    return Ok(());
                }
                let Some(i) = args
                    .get(4)
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|i| *i > 0 && *i <= self.choices.len())
                else {
                    return Ok(());
                };
                let action = self.choices[i - 1].action.clone();
                if self.online_job && action.is_download() {
                    download_choices = self.choices.clone();
                }
                self.cancel();
                match action {
                    Action::Append(paths, queue) => {
                        let generation = args
                            .get(1)
                            .and_then(|s| s.parse::<u64>().ok())
                            .ok_or("Invalid generation")?;
                        let choice_request = value.parse::<u64>().map_err(|_| "Invalid request")?;
                        let result = append_episodes(mpv, &queue, &paths);
                        let outcome = match result {
                            Ok(()) => json!({"status":"queued","count":paths.len()}),
                            Err(error) => json!({"status":"failed","error":error}),
                        };
                        publish(
                            mpv,
                            "user-data/neon/finder",
                            &json!({"generation":generation,"request":choice_request,"ui_ticket":ticket,"outcome":outcome}),
                        );
                        return result;
                    }
                    Action::Public(task) => {
                        if !self.selection_matches(mpv) {
                            return Err("Subtitle selection changed");
                        }
                        Job::Public(task)
                    }
                    Action::Subdl(task) => {
                        if !self.selection_matches(mpv) {
                            return Err("Subtitle selection changed");
                        }
                        Job::Subdl(task)
                    }
                    Action::Download(id, title, lang) => {
                        if !self.selection_matches(mpv) {
                            return Err("Subtitle selection changed");
                        }
                        Job::Download(id, title, lang)
                    }
                }
            }
            Some("episodes") if !path.contains("://") => {
                self.online_job = false;
                Job::Episodes(Arc::new(EpisodeQueue::capture(mpv)?))
            }
            Some(kind @ ("local" | "search" | "gest" | "stremio" | "subdl")) => {
                self.cancel();
                self.online_job = kind != "local";
                self.selection = selection(mpv);
                if self.selection.is_none() {
                    return Err("Could not verify current track selection");
                }
                self.slot = match args.get(4).map(String::as_str) {
                    Some("sid") => 0,
                    Some("secondary-sid") => 1,
                    _ => return Ok(()),
                };
                if value.len() > 4096 || value.chars().any(char::is_control) {
                    return Err("Invalid input");
                }
                if kind == "local" {
                    Job::Local(value.trim_matches('"').into())
                } else if self.online {
                    let release = MatchContext {
                        release: media_name(&path).unwrap_or_default().to_lowercase(),
                        audio: subs_ctrl::parse_track_list(mpv)
                            .0
                            .and_then(|t| neon_core::subs::scorer::audio_lang_tag(Some(&t)))
                            .map(|tag| tag.base),
                        secondary: self.slot == 1,
                        fps: mpv.get_property_f64("container-fps"),
                    };
                    if kind == "subdl" {
                        self.prompt = "SubDL";
                        if !self.subdl {
                            return Err("SubDL key missing or invalid");
                        }
                        Job::Subdl(Box::new(subdl::start(value, release)?))
                    } else {
                        let source = match kind {
                            "gest" if self.gest => Some(public::Source::Gest),
                            "stremio" if self.stremio => Some(public::Source::Stremio),
                            "search" if self.keyed => None,
                            _ => return Err("Source disabled"),
                        };
                        if let Some(source) = source {
                            self.prompt = source.name();
                            Job::Public(Box::new(public::start(source, value, release)?))
                        } else {
                            self.prompt = "OpenSubtitles";
                            Job::Search(value.to_owned(), release)
                        }
                    }
                } else {
                    return Err("Online subtitles disabled");
                }
            }
            _ => return Ok(()),
        };
        let phase = match &job {
            Job::Public(task) => match task.as_ref() {
                public::Task::Titles(_) => "titles",
                public::Task::Tracks(..) => "tracks",
                public::Task::Fetch { .. } => "download",
            },
            Job::Subdl(task) => match task.as_ref() {
                subdl::Task::Titles(_) => "titles",
                subdl::Task::Tracks(..) => "tracks",
                subdl::Task::Fetch { .. } => "download",
            },
            Job::Search(..) => "tracks",
            Job::Download(..) => "download",
            _ => "other",
        };
        self.cancel();
        if !worker.send(WorkerTask::Discover { request, job }) {
            return Err("Busy · Try again");
        }
        self.request = Some(request);
        self.download_choices = download_choices;
        self.started = Some(Instant::now());
        self.ui_ticket = ticket;
        if self.online_job {
            publish(
                mpv,
                "user-data/neon/finder",
                &json!({
                    "generation":args[1].parse::<u64>().map_err(|_| "Invalid generation")?,
                    "request":request, "ui_ticket":self.ui_ticket, "slot":self.slot_name(),
                    "prompt":self.prompt, "phase":phase
                }),
            );
        } else {
            mpv.show_text("Loading…", 1000);
        }
        Ok(())
    }
    fn publish_choices(
        &mut self,
        mpv: &MpvHandle,
        generation: u64,
        request: u64,
        ticket: Option<String>,
        choices: Vec<Choice>,
        outcome: Option<serde_json::Value>,
    ) {
        let episodes = choices
            .first()
            .is_some_and(|c| matches!(c.action, Action::Append(..)));
        let labels: Vec<_> = choices.iter().map(|c| &c.label).collect();
        let commits: Vec<_> = choices.iter().map(|c| c.action.is_commit()).collect();
        let display: Vec<_> = choices.iter().map(|c| &c.display).collect();
        let mut snapshot = json!({
            "generation":generation, "request":request, "items":labels, "episodes":episodes,
            "prompt":self.prompt, "ui_ticket":ticket, "commits":commits, "display":display,
            "slot":self.online_job.then(|| self.slot_name())
        });
        if let Some(outcome) = outcome {
            snapshot["outcome"] = outcome;
        }
        publish(mpv, "user-data/neon/finder", &snapshot);
        self.request = Some(request);
        self.ui_ticket = ticket;
        self.choices = choices;
    }

    pub fn refresh_completed_selection(&mut self, mpv: &MpvHandle) {
        if self.online_job && !self.choices.is_empty() && self.started.is_none() {
            self.selection = selection(mpv);
        }
    }

    pub fn finish(
        &mut self,
        mpv: &MpvHandle,
        generation: u64,
        request: u64,
        result: Result<Answer>,
    ) -> Result<Option<(usize, i64)>> {
        if self.request != Some(request) {
            return Ok(None);
        }
        let ticket = self.ui_ticket.take();
        let previous = std::mem::take(&mut self.download_choices);
        self.cancel();
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => {
                let outcome = json!({"status":"failed","error":error});
                if !previous.is_empty() && self.selection_matches(mpv) {
                    self.publish_choices(mpv, generation, request, ticket, previous, Some(outcome));
                } else {
                    self.publish_outcome(mpv, generation, request, ticket.as_deref(), &outcome);
                }
                return Err(error);
            }
        };
        match answer {
            Answer::Choices(choices) => {
                let episodes = choices
                    .first()
                    .is_some_and(|c| matches!(c.action, Action::Append(..)));
                if !episodes && !self.selection_matches(mpv) {
                    self.publish_outcome(
                        mpv,
                        generation,
                        request,
                        ticket.as_deref(),
                        &json!({"status":"failed","error":"Subtitle selection changed"}),
                    );
                    return Err("Subtitle selection changed");
                }
                self.publish_choices(mpv, generation, request, ticket, choices, None);
                Ok(None)
            }
            Answer::Subtitle(file) => {
                let result = self.commit_subtitle(mpv, file);
                let outcome = match result {
                    Ok(id) => json!({"status":"track_ready","track":id}),
                    Err(error) => json!({"status":"failed","error":error}),
                };
                if !previous.is_empty() && (result.is_ok() || self.selection_matches(mpv)) {
                    self.publish_choices(mpv, generation, request, ticket, previous, Some(outcome));
                } else {
                    self.publish_outcome(mpv, generation, request, ticket.as_deref(), &outcome);
                }
                result.map(|id| Some((self.slot, id)))
            }
        }
    }

    fn commit_subtitle(&mut self, mpv: &MpvHandle, file: File) -> Result<i64> {
        if !self.selection_matches(mpv) {
            return Err("Subtitle selection changed");
        }
        if !valid_subtitle(&file.path) {
            return Err("Subtitle file is unavailable");
        }
        let old = external_paths(mpv)?;
        self.reconcile_files(&old);
        let mut matches = Vec::new();
        for (&id, path) in &old {
            let same_content = self
                .saved_file(path)
                .is_some_and(|saved| saved.same_download(&file));
            if same_file_path(path, &file.path) || same_content {
                matches.push(id);
            }
        }
        let selected = self
            .selection
            .as_ref()
            .ok_or("Subtitle selection changed")?;
        if matches
            .iter()
            .any(|id| selected.ids[1 - self.slot] == Some(*id))
        {
            return Err("Already selected in the other slot");
        }
        if let Some(id) = selected.ids[self.slot].filter(|id| matches.contains(id)) {
            return Ok(id);
        }
        match matches.as_slice() {
            [id] => return Ok(*id),
            [] => {}
            _ => return Err("Subtitle already loaded multiple times; choose an existing track"),
        }
        if file.online && self.files.len() >= 12 {
            return Err("Subtitle limit reached · Remove an online track first");
        }
        let path = file.path.to_str().ok_or("Invalid filename")?;
        let mut cmd = vec!["sub-add", path, "auto"];
        if file.online {
            cmd.extend([file.title.as_str(), file.lang.as_str()])
        }
        if mpv.command(&cmd) < 0 {
            return Err("Could not load subtitles");
        }
        let new = external_paths(mpv).map(|paths| {
            paths
                .into_iter()
                .filter(|(id, path)| !old.contains_key(id) && same_file_path(path, &file.path))
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        });
        if file.online {
            self.files.push(file);
        }
        match new?.as_slice() {
            [id] => Ok(*id),
            _ => Err("Check subtitle tracks"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_provider_episode_hint_still_rejects_contradictions_and_multi_episode_files() {
        assert!(episode_hint_compatible(Some((2, 3)), "S02E03.en.srt"));
        assert!(!episode_hint_compatible(Some((2, 3)), "S02E04.en.srt"));
        assert!(!episode_hint_compatible(Some((2, 3)), "S02E03E04.en.srt"));
        assert!(!episode_hint_compatible(Some((2, 3)), "S02E03-04.en.srt"));
        assert!(!episode_hint_compatible(None, "S02E03.en.srt"));
    }

    #[test]
    fn display_controls_and_header_values_are_consistently_rejected() {
        assert_eq!(
            clean("A\u{200f}B\u{061c}C\u{200b}D\u{feff}E\u{2028}F"),
            "ABCDEF"
        );
        assert_eq!(clean("বাংলা"), "বাংলা");
        assert!(same_title("Example.Series", "example series"));
        assert!(!same_title("Example Series", "Example Series 2"));
        assert!(!same_title("কলা", "কালি"));
        assert!(!same_title("Movie", "Movie\u{200f}"));
        assert!(valid_header_key("canary-key_123"));
        assert!(!valid_header_key(""));
        assert!(!valid_header_key("with space"));
        assert!(!valid_header_key("inject\r\nHeader"));
        assert!(!valid_header_key("é"));
        assert!(!valid_header_key(&"x".repeat(513)));
    }

    #[test]
    fn downloaded_identity_requires_same_language_and_unchanged_owned_content() {
        let payload = include_str!("../tests/fixtures/providers/sample.srt");
        let english = provider::store(payload, "English".into(), "en".into()).unwrap();
        let duplicate = provider::store(payload, "Other source".into(), "en".into()).unwrap();
        let hindi = provider::store(payload, "Hindi".into(), "hi".into()).unwrap();
        assert!(english.same_download(&duplicate));
        assert!(!english.same_download(&hindi));
        fs::write(&english.path, "Changed after download").unwrap();
        assert!(!english.same_download(&duplicate));
        let changed = english.path.clone();
        drop(english);
        assert_eq!(
            fs::read_to_string(&changed).unwrap(),
            "Changed after download"
        );
        fs::remove_file(changed).unwrap();
    }

    #[test]
    fn removing_online_tracks_releases_capacity_without_deleting_referenced_files() {
        let mut finder = Finder::default();
        for i in 0..12 {
            let mut file = provider::store(
                &format!("1\n00:00:00,000 --> 00:00:01,000\nCaption {i}"),
                String::new(),
                "en".into(),
            )
            .unwrap();
            file.source = "Test provider";
            finder.files.push(file);
        }
        let removed = finder.files[0].path.clone();
        let retained = finder.files[1].path.clone();
        let user = provider::store(
            "1\n00:00:00,000 --> 00:00:01,000\nUser caption",
            String::new(),
            "en".into(),
        )
        .unwrap();
        let malformed = json!([{"type":"sub","id":1,"external":true}]);
        assert!(finder.reconcile_inventory(&malformed).is_err());
        assert_eq!(finder.files.len(), 12);
        assert!(removed.exists());
        let mut inventory =
            vec![json!({"type":"sub","id":1,"external":true,"external-filename":user.path})];
        inventory.extend(finder.files[1..].iter().enumerate().map(|(i, file)| {
            json!({
                "type":"sub","id":100+i,"external":true,"external-filename":file.path
            })
        }));
        let paths = finder.reconcile_inventory(&json!(inventory)).unwrap();
        assert_eq!(finder.files.len(), 11);
        assert!(!removed.exists());
        assert!(retained.exists());
        assert!(user.path.exists());
        assert!(finder.saved_file(&paths[&1]).is_none());
        assert_eq!(
            finder.saved_file(&paths[&100]).unwrap().source,
            "Test provider"
        );
        finder.files.clear();
        assert!(user.path.exists());
    }

    #[test]
    fn ending_a_file_retains_only_selected_retry_subtitles_until_next_inventory() {
        let mut finder = Finder::default();
        for text in ["Retained", "Unselected"] {
            finder.files.push(
                provider::store(
                    &format!("1\n00:00:00,000 --> 00:00:01,000\n{text}"),
                    String::new(),
                    "en".into(),
                )
                .unwrap(),
            );
        }
        let retained = finder.files[0].path.clone();
        let unselected = finder.files[1].path.clone();
        let mock = crate::mpv_abi::test_support::MockMpv::new(&[]);
        finder.reset(mock.handle(), std::slice::from_ref(&retained));
        assert!(retained.is_file());
        assert!(!unselected.exists());
        assert_eq!(finder.files.len(), 1);
        finder.reconcile_inventory(&json!([])).unwrap();
        assert!(!retained.exists());
        assert!(finder.files.is_empty());
    }

    #[test]
    fn cleanup_does_not_remove_replaced_content_or_local_subtitles() {
        let downloaded = provider::store(
            "1\n00:00:00,000 --> 00:00:01,000\nDownloaded",
            String::new(),
            "en".into(),
        )
        .unwrap();
        let path = downloaded.path.clone();
        let own = "1\n00:00:00,000 --> 00:00:01,000\nUser edit";
        fs::write(&path, own).unwrap();
        drop(downloaded);
        assert_eq!(fs::read_to_string(&path).unwrap(), own);
        let Answer::Subtitle(local) = run(Job::Local(path.clone()), &|| false, &|_| {
            panic!("local job must not register HTTP")
        })
        .unwrap() else {
            panic!()
        };
        drop(local);
        assert_eq!(fs::read_to_string(&path).unwrap(), own);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn cancelling_old_ui_ticket_cannot_cancel_newer_request() {
        let mut finder = Finder {
            request: Some(42),
            ui_ticket: Some("new".into()),
            ..Default::default()
        };
        finder.cancel_ui("old");
        assert_eq!(finder.request, Some(42));
        finder.cancel_ui("new");
        assert_eq!(finder.request, None);
        assert!(finder.ui_ticket.is_none());
    }

    #[test]
    fn dropped_discovery_result_cannot_block_finder_forever() {
        let start = Instant::now();
        let mut finder = Finder {
            request: Some(42),
            started: Some(start),
            ui_ticket: Some("old".into()),
            ..Default::default()
        };
        assert!(!finder.expire(start + Duration::from_secs(89)));
        assert!(finder.expire(start + Duration::from_secs(90)));
        assert!(finder.request.is_none());
        assert!(finder.ui_ticket.is_none());
        finder.request = Some(43); // completed choices do not expire while the user is deciding
        assert!(!finder.expire(start + Duration::from_secs(200)));
    }

    #[test]
    fn slot_ranking_keeps_release_and_timing_separate_from_caption_evidence() {
        let mut ctx = MatchContext {
            release: "show.web.x265".into(),
            audio: Some("en".into()),
            secondary: true,
            fps: Some(23.976),
        };
        let dub = ctx.rank("en", "Dub captions", "other", None);
        let sdh = ctx.rank("en", "SDH", "Show.WEB.x265", None);
        assert!(dub > sdh && sdh > ctx.rank("en", "Type unknown", "show", None));
        assert!(ctx.rank("en", "Forced", "show.web", None) < sdh);
        ctx.secondary = false;
        assert!(ctx.rank("en", "Forced", "other", None) > ctx.rank("en", "SDH", "show.web", None));
        assert!(
            ctx.rank("fr", "Dialogue", "other", None) > ctx.rank("fr", "Forced", "show.web", None)
        );
        assert!(
            ctx.rank("fr", "Dialogue", "show", Some(23.976))
                > ctx.rank("fr", "Dialogue", "show", Some(25.))
        );
    }

    #[test]
    fn local_subtitles_reject_urls_devices_and_wrong_formats() {
        for value in [
            "https://cdn.invalid/a.srt",
            "relative.srt",
            "/dev/null",
            "/tmp/video.mkv",
        ] {
            assert!(
                run(Job::Local(PathBuf::from(value)), &|| false, &|_| panic!(
                    "local job must not register HTTP"
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn release_names_retain_titles_without_credentials_or_release_flags() {
        for (release, title) in [
            (
                "Interstellar.2014.UHD.BluRay.2160p.DTS-HD.MA.5.1.DV.HEVC.HYBRID.REMUX-FraMeSToR.mkv",
                "Interstellar",
            ),
            ("Dabbe.D@bbe.2006.DVDRip.x264.mkv", "Dabbe"),
            ("1917.2019.1080p.BluRay.mkv", "1917"),
            (
                "Blade.Runner.2049.2017.1080p.BluRay.mkv",
                "Blade Runner 2049",
            ),
            ("[Group] The.Matrix.1999.2160p.REMUX.mkv", "The Matrix"),
            ("2012.2009.BluRay.mkv", "2012"),
            ("Blade Runner 2049.mkv", "Blade Runner 2049"),
            ("Wonder Woman 1984.mkv", "Wonder Woman 1984"),
            (
                "2001.A.Space.Odyssey.1968.REMUX.mkv",
                "2001 A Space Odyssey",
            ),
        ] {
            assert_eq!(movie_hint(release).as_deref(), Some(title));
        }
        for s in [
            "hello.user@example.org.2006.mkv",
            "Dabbe.D@bbe.token.mkv",
            "a@b.mkv",
            "Show.S01E01E02.1080p.mkv",
            "Show.1x02-1x03.mkv",
            "Interstellar.2014.1080p.sample.mkv",
        ] {
            assert!(movie_hint(s).is_none());
        }
        let file = "Miss.Kobayashis.Dragon.Maid.S01E01.Dub.The.Strongest.Maid.in.History.Tohru.Well.She.is.a.Dragon.1080p.DSNP.WEB-DL.AAC2.0.x264-AndreMor.mkv";
        let e = parse_anime_episode(file).unwrap();
        assert_eq!(
            (e.title.as_str(), e.season, e.episode),
            ("Miss Kobayashis Dragon Maid", Some(1), 1)
        );
    }

    #[test]
    fn signed_media_is_local_matching_evidence_only() {
        let name =
            media_name("https://user:pw@cdn.invalid/video/Show.S02E03.mkv?sig=secret").unwrap();
        assert_eq!(name, "Show.S02E03.mkv");
        assert!(media_name("https://cdn.invalid/stream?auth=secret").is_none())
    }

    #[test]
    fn ambiguous_releases_end_the_batch() {
        let folder = std::env::temp_dir().join(format!(
            "neon-series-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&folder).unwrap();
        for name in [
            "[A] Frieren - 02.mkv",
            "[B] Frieren - 03.mp4",
            "[A] Frieren - 04.mkv",
            "[B] Frieren - 04.mkv",
            "[A] Frieren - 05.mkv",
            "Frieren - 06.srt",
            "Other - 07.mkv",
        ] {
            fs::write(folder.join(name), []).unwrap()
        }
        let result = following(EpisodeQueue::fixture(folder.join("Frieren - 01.mkv")));
        fs::remove_dir_all(folder).unwrap();
        let choices = result.unwrap();
        assert_eq!(choices.len(), 6);
        assert_eq!(choices[0].label, "Queue next 2 episodes");
    }

    #[test]
    fn explicit_role_evidence_wins() {
        for (title, expected) in [
            ("English", "Type unknown"),
            ("Signs & Songs", "Signs / songs"),
            ("English Dubtitles", "Dub captions"),
            ("English [CC]", "CC / SDH"),
            ("English Forced", "Forced"),
            ("Audio Commentary", "Commentary"),
        ] {
            let track = SubTrack {
                title: title.to_owned(),
                ..Default::default()
            };
            assert_eq!(role(&track), expected, "{title}")
        }
    }

    #[test]
    fn x45_manual_selection_blocks_late_discovery_choice_and_download() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("sid", "1"),
            ("secondary-sid", "no"),
            ("sub-visibility", "yes"),
            ("secondary-sub-visibility", "no"),
            ("aid", "no"),
            (
                "track-list",
                r#"[{"id":1,"type":"sub","codec":"subrip","ff-index":1},{"id":2,"type":"sub","codec":"ass","ff-index":2}]"#,
            ),
        ]);
        let mut finder = Finder::new(false, &["en".into()]);
        finder.request = Some(7);
        finder.slot = 0;
        finder.selection = selection(mock.handle());
        mock.set_prop("sid", "2");
        let choice = Answer::Choices(vec![Choice {
            label: "EN · Dialogue · better".into(),
            action: Action::Download(99, "Better".into(), "en".into()),
            display: None,
        }]);
        assert_eq!(selection(mock.handle()).unwrap().ids, [Some(2), None]);
        assert_eq!(finder.selection.as_ref().unwrap().ids, [Some(1), None]);
        assert_eq!(
            finder.finish(mock.handle(), 1, 7, Ok(choice)).unwrap_err(),
            "Subtitle selection changed"
        );
        assert!(finder.request.is_none());
        assert!(finder.choices.is_empty());
        let failure: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/finder").unwrap()).unwrap();
        assert_eq!(failure["outcome"]["error"], "Subtitle selection changed");
        assert_eq!(mock.prop("sid").as_deref(), Some("2"));

        finder.request = Some(8);
        mock.set_prop("sid", "1");
        finder.selection = selection(mock.handle());
        mock.set_prop("sid", "2");
        let tmp = std::env::temp_dir().join(format!("neon-x45-{}.srt", std::process::id()));
        std::fs::write(&tmp, "1\n00:00:00,000 --> 00:00:01,000\nLate\n").unwrap();
        let file = File {
            path: tmp.clone(),
            online: true,
            content_id: None,
            owned_digest: None,
            source: "test",
            title: "Late".into(),
            lang: "en".into(),
        };
        let err = finder
            .finish(mock.handle(), 1, 8, Ok(Answer::Subtitle(file)))
            .unwrap_err();
        assert_eq!(err, "Subtitle selection changed");
        assert_eq!(mock.prop("sid").as_deref(), Some("2"));
        fs::remove_file(tmp).unwrap();
    }

    #[test]
    fn finder_requires_identifiable_selected_tracks_but_ignores_unselected_changes() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("sid", "1"),
            ("secondary-sid", "no"),
            ("aid", "no"),
            ("track-list", r#"[{"id":1,"type":"sub","codec":"subrip"}]"#),
        ]);
        assert!(selection(mock.handle()).is_none());
        mock.set_prop(
            "track-list",
            r#"[{"id":1,"type":"sub","codec":"subrip","ff-index":1}]"#,
        );
        let previous = selection(mock.handle()).unwrap();
        mock.set_prop(
            "track-list",
            r#"[{"id":1,"type":"sub","codec":"subrip","ff-index":1},{"id":2,"type":"sub","codec":"ass","ff-index":2}]"#,
        );
        assert_eq!(selection(mock.handle()).unwrap(), previous);
        mock.set_prop(
            "track-list",
            r#"[{"id":1,"type":"sub","codec":"subrip","ff-index":2}]"#,
        );
        assert_ne!(selection(mock.handle()).unwrap(), previous);
    }

    #[test]
    fn finder_rejects_reused_subtitle_id_or_changed_audio_before_completion() {
        for (new_tracks, new_aid) in [
            (
                r#"[{"type":"sub","id":1,"codec":"subrip","external":true,"external-filename":"replacement.srt"},{"type":"audio","id":1,"lang":"eng","codec":"aac","ff-index":0}]"#,
                "1",
            ),
            (
                r#"[{"type":"sub","id":1,"codec":"subrip","external":true,"external-filename":"original.srt"},{"type":"audio","id":2,"lang":"hin","codec":"aac","ff-index":1}]"#,
                "2",
            ),
        ] {
            let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
                ("sid", "1"),
                ("secondary-sid", "no"),
                ("aid", "1"),
                (
                    "track-list",
                    r#"[{"type":"sub","id":1,"codec":"subrip","external":true,"external-filename":"original.srt"},{"type":"audio","id":1,"lang":"eng","codec":"aac","ff-index":0}]"#,
                ),
            ]);
            let mut finder = Finder {
                online_job: true,
                slot: 0,
                request: Some(7),
                selection: selection(mock.handle()),
                ..Default::default()
            };
            mock.set_prop("track-list", new_tracks);
            mock.set_prop("aid", new_aid);
            let choice = Answer::Choices(vec![Choice {
                label: "English release".into(),
                action: Action::Download(99, "English".into(), "en".into()),
                display: None,
            }]);
            assert_eq!(
                finder.finish(mock.handle(), 1, 7, Ok(choice)).unwrap_err(),
                "Subtitle selection changed"
            );
            assert!(finder.choices.is_empty());
            assert!(finder.request.is_none());
            let failure: serde_json::Value =
                serde_json::from_str(&mock.prop("user-data/neon/finder").unwrap()).unwrap();
            assert_eq!(failure["outcome"]["error"], "Subtitle selection changed");

            finder.request = Some(8);
            let tmp = std::env::temp_dir().join(format!(
                "neon-finder-identity-{}-{new_aid}.srt",
                std::process::id()
            ));
            fs::write(&tmp, "1\n00:00:00,000 --> 00:00:01,000\nLate\n").unwrap();
            let file = File {
                path: tmp.clone(),
                online: true,
                content_id: None,
                owned_digest: None,
                source: "test",
                title: "Late".into(),
                lang: "en".into(),
            };
            assert_eq!(
                finder
                    .finish(mock.handle(), 1, 8, Ok(Answer::Subtitle(file)))
                    .unwrap_err(),
                "Subtitle selection changed"
            );
            assert_eq!(mock.prop("sid").as_deref(), Some("1"));
            assert_eq!(mock.prop("aid").as_deref(), Some(new_aid));
            fs::remove_file(tmp).unwrap();
        }
    }

    #[test]
    fn online_download_failure_keeps_candidates_but_never_reuses_stale_selection() {
        let mut mock = crate::mpv_abi::test_support::MockMpv::new(&[
            ("sid", "1"),
            ("secondary-sid", "no"),
            ("aid", "no"),
            (
                "track-list",
                r#"[{"id":1,"type":"sub","codec":"subrip","ff-index":1},{"id":2,"type":"sub","codec":"ass","ff-index":2}]"#,
            ),
        ]);
        let candidate = Choice {
            label: "English release".into(),
            action: Action::Download(99, "English".into(), "en".into()),
            display: None,
        };
        let mut finder = Finder {
            online_job: true,
            slot: 0,
            request: Some(7),
            ui_ticket: Some("ticket".into()),
            selection: selection(mock.handle()),
            download_choices: vec![candidate.clone()],
            ..Default::default()
        };
        assert_eq!(
            finder
                .finish(mock.handle(), 2, 7, Err("Rate limited"))
                .unwrap_err(),
            "Rate limited"
        );
        assert_eq!(finder.choices.len(), 1);
        assert_eq!(finder.request, Some(7));
        let status: serde_json::Value =
            serde_json::from_str(&mock.prop("user-data/neon/finder").unwrap()).unwrap();
        assert_eq!(status["slot"], "sid");
        assert_eq!(status["items"][0], "English release");
        assert_eq!(status["outcome"]["error"], "Rate limited");
        finder.request = Some(8);
        finder.download_choices = vec![candidate];
        mock.set_prop("sid", "2");
        assert!(
            finder
                .finish(mock.handle(), 2, 8, Err("Rate limited"))
                .is_err()
        );
        assert!(finder.choices.is_empty());
        assert!(finder.request.is_none());
    }

    #[test]
    fn j03_natural_episode_order_sorts_2_before_10() {
        let folder = std::env::temp_dir().join(format!("neon-j03-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        for name in [
            "Show - 01.mkv",
            "Show - 02.mkv",
            "Show - 10.mkv",
            "Show - 11.mkv",
        ] {
            fs::write(folder.join(name), []).unwrap();
        }
        let choices = following(EpisodeQueue::fixture(folder.join("Show - 01.mkv"))).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
        let idx_2 = labels
            .iter()
            .position(|l| l.contains("Append E02"))
            .unwrap();
        let idx_10 = labels
            .iter()
            .position(|l| l.contains("Append E10"))
            .unwrap();
        assert!(idx_2 < idx_10, "{labels:?}");
    }
}
