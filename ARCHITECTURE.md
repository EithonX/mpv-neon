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
- `quality.rs`: Content and display geometry classification, codec-aware BPP analysis, and quality-plan selection.
- `workload.rs`: Measured shader qualification bound to source and output geometry, cadence, renderer API, surface format, device and shader fingerprints.
- `governor.rs`: Closed-loop frame-drop and AC/battery hysteresis state machine that steps down shader load before visible stutter occurs and avoids rapid oscillation.
- `subs/`: Dub-aware and Smart Dual subtitle track scoring with session learning, plus SRT/ASS/VTT parsing, tag stripping, and fast substring/token search.
- `cache.rs`: Three-band RAM-aware network cache sizing scaling from low-memory laptops up to 32+ GB workstations (strictly RAM-bounded, no disk spillover).
- `skip.rs`: Chapter pattern matcher, AniSkip response parser and strict SkipDB identity/duration parser.
- `acoustics.rs`: Reference, Night Cinema (`acompressor`), and Headphone Crossfeed (`bs2b`) lavfi filter chain builders.
- `title.rs`: Local basename and URL final-segment decoding without exposing token-like paths or query values.
- `history.rs`: Validated, bounded Neon local playback records and stable history identities.
- `manifest.rs`: Pinned upstream asset identities and profile requirements.

### `crates/plugin` (`neon-plugin`)

Compiles to a native mpv C-plugin (`cdylib`) exporting `mpv_open_cplugin`:

- **Zero-bindgen ABI (`mpv_abi.rs`):** Resolves `mpv_*` symbols via `pfn_mpv_*` function pointers on Windows and `dlsym` on Unix, wrapped in `std::panic::catch_unwind` at the C boundary.
- **Native probes (`power.rs`, shared `power_source.rs`):** Power and memory observations through Windows APIs, Linux sysfs/procfs, and macOS IOKit, sysctl and Mach VM statistics.
- **Debounced preferences (`prefs.rs`):** Persists volume and fast-speed toggle (`z`) via atomic temp-file writes.
- **Saved moments:** Local file identity, edition and duration gate versioned persistent positions. Explicit edits use a private atomic store; private sessions bypass it.
- **Subtitle discovery:** Requests bind to the current media, audio and subtitle identities. Validated downloads join the ordinary track selector, retain provider labels and can be detached without deleting user files.
- **Network buffer:** Optional validated range reader with bounded disk ownership and speculative read-ahead. Credential-bearing or otherwise ineligible URLs stay with native mpv.
- **Segment navigation:** A revisioned, source-labelled catalog tracks chapter changes and validated community results for the active media generation. Clicks bind to the displayed interval and revision; Tab still accepts the current active segment. Remote ranges never auto-skip, and explicit reload/reconnect positioning takes precedence over automatic chapter skips.
- **Background workers (`worker.rs`):** Independent metadata, subtitle extraction, clip export and discovery queues run off the mpv event thread. URL titles are parsed locally; explicit AniList, AniSkip and SkipDB lookups use bounded HTTP requests. A bounded event drain and an ephemeral live-media identity (path, playlist entry and edition where available) prevent old-load results and periodic playback effects from applying while mpv's lifecycle events catch up. Independent clip completions and idle maintenance remain deliverable. Native per-file property restoration runs under mpv's synchronous after-end hook, after file-local option backups are released and before the next file can set its own; persistence and worker teardown run after the hook is acknowledged.
- **UI state bridge (`state.rs`):** Publishes live telemetry JSON to `user-data/neon/*` properties consumed by `ui/neon_ui/`.

### `crates/cli` (`neon-cli`)

Native manager binary (`neon` / `neon.exe`) handling lifecycle management:

- **Hardware detection (`hardware.rs`):** Detects CPU features for `x86_64-v3` builds, GPU vendor/tier, total RAM, and OS paths.
- **Playback calibration (`calibrate.rs`):** Measures frame deadlines and shader activation on the local GPU, separately qualifying applicable operations. An incomplete measurement does not replace a saved calibration.
- **Native preferences (`settings_window.rs`):** Reviewable settings drafts, configuration files and measured workload details in a native desktop window.
- **Launch and health checks (`launch.rs`, `check.rs`):** Verify installation integrity, selected runtime and generated configuration; explicitly separate release status from runtime diagnostics.
- **Safe provisioning (`provision.rs`):** Downloads grouped by URL, mandatory SHA-256 verification against `manifest.json`, and safe `.zip`/`.7z` extraction that rejects `../` traversal, absolute paths, symlinks, and archives exceeding 512 MiB.
- **Update recovery (`atomic.rs`)** uses a manager lock, a separate staging tree and per-item renames with reverse-order recovery. Three completed snapshots are retained after successful updates. CLI and runtime files are included. An interrupted process can require manual recovery.
- **Diagnostics (`doctor.rs`):** Checks mpv version, plugin presence, shaders, fonts, `yt-dlp`, and `deno`, outputting a table, JSON, or Markdown report.

## Automation and Release Model

GitHub Actions runs the cross-platform checks and release pipeline:

- `ci.yml`: Linux, Rust 1.93 MSRV, Windows and macOS checks; actual native Settings smoke with retained visual evidence. Apple Silicon runs macOS tests while Intel is checked separately in the CI job.
- `e2e.yml`: Actual mpv playback, input, local provider and software-rendered OSD journeys over generated media.
- `release.yml`: Packages Linux, Windows and distinct native Apple Silicon and Intel builds from one verified commit; verifies the archives and `SHA256SUMS.txt`, attests the candidate and checks uploaded bytes before publication.
- `upstream-sync.yml`: Scheduled weekly check (`scripts/sync_upstream.py`) that opens a PR for eligible upstream releases and missing hashes. Updates require a reviewed pull request.
