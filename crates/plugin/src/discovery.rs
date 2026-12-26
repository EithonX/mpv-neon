use crate::{BackgroundWorker, MpvHandle, WorkerTask, publish, subs_ctrl};
use neon_core::skip::parse_anime_episode;
use neon_core::subs::scorer::{SubTrack, TrackCoverage, TrackWording, extract_track_evidence};
use neon_core::title::{clean_local_basename, title_from_url};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod provider;
mod public;
type Result<T> = std::result::Result<T, &'static str>;

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(120)
        .collect()
}

fn media_name(path: &str) -> Option<String> {
    if path.contains("://") {
        title_from_url(path)
    } else {
        clean_local_basename(path)
    }
}

fn movie_hint(name: &str) -> Option<String> {
    let path = Path::new(name);
    if !video(path) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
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
    let mut title = Vec::new();
    for word in stem.split(['.', '_', ' ']).filter(|s| !s.is_empty()) {
        let token = word.trim_matches(['[', ']', '(', ')']);
        if !title.is_empty()
            && (matches!(
                token.to_ascii_lowercase().as_str(),
                "480p"
                    | "720p"
                    | "1080p"
                    | "2160p"
                    | "bluray"
                    | "webrip"
                    | "web-dl"
                    | "remux"
                    | "x264"
                    | "x265"
            ) || token
                .parse::<u32>()
                .is_ok_and(|n| (1888..=2100).contains(&n)))
        {
            break;
        }
        if token.len() > 23 && token.bytes().any(|b| b.is_ascii_digit()) {
            return None;
        }
        if !word.starts_with('[') {
            title.push(word)
        }
    }
    (!title.is_empty()).then(|| title.join(" "))
}

fn selection(mpv: &MpvHandle) -> [Option<i64>; 2] {
    ["sid", "secondary-sid"].map(|k| mpv.get_property_i64(k))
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
    Local(PathBuf),
    Episodes(PathBuf),
    Search(String, MatchContext),
    Download(u64, String, String),
}
pub struct File {
    path: PathBuf,
    source: &'static str,
    online: bool,
    content_id: Option<[u8; 32]>,
    title: String,
    lang: String,
}
impl Drop for File {
    fn drop(&mut self) {
        if self.online {
            let _ = fs::remove_file(&self.path);
        }
    }
}
pub enum Answer {
    Choices(Vec<Choice>),
    Subtitle(File),
}
pub struct Choice {
    label: String,
    action: Action,
}
enum Action {
    Public(Box<public::Task>),
    Append(Vec<PathBuf>),
    Download(u64, String, String),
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
fn following(path: &Path) -> Result<Vec<Choice>> {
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
                action: Action::Append(vec![p]),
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
                action: Action::Append(run),
            },
        )
    }
    if choices.is_empty() {
        return Err("No later episodes found");
    }
    Ok(choices)
}
pub fn run(job: Job) -> Result<Answer> {
    match job {
        Job::Public(task) => public::run(*task),
        Job::Episodes(path) => following(&path).map(Answer::Choices),
        Job::Search(query, release) => provider::search(&query, &release).map(Answer::Choices),
        Job::Download(id, title, lang) => provider::download(id, title, lang).map(Answer::Subtitle),
        Job::Local(path) => {
            if !path.is_absolute()
                || !extension(&path, &["srt", "ass", "ssa", "vtt"])
                || !fs::symlink_metadata(&path)
                    .is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= 16 * 1024 * 1024)
            {
                return Err("Choose a local SRT, ASS, SSA or VTT file");
            }
            Ok(Answer::Subtitle(File {
                path,
                online: false,
                content_id: None,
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
    language: String,
    prompt: &'static str,
    selection: [Option<i64>; 2],
    request: Option<u64>,
    started: Option<Instant>,
    ui_ticket: Option<String>,
    slot: usize,
    choices: Vec<Choice>,
    files: Vec<(i64, File)>,
}
impl Finder {
    pub fn new(private: bool, langs: &[String]) -> Self {
        let enabled = |key: &str| std::env::var(key).as_deref() != Ok("0");
        let online = !private
            && std::env::var("NEON_OFFLINE").as_deref() != Ok("1")
            && enabled("NEON_ONLINE_SUBS");
        let gest = online && enabled("NEON_GESTDOWN");
        let stremio = online && enabled("NEON_STREMIO_SUBS");
        let keyed =
            online && std::env::var("NEON_OPENSUBTITLES_KEY").is_ok_and(|s| !s.trim().is_empty());
        let language = langs
            .first()
            .and_then(|s| neon_core::subs::scorer::LangTag::parse(s))
            .map(|tag| tag.base)
            .filter(|s| s.len() == 2)
            .unwrap_or_else(|| "en".into());
        Self {
            online: gest || stremio || keyed,
            gest,
            stremio,
            keyed,
            language,
            ..Default::default()
        }
    }
    pub fn cancel(&mut self) {
        self.request = None;
        self.started = None;
        self.ui_ticket = None;
        self.choices.clear();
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

    pub fn cancel_ui(&mut self, ticket: &str) {
        if self.ui_ticket.as_deref() == Some(ticket) {
            self.cancel();
        }
    }

    pub fn reset(&mut self, mpv: &MpvHandle) {
        self.cancel();
        self.files.clear();
        for key in ["user-data/neon/catalog", "user-data/neon/finder"] {
            publish(mpv, key, &json!({}))
        }
    }
    pub fn catalog(&self, mpv: &MpvHandle, generation: u64) {
        let mut tracks = BTreeMap::new();
        for t in subs_ctrl::parse_track_list(mpv).2 {
            let source = if let Some((_, file)) = self.files.iter().find(|(id, _)| *id == t.id) {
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
        let path = mpv.get_property_string("path").unwrap_or_default();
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
            &json!({"generation":generation,"tracks":tracks,"online":self.online,"gest":self.gest,"stremio":self.stremio,"keyed":self.keyed,"language":self.language,"episodes":episodes,"hint":hint}),
        );
    }
    pub fn start(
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
                let action = self.choices.swap_remove(i - 1).action;
                self.cancel();
                match action {
                    Action::Append(paths) => {
                        if mpv.get_property_i64("playlist-count") != Some(1) {
                            return Err("Playlist changed");
                        }
                        for path in paths {
                            if mpv.command(&[
                                "loadfile",
                                path.to_str().ok_or("Invalid filename")?,
                                "append",
                            ]) < 0
                            {
                                return Err("Could not append episode");
                            }
                        }
                        return Ok(());
                    }
                    Action::Public(task) => {
                        if self.selection != selection(mpv) {
                            return Err("Subtitle selection changed");
                        }
                        if self.files.len() >= 12 {
                            return Err("Subtitle limit reached");
                        }
                        Job::Public(task)
                    }
                    Action::Download(id, title, lang) => {
                        if self.selection != selection(mpv) {
                            return Err("Subtitle selection changed");
                        }
                        if self.files.len() >= 12 {
                            return Err("Subtitle limit reached");
                        }
                        Job::Download(id, title, lang)
                    }
                }
            }
            Some("episodes")
                if !path.contains("://") && mpv.get_property_i64("playlist-count") == Some(1) =>
            {
                Job::Episodes(std::path::absolute(path).map_err(|_| "Folder unavailable")?)
            }
            Some(kind @ ("local" | "search" | "gest" | "stremio")) => {
                self.cancel();
                self.selection = selection(mpv);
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
                            .and_then(|t| neon_core::subs::scorer::LangTag::parse(&t.lang))
                            .map(|tag| tag.base),
                        secondary: self.slot == 1,
                        fps: mpv.get_property_f64("container-fps"),
                    };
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
                } else {
                    return Err("Online subtitles disabled");
                }
            }
            _ => return Ok(()),
        };
        self.cancel();
        if !worker.send(WorkerTask::Discover { request, job }) {
            return Err("Busy · Try again");
        }
        self.request = Some(request);
        self.started = Some(Instant::now());
        self.ui_ticket = ticket;
        mpv.show_text("Loading…", 1000);
        Ok(())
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
        self.cancel();
        match result? {
            Answer::Choices(choices) => {
                let episodes = choices
                    .first()
                    .is_some_and(|c| matches!(c.action, Action::Append(_)));
                if !episodes && self.selection != selection(mpv) {
                    return Ok(None);
                }
                let labels: Vec<_> = choices.iter().map(|c| &c.label).collect();
                let commits: Vec<_> = choices
                    .iter()
                    .map(|c| match &c.action {
                        Action::Append(_) | Action::Download(..) => true,
                        Action::Public(task) => matches!(task.as_ref(), public::Task::Fetch { .. }),
                    })
                    .collect();
                publish(
                    mpv,
                    "user-data/neon/finder",
                    &json!({"generation":generation,"request":request,"items":labels,"episodes":episodes,"prompt":self.prompt,"ui_ticket":ticket,"commits":commits}),
                );
                self.request = Some(request);
                self.ui_ticket = ticket;
                self.choices = choices;
                Ok(None)
            }
            Answer::Subtitle(file) => {
                if self.selection != selection(mpv) {
                    return Err("Subtitle selection changed");
                }
                let old = subs_ctrl::parse_track_list(mpv).2;
                if let Some(hash) = file.content_id
                    && let Some((id, _)) = self.files.iter().find(|(id, loaded)| {
                        loaded.content_id == Some(hash)
                            && old.iter().any(|track| track.external && track.id == *id)
                    })
                {
                    if self.selection[1 - self.slot] == Some(*id) {
                        return Err("Already selected in the other slot");
                    }
                    return Ok(Some((self.slot, *id)));
                }
                let path = file.path.to_str().ok_or("Invalid filename")?;
                let mut cmd = vec!["sub-add", path, "auto"];
                if file.online {
                    cmd.extend([file.title.as_str(), file.lang.as_str()])
                }
                if mpv.command(&cmd) < 0 {
                    return Err("Could not load subtitles");
                }
                let new: Vec<_> = subs_ctrl::parse_track_list(mpv)
                    .2
                    .into_iter()
                    .filter(|t| t.external && !old.iter().any(|o| o.id == t.id))
                    .collect();
                let [track] = new.as_slice() else {
                    return Err("Check subtitle tracks");
                };
                if file.online {
                    self.files.push((track.id, file))
                }
                Ok(Some((self.slot, track.id)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert!(run(Job::Local(PathBuf::from(value))).is_err());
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
        let result = following(&folder.join("Frieren - 01.mkv"));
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
        ]);
        let mut finder = Finder::new(false, &["en".into()]);
        finder.request = Some(7);
        finder.slot = 0;
        finder.selection = selection(mock.handle());
        mock.set_prop("sid", "2");
        let choice = Answer::Choices(vec![Choice {
            label: "EN · Dialogue · better".into(),
            action: Action::Download(99, "Better".into(), "en".into()),
        }]);
        assert!(
            finder
                .finish(mock.handle(), 1, 7, Ok(choice))
                .unwrap()
                .is_none()
        );
        assert_eq!(mock.prop("sid").as_deref(), Some("2"));

        finder.request = Some(8);
        finder.selection = [Some(1), None];
        let tmp = std::env::temp_dir().join(format!("neon-x45-{}.srt", std::process::id()));
        std::fs::write(&tmp, "1\n00:00:00,000 --> 00:00:01,000\nLate\n").unwrap();
        let file = File {
            path: tmp,
            online: true,
            content_id: None,
            source: "test",
            title: "Late".into(),
            lang: "en".into(),
        };
        let err = finder
            .finish(mock.handle(), 1, 8, Ok(Answer::Subtitle(file)))
            .unwrap_err();
        assert_eq!(err, "Subtitle selection changed");
        assert_eq!(mock.prop("sid").as_deref(), Some("2"));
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
        let choices = following(&folder.join("Show - 01.mkv")).unwrap();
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
