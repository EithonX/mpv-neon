# Neon

[![CI](https://img.shields.io/github/actions/workflow/status/EithonX/mpv-neon/ci.yml?branch=main&style=flat-square&logo=githubactions&logoColor=white&label=ci&labelColor=18181b)](https://github.com/EithonX/mpv-neon/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/EithonX/mpv-neon?include_prereleases&sort=semver&style=flat-square&logo=github&logoColor=white&label=release&labelColor=18181b&color=ff8232)](https://github.com/EithonX/mpv-neon/releases)
[![Last commit](https://img.shields.io/github/last-commit/EithonX/mpv-neon?style=flat-square&logo=git&logoColor=white&label=commit&labelColor=18181b&color=3f3f46)](https://github.com/EithonX/mpv-neon/commits/main)
[![License](https://img.shields.io/github/license/EithonX/mpv-neon?style=flat-square&label=license&labelColor=18181b&color=3f3f46)](LICENSE)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-ff8232?style=flat-square&labelColor=18181b)](CONTRIBUTING.md)

mpv, configured properly and kept intact.

Neon ships as a Rust manager with native Settings, a native mpv C plugin, and a Lua menu overlay. It pairs signs with captions when you watch dubbed anime, scales shaders to your actual GPU, recovers dropped HTTP streams without losing your place, and updates atomically with rollback if anything goes wrong.

No Electron, no background daemon, no telemetry. Upstream mpv and ModernZ stay untouched.

## Install

Currently in beta, so you probably want the beta channel for now.

**Windows** (PowerShell, bundles mpv, FFmpeg, yt-dlp, and Deno):

```powershell
$env:NEON_CHANNEL = "beta"; irm https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.ps1 | iex
```

**Linux / macOS** (needs mpv 0.42+, FFmpeg, and Python 3 for beta; add yt-dlp and Deno if you stream):

```bash
curl -fsSL https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.sh | bash -s -- --beta
```

For stable releases (once published), omit the beta option. During setup, review the recommended preferences and use Up/Down and Enter to customize or install. Escape goes back; Ctrl+C cancels. Online chapter lookup is optional and off by default. Set `NEON_LANGUAGE` to `es`, `bn`, or `hi` for translated menus.

## Usage

Right-click in mpv for menus. `Tools > Session` shows what Neon actually applied vs. what you asked for.

```text
neon open [file]       launch mpv (--private, --safe, --disk-buffer, --online-previews)
neon settings          preferences, configuration files, and About
neon inspect file      preview picture and subtitles from local metadata
neon history           browse or resume local viewing history
neon status            inspect the local installation without network access
neon check / update    check or update the active channel
neon repair            restore managed files from the installed release
neon calibrate         measure playback capabilities
neon doctor --share    print a local diagnostic report (sends nothing)
```

## Contributing

PRs, bug reports, translations, and real-hardware playback notes are very welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) to run the local checks, or open an issue on [GitHub](https://github.com/EithonX/mpv-neon/issues).

---

[Guide](docs/guide.md) · [Design](DESIGN.md) · [Architecture](ARCHITECTURE.md) · [Security](SECURITY.md) · [GPL-3.0](LICENSE)
