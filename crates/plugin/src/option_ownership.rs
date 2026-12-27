use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::{mpv_abi::MpvHandle, state_io};

const KEYS: &[&str] = &[
    "scale",
    "cscale",
    "dscale",
    "linear-downscaling",
    "deband",
    "glsl-shaders",
    "video-sync",
    "tscale",
    "interpolation",
    "sub-visibility",
    "secondary-sub-visibility",
];
const LIMIT: u64 = 1024 * 1024;

#[derive(Default)]
pub(crate) struct UserOptions {
    keys: BTreeSet<&'static str>,
    uncertain: bool,
}

fn owned_key(key: &str) -> Option<&'static str> {
    let key = key.strip_prefix("no-").unwrap_or(key);
    if key == "glsl-shader" || key.starts_with("glsl-shaders-") {
        return Some("glsl-shaders");
    }
    KEYS.iter().copied().find(|name| *name == key)
}

fn value(input: &str) -> Option<&str> {
    let input = input.trim_start().strip_prefix('=')?.trim_start();
    let trailing = |s: &str| s.trim().is_empty() || s.trim_start().starts_with('#');
    if let Some(mark @ ('\'' | '"')) = input.chars().next() {
        let (body, rest) = input[1..].split_once(mark)?;
        trailing(rest).then_some(body)
    } else if let Some(rest) = input.strip_prefix('%') {
        let (size, body) = rest.split_once('%')?;
        let size = size.parse::<usize>().ok()?;
        let (body, rest) = body.split_at_checked(size)?;
        trailing(rest).then_some(body)
    } else {
        Some(input.split('#').next()?.trim())
    }
}

struct Scan<'a> {
    mpv: &'a MpvHandle,
    result: UserOptions,
    visited: BTreeSet<PathBuf>,
    profiles: BTreeSet<String>,
    profile_list: Option<serde_json::Value>,
    bytes: u64,
}

impl UserOptions {
    pub(crate) fn load(mpv: &MpvHandle, dir: &Path) -> Self {
        let mut scan = Scan {
            mpv,
            result: Self::default(),
            visited: BTreeSet::new(),
            profiles: BTreeSet::new(),
            profile_list: mpv.get_property_json("profile-list"),
            bytes: 0,
        };
        scan.file(&dir.join("user.conf"));
        let conditional: Vec<String> = scan
            .profile_list
            .as_ref()
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|profile| {
                let name = profile.get("name")?.as_str()?;
                (profile.get("profile-cond").is_some()
                    || name.starts_with("extension.")
                    || name.starts_with("protocol."))
                .then(|| name.to_owned())
            })
            .collect();
        for name in conditional {
            scan.profile(&name);
        }
        scan.result
    }

    pub(crate) fn contains(&self, key: &str) -> bool {
        owned_key(key).is_some_and(|key| self.uncertain || self.keys.contains(key))
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        KEYS.iter()
            .filter(|key| self.contains(key))
            .map(|key| (*key).to_owned())
            .collect()
    }

    pub(crate) fn uncertain(&self) -> bool {
        self.uncertain
    }
}

impl Scan<'_> {
    fn file(&mut self, path: &Path) {
        if self.visited.len() >= 32 || self.bytes >= LIMIT {
            self.result.uncertain = true;
            return;
        }
        let path = match path.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                self.result.uncertain = true;
                return;
            }
        };
        if !self.visited.insert(path.clone()) {
            return;
        }
        let text = match state_io::read_text(&path, LIMIT - self.bytes) {
            Ok(text) => text,
            Err(_) => {
                self.result.uncertain = true;
                return;
            }
        };
        self.bytes += text.len() as u64;
        let mut default = true;
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.trim_start();
            if let Some(profile) = line.strip_prefix('[') {
                if let Some((name, _)) = profile.split_once(']') {
                    default = name == "default";
                    if !default
                        && self
                            .profile_list
                            .as_ref()
                            .and_then(|v| v.as_array())
                            .is_none()
                    {
                        self.result.uncertain = true;
                    }
                } else {
                    self.result.uncertain = true;
                }
                continue;
            }
            if !default || line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line = line.strip_prefix("--").unwrap_or(line);
            let end = line
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
                .unwrap_or(line.len());
            let (key, rest) = line.split_at(end);
            if let Some(key) = owned_key(key) {
                self.result.keys.insert(key);
            } else if matches!(key, "include" | "profile") {
                if let Some(value) = value(rest) {
                    self.option(key, value);
                } else {
                    self.result.uncertain = true;
                }
            }
        }
    }

    fn option(&mut self, key: &str, value: &str) {
        if let Some(key) = owned_key(key) {
            self.result.keys.insert(key);
        } else if key == "profile" {
            for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                self.profile(name);
            }
        } else if key == "include" {
            let Some(path) = self.mpv.expand_path(value) else {
                self.result.uncertain = true;
                return;
            };
            if path.contains("://") {
                self.result.uncertain = true;
                return;
            }
            self.file(Path::new(&path));
        }
    }

    fn profile(&mut self, name: &str) {
        if self.profiles.contains(name) {
            return;
        }
        if self.profiles.len() >= 64 {
            self.result.uncertain = true;
            return;
        }
        self.profiles.insert(name.to_owned());
        let Some(options) = self
            .profile_list
            .as_ref()
            .and_then(|v| v.as_array())
            .and_then(|profiles| {
                profiles
                    .iter()
                    .find(|p| p.get("name").and_then(|v| v.as_str()) == Some(name))
            })
            .and_then(|p| p.get("options"))
            .and_then(|v| v.as_array())
            .cloned()
        else {
            self.result.uncertain = true;
            return;
        };
        for option in options {
            if let (Some(key), Some(value)) = (
                option.get("key").and_then(|v| v.as_str()),
                option.get("value").and_then(|v| v.as_str()),
            ) {
                self.option(key, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn include_paths_with_comments_and_byte_lengths_are_unambiguous() {
        assert_eq!(value(" = 'a#b.conf' # comment"), Some("a#b.conf"));
        assert_eq!(value("=%4%éab # comment"), Some("éab"));
        assert_eq!(value("=%1%é # invalid length"), None);
        assert_eq!(value("='bad"), None);
        assert_eq!(value("=file.conf # comment"), Some("file.conf"));
        assert_eq!(owned_key("no-deband"), Some("deband"));
        assert_eq!(owned_key("glsl-shader"), Some("glsl-shaders"));
        assert_eq!(owned_key("glsl-shaders-clr"), Some("glsl-shaders"));
        assert_eq!(owned_key("deband-grain"), None);
        assert_eq!(owned_key("sub-visibility"), Some("sub-visibility"));
    }
}
