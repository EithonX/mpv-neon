use crate::{BackgroundWorker, MpvHandle, WorkerTask, publish, subs_ctrl};
use neon_core::skip::parse_anime_episode;
use neon_core::subs::scorer::{SubTrack, TrackCoverage, TrackWording, extract_track_evidence};
use neon_core::title::{clean_local_basename, title_from_url};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

mod provider;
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

pub enum Job {
    Local(PathBuf),
    Episodes(PathBuf),
    Search(String, String),
    Download(u64, String, String),
}
pub struct File {
    path: PathBuf,
    online: bool,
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
                title: String::new(),
                lang: String::new(),
            }))
        }
    }
}
#[derive(Default)]
pub struct Finder {
    online: bool,
    selection: [Option<i64>; 2],
    request: Option<u64>,
    slot: usize,
    choices: Vec<Choice>,
    files: Vec<(i64, File)>,
}
impl Finder {
    pub fn new(private: bool) -> Self {
        Self {
            online: !private
                && std::env::var("NEON_OPENSUBTITLES_KEY").is_ok_and(|s| !s.trim().is_empty()),
            ..Default::default()
        }
    }
    pub fn cancel(&mut self) {
        self.request = None;
        self.choices.clear();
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
            let source = if self.files.iter().any(|(id, _)| *id == t.id) {
                "OpenSubtitles"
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
        let hint = self.online.then_some(hint).flatten();
        let episodes = local && video(Path::new(&path)) && parsed.is_some();
        publish(
            mpv,
            "user-data/neon/catalog",
            &json!({"generation":generation,"tracks":tracks,"online":self.online,"episodes":episodes,"hint":hint}),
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
        if self.request.is_some() && self.choices.is_empty() {
            return Err("Already searching");
        }
        let job = match args.get(2).map(String::as_str) {
            Some("pick") => {
                if value.parse().ok() != self.request || self.request.is_none() {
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
            Some(kind @ ("local" | "search")) => {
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
                    let release = media_name(&path).unwrap_or_default();
                    Job::Search(value.to_owned(), release)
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
        self.cancel();
        match result? {
            Answer::Choices(choices) => {
                let episodes = choices
                    .first()
                    .is_some_and(|c| matches!(c.action, Action::Append(_)));
                let labels: Vec<_> = choices.iter().map(|c| &c.label).collect();
                publish(
                    mpv,
                    "user-data/neon/finder",
                    &json!({"generation":generation,"request":request,"items":labels,"episodes":episodes}),
                );
                self.request = Some(request);
                self.choices = choices;
                Ok(None)
            }
            Answer::Subtitle(file) => {
                if self.selection != selection(mpv) {
                    return Err("Subtitle selection changed");
                }
                let old = subs_ctrl::parse_track_list(mpv).2;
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
}
