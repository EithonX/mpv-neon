# Neon

A self-tuning mpv 0.42+ distribution built around a native Rust C-plugin, a single-binary CLI manager, and a minimal ASS interface.

Neon selects shaders, debanding, and cache budgets at runtime from stream metadata, output resolution, hardware tier, and power state. It runs on Windows, Linux, and macOS across integrated GPUs, discrete GPUs, and Apple Silicon.

## Install

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.ps1 | iex
```

For the beta channel:

```powershell
$env:NEON_CHANNEL = "beta"; irm https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.ps1 | iex
```

### Linux and macOS

```bash
curl -fsSL https://raw.githubusercontent.com/EithonX/mpv-neon/main/scripts/install.sh | bash
```

On Unix, install mpv 0.42+ and FFmpeg first. Install yt-dlp and Deno for online playback. The Windows installer adds the installation directory to your user `PATH` automatically, and the Unix installer places `neon` in `~/.local/bin`.

The bootstrapper downloads the current release binary for your platform, verifies its SHA-256 digest, provisions pinned shaders, fonts, companion scripts (and on Windows: `mpv`, `ffmpeg`, `yt-dlp`, `deno`), runs a 60-frame mpv benchmark per available tier (`neon calibrate`), and compiles `mpv.conf` and `input.conf` from `neon.toml`.

The Windows runtime source must publish a SHA-256 digest for each selected binary. On Unix these programs remain under your system package manager. Subtitle extraction accepts up to 8 MiB and has a 45-second FFmpeg deadline. Clip exports have a 180-second deadline and refuse to overwrite existing files.

## Commands

Pass `--dir <path>` before any subcommand to target a custom install directory.

| Command | Description |
| :--- | :--- |
| `neon install [--tier <auto\|lite\|balanced\|high>] [--preset <default\|potplayer>] [--channel <stable\|beta>] [--bundle-dir <path>] [--offline] [--skip-binaries] [--skip-calibrate]` | Install plugin, UI, pinned assets, and Windows runtime binaries, then calibrate and register |
| `neon update [--channel <stable\|beta>] [--offline\|--force]` | Update managed files. Offline mode recompiles configuration. Force bypasses download reuse |
| `neon open [paths...]` | Launch Neon in GUI mode with optional files or URLs |
| `neon rollback [snapshot]` | Restore the latest or named snapshot without touching user overrides |
| `neon calibrate` | Run the 60-frame mpv benchmark per available tier and update `calibrated_tier` in `neon.toml` |
| `neon apply` | Recompile `mpv.conf`, `input.conf`, and `script-opts/*.conf` from `neon.toml` |
| `neon preset <default\|potplayer>` | Switch between `default` and `potplayer` keybindings and re-apply |
| `neon doctor [--json\|--markdown]` | Inspect mpv version, GPU/RAM, plugin, shaders, fonts, `ffmpeg`, `yt-dlp`, `deno`, and config syntax |
| `neon register` | Register Neon as a desktop app (Start Menu shortcut and file associations on Windows, `.desktop` on Linux, `~/Applications/Neon.app` on macOS) |
| `neon uninstall [--purge-user]` | Remove Neon-managed files, snapshots, caches, Windows runtime binaries, desktop integration, User `PATH` entry, and the `neon` CLI binary (keeps `neon.toml`, user overrides, and history unless `--purge-user` is passed) |

## Keybindings

Switch to PotPlayer-style bindings (`a` audio menu, `l` subtitles menu, `h` chapters menu, `L` cycle sub, double right-click fullscreen) at any time with `neon preset potplayer`.

| Key | Action |
| :--- | :--- |
| `Right click` | Open or close the cascading menu (in `potplayer` preset, double right-click toggles fullscreen) |
| `Left click` | Click active skip pill or Continue Watching row; otherwise toggle pause |
| Double left click | Fullscreen on the default preset |
| Up / Down or wheel | Volume up / down by 2 |
| Page Up / Page Down | Next / previous chapter. Hold Shift to seek forward / back five minutes |
| Ctrl+Alt+Up / Down | Adjust audio delay by +100 / -100 ms |
| Ctrl+Alt+Left / Right | Adjust subtitle delay by -100 / +100 ms |
| Ctrl+Alt+Backspace | Reset both delays |
| Esc / q | Quit during playback |
| `Left` / `Right` | Seek -5s / +5s |
| `Ctrl+Left` / `Ctrl+Right` | Seek -30s / +30s |
| `Shift+Left` / `Shift+Right` | Seek -1m 25s / +1m 25s |
| `Alt+Left` / `Alt+Right` | Seek -1s / +1s exact |
| `z` / `x` / `c` | Toggle saved fast speed (`z`), speed -0.1x (`x`), speed +0.1x (`c`), `Backspace` resets to 1.0x |
| `Tab` | Jump past an active Intro/Outro/Recap skip pill |
| `Ctrl+F` | Open subtitle dialogue search on the active track |
| `b` | Toggle debanding override for the current file |
| `\` (hold) | Hold for live A/B shader comparison (original vs. active stack) |
| `Ctrl+i` | Toggle the Render Telemetry HUD |
| `Ctrl+l` | Cycle Smart Subtitle mode (Primary, Dual, Off) |
| `Ctrl+Shift+C` | Export lossless A-B loop clip via `ffmpeg` |

## Configuration and Overrides

`mpv.conf` and `input.conf` are generated deterministically from `neon.toml`. Put personal overrides in:

- `user.conf` (included before conditional profiles in `mpv.conf`)
- `user-input.conf` (appended to the end of `input.conf`)

Both files, along with `neon.toml`, `watch-history`, and `neon-state.json`, are preserved across updates and rollbacks (up to 3 snapshots retained).

The directories `scripts`, `script-opts`, `shaders` and `fonts` belong to Neon. Back up any additions before an online update. Close mpv and its helpers first. A rollback restores the CLI, plugin, managed config, version records and Windows runtime files from a completed snapshot. Keep the installation in the same location. Older snapshots without an inventory cannot be selected.

### Settings in neon.toml

Keep the top-level `schema_version` generated by the CLI. Run `neon apply` after edits.

| Section | Keys |
| --- | --- |
| hardware | tier, calibrated_tier, battery_guard, drop_governor |
| video | shader_mode, deband_mode, smooth_pans, icc_auto |
| audio | acoustics, alang, default_volume |
| subtitles | slang, smart_subs, default_mode, secondary_position, font, font_size |
| cache | enabled, network_only, ram_override_mib |
| skip | enabled, aniskip, auto_skip |
| ui | accent_color, idle_hub, hub_history, render_hud |
| input | preset |
| updates | channel |

## Documentation

- [DESIGN.md](DESIGN.md): Palette, typography, and overlay behavior.
- [ARCHITECTURE.md](ARCHITECTURE.md): Crate layout, mpv C-plugin ABI, governor state machine, and CI workflows.
- [CONTRIBUTING.md](CONTRIBUTING.md): Local checks and coding standards.
- [SECURITY.md](SECURITY.md): Asset verification and vulnerability reporting.

## License

GNU General Public License v3.0. See [LICENSE](LICENSE).
