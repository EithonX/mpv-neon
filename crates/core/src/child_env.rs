use std::ffi::OsStr;
use std::process::Command;

const ALWAYS_STRIP: &[&str] = &[
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "NEON_HISTORY_RESUME",
];
const PROVIDERS: &[&str] = &[
    "NEON_OPENSUBTITLES_KEY",
    "NEON_OPENSUBTITLES_TOKEN",
    "NEON_SUBDL_KEY",
];

pub fn strip_secrets(command: &mut Command, provider_access: bool) {
    for key in ALWAYS_STRIP {
        command.env_remove(key);
    }
    if !provider_access {
        for key in PROVIDERS {
            command.env_remove(key);
        }
    }
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    strip_secrets(&mut command, false);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_access_is_the_only_secret_exception() {
        for provider_access in [false, true] {
            let mut child = Command::new("unused");
            for key in ALWAYS_STRIP.iter().chain(PROVIDERS) {
                child.env(key, "canary");
            }
            child.env("NEON_TEST_LOCALE", "canary-locale");
            strip_secrets(&mut child, provider_access);
            let env: std::collections::BTreeMap<_, _> = child.get_envs().collect();
            for key in ALWAYS_STRIP {
                assert_eq!(env[OsStr::new(key)], None);
            }
            for key in PROVIDERS {
                assert_eq!(
                    env[OsStr::new(key)],
                    provider_access.then_some(OsStr::new("canary"))
                );
            }
            assert_eq!(
                env[OsStr::new("NEON_TEST_LOCALE")],
                Some(OsStr::new("canary-locale"))
            );
        }
    }
}
