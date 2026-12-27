# Neon

**mpv, made personal.**

[![Release](https://img.shields.io/github/v/release/EithonX/mpv-neon?include_prereleases&sort=semver&style=flat-square&color=ff8232)](https://github.com/EithonX/mpv-neon/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/EithonX/mpv-neon/ci.yml?branch=main&style=flat-square)](https://github.com/EithonX/mpv-neon/actions/workflows/ci.yml)

An mpv distribution for Windows, Linux and macOS with adaptive picture processing, language-aware subtitles and native preferences.

## Install

Neon is currently in beta.

**Windows** · PowerShell

```powershell
$env:NEON_CHANNEL = "beta"; irm https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.ps1 | iex
```

**Linux / macOS** · mpv 0.42+, FFmpeg, Python 3 (Linux x86_64, glibc 2.39+)

```sh
curl -fsSL https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.sh | bash -s -- --beta
```

Prefer to inspect the installer first? [PowerShell](scripts/install.ps1) · [Shell](scripts/install.sh) · [Release archives](https://github.com/EithonX/mpv-neon/releases)

## Watch your way

- Adaptive picture processing with measured GPU limits.
- Language-aware audio and subtitles, inline online search and track continuity.
- Local history, saved moments, source-labelled skips and precise playback tools.
- Native preferences, diagnostic tools and reversible updates.

Right-click or press `Shift+F10` in the player to explore. Run `neon settings` to make it yours.

```sh
neon open
neon settings
neon check
```

No account, usage tracking or resident daemon. Online metadata features are optional.

[User guide](docs/guide.md) · [Contributing](CONTRIBUTING.md) · [Architecture](ARCHITECTURE.md) · [Security](SECURITY.md) · [GPL-3.0](LICENSE)
