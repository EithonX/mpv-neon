# Neon

Neon is a self-tuning mpv 0.42+ media player distribution built around a native Rust C-plugin, a single-binary Rust CLI manager, and a minimal ASS cinema UI.

It is engineered to preserve creator intent on movies, series, and anime without manual shader tuning. Playback runs smoothly on integrated laptops (8 GB RAM, Intel Iris Xe) and scales automatically to discrete GPUs and Apple Silicon across Windows, Linux, and macOS.

## Design Goals

- **Creator intent first:** No global debanding that erases film grain, no forced SDR overrides that break HDR displays, and no luma upscalers wasted on 1:1 native resolution playback.
- **Self-tuning performance:** A 3-second real headless mpv benchmark (`neon calibrate`) measures your GPU tier, and the runtime governor steps down shaders automatically if frames drop or when running on battery.
- **Zero-friction setup:** One bootstrap command installs `neon`, provisions pinned shaders, fonts, companion scripts (and Windows runtime binaries: `mpv`, `ffmpeg`, `yt-dlp`, `deno`) with SHA-256 verification, calibrates your hardware, and writes deterministic mpv config files.
- **Safe updates and rollbacks:** Every install or update stages into a snapshot directory, keeps the last 3 snapshots, and preserves your `neon.toml`, `user.conf`, `user-input.conf`, `watch-history`, and `neon-state.json`.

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
| `neon install [--tier <auto\|lite\|balanced\|high>] [--preset <default\|potplayer>] [--bundle-dir <path>] [--offline] [--skip-binaries] [--skip-calibrate]` | Install Neon plugin, UI, pinned assets, and Windows runtime binaries, then calibrate and register |
| `neon update [--channel <stable\|beta>] [--offline]` | Self-update Neon binary, plugin, UI, and managed assets with automatic rollback snapshots |
| `neon rollback [snapshot]` | Restore the latest or named working snapshot without touching user overrides |
| `neon calibrate` | Run the 3-second headless mpv shader benchmark and update `calibrated_tier` in `neon.toml` |
| `neon apply` | Recompile `mpv.conf`, `input.conf`, and `script-opts/*.conf` from `neon.toml` |
| `neon preset <default\|potplayer>` | Switch between Neon default and PotPlayer-style keybindings and re-apply |
| `neon doctor [--json\|--markdown]` | Inspect mpv version, GPU/RAM, plugin, shaders, fonts, `ffmpeg`, `yt-dlp`, `deno`, and config syntax |
| `neon register` | Register Windows file associations and `neon-update.bat` / `neon-uninstall.bat` shims |
| `neon uninstall [--purge-user]` | Remove Neon-managed files (keep user overrides unless `--purge-user` is passed) |

Pass `--dir <path>` before any subcommand to target a custom install directory.

## Core Keybindings

| Key | Action |
| :--- | :--- |
| `Right click` | Open or close the Neon cascading menu (PotPlayer preset: double right-click toggles fullscreen) |
| `Left click` | Click active Skip pill or Continue Watching row, otherwise toggle pause |
| `Left` / `Right` | Seek -5s / +5s |
| `Ctrl+Left` / `Ctrl+Right` | Seek -30s / +30s |
| `Shift+Left` / `Shift+Right` | Seek -1m 25s / +1m 25s |
| `Alt+Left` / `Alt+Right` | Seek -1s / +1s exact |
| `z` / `x` / `c` | Toggle saved fast speed (`z`), speed -0.1x (`x`), speed +0.1x (`c`), `Backspace` resets to 1.0x |
| `Tab` | Jump past an active Intro/Outro/Recap skip pill |
| `Ctrl+F` | Open subtitle dialogue search across active tracks |
| `b` | Toggle debanding override for the current file |
| `\` (hold) | Hold for live A/B shader comparison (original vs. active stack) |
| `Ctrl+i` | Toggle the compact Render Telemetry HUD |
| `Ctrl+l` | Cycle Smart Subtitle mode (Primary, Dual, Off) |
| `Ctrl+Shift+C` | Export lossless A-B loop clip via `ffmpeg` |

Switch to PotPlayer-familiar bindings (`a` audio menu, `l` subtitles menu, `h` chapters menu, `L` cycle sub, double right-click fullscreen) at any time with `neon preset potplayer`.

## Configuration and Overrides

Neon compiles `mpv.conf` and `input.conf` deterministically from `neon.toml`. To add personal tweaks that survive every `neon apply` and `neon update`, place them in:

- `user.conf` (included at the end of `mpv.conf`)
- `user-input.conf` (appended to the end of `input.conf`)

## Documentation

- [DESIGN.md](DESIGN.md): Visual tokens, contrast rules, typography, and UI restraint guidelines.
- [ARCHITECTURE.md](ARCHITECTURE.md): Workspace crates, mpv C-plugin ABI, governor state machine, and CI automation.
- [CONTRIBUTING.md](CONTRIBUTING.md): Development workflow, local verification gates, and coding rules.
- [SECURITY.md](SECURITY.md): Security policy, SHA-256 verification, and vulnerability reporting.

## License

Neon is licensed under the GNU General Public License v3.0. See [LICENSE](LICENSE).
