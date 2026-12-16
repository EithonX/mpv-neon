# Neon Architecture

Neon is organized as a Rust 2024 Cargo workspace with three crates, a thin Lua ASS presentation package, platform bootstrappers, and GitHub Actions workflows.

## Workspace Layout

```text
neon/
├── crates/
│   ├── core/      # Pure Rust domain logic (zero FFI, zero OS syscalls)
│   ├── plugin/    # Native mpv C-plugin (cdylib: neon.dll / libneon.so / libneon.dylib)
│   └── cli/       # Single-binary manager (neon.exe / neon)
├── ui/neon_ui/    # Thin ASS Lua UI (presentation and input routing only)
├── scripts/       # Install bootstrappers and CI verification scripts
└── manifest.json  # Pinned upstream shaders, scripts, fonts, and SHA-256 digests
```

## Crate Responsibilities

### `crates/core` (`neon-core`)

Contains deterministic decision logic with zero FFI or OS dependencies so every rule is unit-tested on any host:

- `config/`: `neon.toml` schema, validation, keybind presets (`default` and `potplayer`), and deterministic generation of `mpv.conf`, `input.conf`, and `script-opts`.
- `quality.rs`: Bits-per-pixel (BPP) compression analyzer with codec efficiency factors (AV1, HEVC, VP9, H.264), content classification (anime vs. live action, HDR vs. SDR), and tier-gated shader stack selection.
- `governor.rs`: Closed-loop frame-drop and AC/battery hysteresis state machine that steps down shader load before visible stutter occurs and avoids rapid oscillation.
- `subs/`: Dub-aware and Smart Dual subtitle track scoring with session learning, plus SRT/ASS/VTT parsing, tag stripping, and fast substring/token search.
- `cache.rs`: Three-band RAM-aware network cache sizing and disk spillover math scaling from low-memory laptops up to 32+ GB workstations.
- `skip.rs`: English/Japanese chapter pattern matcher and AniSkip API response parser.
- `acoustics.rs`: Reference, Night Cinema (`acompressor`), and Headphone Crossfeed (`bs2b`) lavfi filter chain builders.
- `title.rs`: HTTP `Content-Disposition` RFC 5987 and UTF-8 filename decoder.
- `history.rs`: mpv `watch-history` JSONL parser for the Continue Watching hub.
- `manifest.rs`: `manifest.json` schema and hardware-tier asset filtering.

### `crates/plugin` (`neon-plugin`)

Compiles to a native mpv C-plugin (`cdylib`) exporting `mpv_open_cplugin`:

- **Zero-bindgen ABI (`mpv_abi.rs`):** Resolves `mpv_*` symbols via `pfn_mpv_*` function pointers on Windows and `dlsym` on Unix, wrapped in `std::panic::catch_unwind` at the C boundary.
- **Native probes (`power.rs`):** Reads AC/battery state and total physical RAM directly from OS APIs (`GetSystemPowerStatus` / `GlobalMemoryStatusEx` on Windows, `/sys/class/power_supply` and `/proc/meminfo` on Linux, `pmset` / `sysctl` on macOS).
- **Debounced preferences (`prefs.rs`):** Persists volume and fast-speed toggle (`z`) via atomic temp-file writes.
- **Background workers (`worker.rs`):** Separate metadata, subtitle and clip queues run off the mpv event thread for `ureq` HTTP title probes (`Range: bytes=0-0`), AniSkip lookups, lossless FFmpeg A-B clip exports, and embedded/external subtitle extraction.
- **UI state bridge (`state.rs`):** Publishes live telemetry JSON to `user-data/neon/*` properties consumed by `ui/neon_ui/`.

### `crates/cli` (`neon-cli`)

Single static-friendly binary (`neon` / `neon.exe`) handling lifecycle management:

- **Hardware detection (`hardware.rs`):** Detects CPU features for `x86_64-v3` builds, GPU vendor/tier, total RAM, and OS paths.
- **Silicon calibration (`calibrate.rs`):** Runs a 60-frame mpv benchmark for each available tier against synthetic frames to select the sustainable shader tier.
- **Safe provisioning (`provision.rs`):** Downloads grouped by URL, mandatory SHA-256 verification against `manifest.json`, and safe `.zip`/`.7z` extraction that rejects `../` traversal, absolute paths, symlinks, and archives exceeding 512 MiB.
- **Update recovery (`atomic.rs`)** uses a manager lock, a separate staging tree and per-item renames with reverse-order recovery. Three completed snapshots are retained after successful updates. CLI and runtime files are included. An interrupted process can require manual recovery.
- **Diagnostics (`doctor.rs`):** Checks mpv version, plugin presence, shaders, fonts, `yt-dlp`, and `deno`, outputting a table, JSON, or Markdown report.

## Automation and Release Model

All builds and releases run in GitHub Actions:

- `ci.yml`: Runs `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, Lua 5.2 syntax checks, `scripts/hygiene_check.py`, and `scripts/e2e_smoke.py` on Linux. Windows builds check PE exports and writable sections with `scripts/verify_pe_exports.py`. Native Rust checks also run on Windows and Apple Silicon. Intel macOS is cross-built.
- `release.yml`: Triggered by `v*` tags; builds Windows (`x86_64`), Linux (`x86_64`), and macOS (`arm64` and `x86_64`) binaries and plugins, generates `SHA256SUMS.txt`, and publishes a GitHub Release.
- `nightly-beta.yml`: Builds prerelease artifacts on `main` for `neon update --channel beta`.
- `upstream-sync.yml`: Scheduled weekly check (`scripts/sync_upstream.py`) that opens a PR for eligible upstream releases and missing hashes. Pinned versions stay fixed.
