# Neon

Neon is a self-tuning mpv 0.42+ media player distribution built around a native Rust C-plugin, a single-binary Rust CLI manager, and a minimal ASS cinema UI.

It is engineered to preserve creator intent on movies, series, and anime without manual shader tuning. Playback runs smoothly on integrated laptops (8 GB RAM, Intel Iris Xe) and scales automatically to discrete GPUs and Apple Silicon across Windows, Linux, and macOS.

## Design Goals

- **Creator intent first:** No global debanding that erases film grain, no forced SDR overrides that break HDR displays, and no luma upscalers wasted on 1:1 native resolution playback.
- **Self-tuning performance:** A 3-second real headless mpv benchmark (`neon calibrate`) measures your GPU tier, and the runtime governor steps down shaders automatically if frames drop or when running on battery.
- **Zero-friction setup:** One bootstrap command installs `neon`, provisions pinned shaders, fonts, and companion scripts with SHA-256 verification, calibrates your hardware, and writes deterministic mpv config files.
- **Safe updates and rollbacks:** Every install or update stages into a snapshot directory, keeps the last 3 snapshots, and preserves your `neon.toml`, `user.conf`, `user-input.conf`, and `watch-history`.

## Quick Install

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/EithonX/neon/main/scripts/install.ps1 | iex
```

### Linux and macOS

```bash
curl -fsSL https://raw.githubusercontent.com/EithonX/neon/main/scripts/install.sh | bash
```

## CLI Commands

| Command | Description |
| :--- | :--- |
| `neon install` | Download pinned assets, calibrate hardware, compile config, and install plugin and UI |
| `neon update` | Update to the latest release (use `--beta` for nightly prereleases) with automatic rollback snapshots |
| `neon rollback` | Restore the previous working snapshot without touching user overrides |
| `neon calibrate` | Run the 3-second headless mpv shader benchmark and update your detected hardware tier |
| `neon apply` | Recompile `mpv.conf`, `input.conf`, and `script-opts` from `neon.toml` |
| `neon preset <default\|potplayer>` | Switch between Neon default and PotPlayer-style keybindings |
| `neon doctor [--json\|--markdown]` | Inspect mpv version, GPU/RAM, plugin, shaders, fonts, `yt-dlp`, and `deno` |
| `neon register` | Register Windows file associations and Start Menu shortcuts |
| `neon uninstall` | Remove Neon-managed files while keeping user overrides unless `--purge` is passed |

## Core Keybindings

| Key | Action |
| :--- | :--- |
| `Tab` | Open or close the Neon cascading menu |
| `Ctrl+F` | Open subtitle dialogue search across active tracks |
| `h` | Open the Continue Watching hub |
| `g` | Hold for live A/B shader comparison (original vs. active stack) |
| `Shift+G` | Toggle the compact Render Telemetry HUD |
| `z` | Toggle between 1.0x and saved fast playback speed |
| `Enter` | Jump past an active Intro/Outro skip pill |
| `Alt+a` | Cycle acoustic profiles (Reference, Night Cinema, Headphone Crossfeed) |

Switch to PotPlayer-familiar bindings at any time with `neon preset potplayer`.

## Configuration and Overrides

Neon compiles `mpv.conf` and `input.conf` deterministically from `neon.toml`. To add personal tweaks that survive every `neon apply` and `neon update`, place them in:

- `user.conf` (included at the end of `mpv.conf`)
- `user-input.conf` (included at the end of `input.conf`)

## Documentation

- [DESIGN.md](DESIGN.md): Visual tokens, contrast rules, typography, and UI restraint guidelines.
- [ARCHITECTURE.md](ARCHITECTURE.md): Workspace crates, mpv C-plugin ABI, governor state machine, and CI automation.
- [CONTRIBUTING.md](CONTRIBUTING.md): Development workflow, local verification gates, and coding rules.
- [SECURITY.md](SECURITY.md): Security policy, SHA-256 verification, and vulnerability reporting.

## License

Neon is licensed under the GNU General Public License v3.0. See [LICENSE](LICENSE).
