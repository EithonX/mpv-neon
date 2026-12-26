# Neon Architecture

Neon is organized as a Rust 2024 Cargo workspace with three crates, a Lua presentation layer and platform installers.

## Workspace Layout

```text
neon/
├── crates/
│   ├── core/      # Domain logic and configuration
│   ├── plugin/    # Native mpv C-plugin (cdylib: neon.dll / libneon.so / libneon.dylib)
│   └── cli/       # Single-binary manager (neon.exe / neon)
├── ui/neon_ui/    # Thin ASS Lua UI (presentation and input routing only)
├── scripts/       # Install bootstrappers and CI verification scripts
└── manifest.json  # Pinned upstream shaders, scripts, fonts, and SHA-256 digests
```

## Crate Responsibilities

### `crates/core` (`neon-core`)

Contains domain logic and configuration, independent of the mpv ABI:

- `config/`: `neon.toml` schema, validation, keybind presets (`default` and `potplayer`), and deterministic generation of `mpv.conf`, `input.conf`, and `script-opts`.
- `quality.rs`: Bits-per-pixel (BPP) compression analyzer with codec efficiency factors (AV1, HEVC, VP9, H.264), content classification (anime vs. live action, HDR vs. SDR), and tier-gated shader stack selection.
- `governor.rs`: Closed-loop frame-drop and AC/battery hysteresis state machine that steps down shader load before visible stutter occurs and avoids rapid oscillation.
- `subs/`: Dub-aware and Smart Dual subtitle track scoring with session learning, plus SRT/ASS/VTT parsing, tag stripping, and fast substring/token search.
- `cache.rs`: Three-band RAM-aware network cache sizing scaling from low-memory laptops up to 32+ GB workstations (strictly RAM-bounded, no disk spillover).
- `skip.rs`: Chapter pattern matcher, AniSkip response parser and strict SkipDB identity/duration parser.
- `acoustics.rs`: Reference, Night Cinema (`acompressor`), and Headphone Crossfeed (`bs2b`) lavfi filter chain builders.
- `title.rs`: HTTP `Content-Disposition` RFC 5987 and UTF-8 filename decoder.
- `history.rs`: mpv `watch-history` JSONL parser for the Continue Watching hub.
- `manifest.rs`: `manifest.json` schema and hardware-tier asset filtering.

### `crates/plugin` (`neon-plugin`)

Compiles to a native mpv C-plugin (`cdylib`) exporting `mpv_open_cplugin`:

- **Zero-bindgen ABI (`mpv_abi.rs`):** Resolves `mpv_*` symbols via `pfn_mpv_*` function pointers on Windows and `dlsym` on Unix, wrapped in `std::panic::catch_unwind` at the C boundary.
- **Native probes (`power.rs`):** Reads AC/battery state and total physical RAM directly from OS APIs (`GetSystemPowerStatus` / `GlobalMemoryStatusEx` on Windows, `/sys/class/power_supply` and `/proc/meminfo` on Linux, `pmset` / `sysctl` on macOS).
- **Debounced preferences (`prefs.rs`):** Persists volume and fast-speed toggle (`z`) via atomic temp-file writes.
- **Saved moments:** Local file identity, edition and duration gate versioned persistent positions. Explicit edits use a private atomic store; private sessions bypass it.
- **Subtitle discovery:** Request- and slot-bound title and release candidates stay in the ordinary track selector. Only validated downloads attach; errors retain candidates where selection remains unchanged.
- **Segment navigation:** A revisioned, source-labelled catalog tracks chapter changes and validated community results for the active media generation. Remote ranges never auto-skip.
- **Background workers (`worker.rs`):** Independent metadata, subtitle extraction, clip export and discovery queues run off the mpv event thread. URL titles are parsed locally; AniSkip and explicitly requested SkipDB lookups use bounded HTTP requests.
- **UI state bridge (`state.rs`):** Publishes live telemetry JSON to `user-data/neon/*` properties consumed by `ui/neon_ui/`.

### `crates/cli` (`neon-cli`)

Native manager binary (`neon` / `neon.exe`) handling lifecycle management:

- **Hardware detection (`hardware.rs`):** Detects CPU features for `x86_64-v3` builds, GPU vendor/tier, total RAM, and OS paths.
- **Playback calibration (`calibrate.rs`):** Measures frame deadlines and shader activation on the local GPU. An incomplete measurement does not replace a saved calibration.
- **Safe provisioning (`provision.rs`):** Downloads grouped by URL, mandatory SHA-256 verification against `manifest.json`, and safe `.zip`/`.7z` extraction that rejects `../` traversal, absolute paths, symlinks, and archives exceeding 512 MiB.
- **Update recovery (`atomic.rs`)** uses a manager lock, a separate staging tree and per-item renames with reverse-order recovery. Three completed snapshots are retained after successful updates. CLI and runtime files are included. An interrupted process can require manual recovery.
- **Diagnostics (`doctor.rs`):** Checks mpv version, plugin presence, shaders, fonts, `yt-dlp`, and `deno`, outputting a table, JSON, or Markdown report.

## Automation and Release Model

GitHub Actions runs the cross-platform checks and release pipeline:

- `ci.yml`: Runs Linux checks (workflow validation, fmt, clippy, unit tests, Lua 5.2 syntax and UI smoke, manifest check, hygiene check, headless E2E), Rust 1.93 MSRV verification, Windows tests + PE export verification, and combined Apple Silicon + Intel macOS checks on a single macOS runner.
- `release.yml`: Handles both `v*` stable/prerelease tags and manually requested beta builds in a single pass without duplicate artifacts, building both macOS targets on one runner, generating `SHA256SUMS.txt`, and verifying the exact candidate before publishing.
- `upstream-sync.yml`: Scheduled weekly check (`scripts/sync_upstream.py`) that opens a PR for eligible upstream releases and missing hashes. Updates require a reviewed pull request.
