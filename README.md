# Neon

A self-tuning mpv 0.42+ distribution built around a native Rust C-plugin, a single-binary CLI manager, and a minimal ASS interface.

Neon selects shaders, debanding, and cache budgets at runtime from stream metadata, output resolution, hardware tier, and power state. It runs on Windows, Linux, and macOS across integrated GPUs, discrete GPUs, and Apple Silicon.

## Install

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/EithonX/neon/main/scripts/install.ps1 | iex
```

### Linux and macOS

```bash
curl -fsSL https://raw.githubusercontent.com/EithonX/neon/main/scripts/install.sh | bash
```

The bootstrapper downloads the pinned release binary for your platform, verifies its SHA-256 digest, provisions pinned shaders, fonts, companion scripts (and on Windows: `mpv`, `ffmpeg`, `yt-dlp`, `deno`), runs a 3-second headless mpv shader benchmark (`neon calibrate`), and compiles `mpv.conf` and `input.conf` from `neon.toml`.

## Commands

Pass `--dir <path>` before any subcommand to target a custom install directory.

| Command | Description |
| :--- | :--- |
| `neon install [--tier <auto\|lite\|balanced\|high>] [--preset <default\|potplayer>] [--bundle-dir <path>] [--offline] [--skip-binaries] [--skip-calibrate]` | Install plugin, UI, pinned assets, and Windows runtime binaries, then calibrate and register |
| `neon update [--channel <stable\|beta>] [--offline]` | Self-update binary, plugin, UI, and managed assets with automatic snapshot rollback |
| `neon rollback [snapshot]` | Restore the latest or named snapshot without touching user overrides |
| `neon calibrate` | Run the 3-second headless mpv shader benchmark and update `calibrated_tier` in `neon.toml` |
| `neon apply` | Recompile `mpv.conf`, `input.conf`, and `script-opts/*.conf` from `neon.toml` |
| `neon preset <default\|potplayer>` | Switch between `default` and `potplayer` keybindings and re-apply |
| `neon doctor [--json\|--markdown]` | Inspect mpv version, GPU/RAM, plugin, shaders, fonts, `ffmpeg`, `yt-dlp`, `deno`, and config syntax |
| `neon register` | Register Windows file associations and `neon-update.bat` / `neon-uninstall.bat` shims |
| `neon uninstall [--purge-user]` | Remove Neon-managed files (keeps user overrides unless `--purge-user` is passed) |

## Keybindings

Switch to PotPlayer-style bindings (`a` audio menu, `l` subtitles menu, `h` chapters menu, `L` cycle sub, double right-click fullscreen) at any time with `neon preset potplayer`.

| Key | Action |
| :--- | :--- |
| `Right click` | Open or close the cascading menu (in `potplayer` preset, double right-click toggles fullscreen) |
| `Left click` | Click active skip pill or Continue Watching row; otherwise toggle pause |
| `Left` / `Right` | Seek -5s / +5s |
| `Ctrl+Left` / `Ctrl+Right` | Seek -30s / +30s |
| `Shift+Left` / `Shift+Right` | Seek -1m 25s / +1m 25s |
| `Alt+Left` / `Alt+Right` | Seek -1s / +1s exact |
| `z` / `x` / `c` | Toggle saved fast speed (`z`), speed -0.1x (`x`), speed +0.1x (`c`), `Backspace` resets to 1.0x |
| `Tab` | Jump past an active Intro/Outro/Recap skip pill |
| `Ctrl+F` | Open subtitle dialogue search across active tracks |
| `b` | Toggle debanding override for the current file |
| `\` (hold) | Hold for live A/B shader comparison (original vs. active stack) |
| `Ctrl+i` | Toggle the Render Telemetry HUD |
| `Ctrl+l` | Cycle Smart Subtitle mode (Primary, Dual, Off) |
| `Ctrl+Shift+C` | Export lossless A-B loop clip via `ffmpeg` |

## Configuration and Overrides

`mpv.conf` and `input.conf` are generated deterministically from `neon.toml`. Put personal overrides in:

- `user.conf` (included at the end of `mpv.conf`)
- `user-input.conf` (appended to the end of `input.conf`)

Both files, along with `neon.toml`, `watch-history`, and `neon-state.json`, are preserved across updates and rollbacks (up to 3 snapshots retained).

## Documentation

- [DESIGN.md](DESIGN.md): Palette, typography, and overlay behavior.
- [ARCHITECTURE.md](ARCHITECTURE.md): Crate layout, mpv C-plugin ABI, governor state machine, and CI workflows.
- [CONTRIBUTING.md](CONTRIBUTING.md): Local checks and coding standards.
- [SECURITY.md](SECURITY.md): Asset verification and vulnerability reporting.

## License

GNU General Public License v3.0. See [LICENSE](LICENSE).
