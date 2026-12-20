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
| `neon check` | Compare the selected channel with the installed release without installing it |
| `neon open [--private] [--safe] [paths...]` | Start the player. Private suppresses Neon history, preferences, chapter lookups and title requests. Safe also bypasses scripts and user configuration |
| `neon rollback [snapshot]` | Restore the latest or named snapshot without touching user overrides |
| `neon calibrate` | Run the 60-frame mpv benchmark per available tier and save the machine tier |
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
| `Ctrl+F` | Search dialogue. With two tracks selected, start on secondary and use Tab to switch |
| `b` | Toggle debanding override for the current file |
| `\` (hold) | Hold for live A/B shader comparison (original vs. active stack) |
| `Ctrl+i` | Toggle the Render Telemetry HUD |
| `Ctrl+l` | Cycle Smart Subtitle mode (Primary, Dual, Off) |
| `Ctrl+Shift+C` | Export the local A-B loop to MKV without re-encoding via `ffmpeg` |
| `Ctrl+Z` | Undo a skip within five seconds |
| `Ctrl+Shift+L` | Lock common playback controls. Hold Esc for 750 ms or use the shortcut again to release |
| `Ctrl+Shift+R` | Retry an interrupted direct stream after automatic attempts run out |

## Track selection and search

Select an occupied subtitle track to swap the two slots. Choosing None pins that slot off for the current file. Choosing a subtitle mode again returns both slots to automatic selection. Selecting a search result applies the current delay for that slot.

Right-click the subtitle button for the second track, audio for output devices, or playlist for chapters. Each subtitle slot has its own visibility and timing controls. **Load subtitle file** accepts an absolute path to an SRT, ASS, SSA or VTT file.

For an optional **Find subtitles** action, set `NEON_OPENSUBTITLES_KEY` in the player environment to your own OpenSubtitles API key. You can supply a bearer token through `NEON_OPENSUBTITLES_TOKEN` for downloads. Keep both out of config files and issue reports. Review the title, episode and language before submitting (for example `Frieren S01E04 | en`). Search sends those fields to OpenSubtitles. Release ranking runs locally. Choosing a result requests a temporary SRT and can use download quota. Private mode disables this integration.

When playing a single recognized local episode, **Playlist → More episodes** lists later episodes in the same folder and season. Queueing stops at the first gap or duplicate. Pick an individual release to append it.

Local text tracks can be searched across the file. For direct HTTP playback, Played searches up to 1,024 recently displayed text cues per slot in memory. The list clears when the file closes. Bitmap subtitles have no text index.

Clip export keeps audio, video, subtitles and attachments when compatible with Matroska. It starts near a keyframe. Publishing requires a filesystem with hard links. If a filename is taken, Neon appends a number.

## Configuration and Overrides

New installs use schema 2. Absent settings follow the release. Explicit values stay pinned even if they currently match a default. Machine calibration lives in `neon-calibration.json`. For an existing installation, preview `neon config migrate` first. Only an exact match to the bundled legacy template, after accounting for calibration, qualifies for automatic removal of default values. Other documents keep their values. Applying a migration rewrites formatting and snapshots the original.

```sh
neon config migrate --apply
neon config set subtitles.default_mode dual
neon config explain subtitles.default_mode
neon config reset subtitles.default_mode
neon config export preferences.toml
neon config import preferences.toml
```

Import previews the replacement. Add `--apply` to confirm. Run `neon config reference` for available keys, `neon config show` for effective settings or `neon config edit` to open the file. Set `EDITOR` to an executable path to choose an editor.

Interactive setup offers chapter lookup through Jikan and AniSkip. Choose Customize to disable it. Set `NEON_NONINTERACTIVE=1` for unattended setup. Unattended fresh installs leave lookup off. Local playback history excludes URLs. Private mode does not isolate third-party scripts or conceal playback from a media host.

The Playlist and Chapters menus open at the current item. Lists of 12 or more entries include a search action at the top. Press Home to reach it. Playlist search keeps the original order.

With chapter lookup enabled, choose **Chapters > Set AniSkip episode** and enter a MyAnimeList ID followed by the episode number, for example `52991 3`. The correction applies to the current load. Private mode hides this action. Local chapter boundaries take priority. Community timings always require a click or Tab, even with automatic local skipping enabled. An ending that leads directly to an explicitly named post-credits scene shows **Skip to post-credits scene**.

Single seekable HTTP(S) MKV and MP4 files with a known duration can retry after a premature ending. Three attempts use the same playlist entry after 2, 6 and 15 seconds. A new playlist entry cancels recovery. Expired links need a fresh URL. If the reported duration changes by a second or more, or a known file size changes, Neon pauses and cancels the resume seek. Neon can restore embedded subtitle selections made in its menu when the entry, known size, duration and track metadata still match. Explicit choices such as `--sid=no` take priority.

During a reconnect, **Tools** offers **Retry now** and **Cancel reconnect**. For matching files of known size, Neon restores subtitle timing, and checks the embedded audio track ID, language, title and codec before restoring the track and audio delay.

**Tools > Buffer** shows playable seconds at the current speed, incoming throughput, estimated demand, packet data and cache limits. Memory pressure reduces the RAM allowance. Growth requires three consecutive checks with enough headroom. Repeated stalls can raise mpv's rebuffer target to 4, 8 and 12 seconds of playback, capped by the estimated cache window. The target returns to normal after 90 seconds without a stall. Explicit command-line cache limits disable automatic sizing.

### Checking the signal

- **Video > Signal** shows the decoder, transfer, primaries, frame budget, pass timings and separate decoder and output drops. Two consecutive windows of output drops are required before reducing optional shaders. A low buffer or decoder drops suspend that decision.
- **Audio > Signal** shows input and output rates, channel counts, filters and sync. **Audio > Fine sync** adjusts delay in 10, 25 or 100 ms steps. Reset returns to zero.
- Switching devices pauses active audio. Neon also pauses if an explicitly selected device disappears from mpv's list. Automatic OS routing can change without notice. Check the output before resuming. Saved volume above 100% is capped at 100% on launch.
- Neon leaves its custom shaders off for unrecognized transfer functions, PQ, HLG, wide-gamut sources, quarter-turn rotation and still images. A configured shader list describes the request. The display and driver determine the final output.

`mpv.conf` and `input.conf` are generated deterministically from `neon.toml`. Put personal overrides in:

- `user.conf` (included before conditional profiles in `mpv.conf`)
- `user-input.conf` (appended to the end of `input.conf`)

Both override files are preserved across updates and rollbacks. Rollback also restores the saved settings from the selected snapshot.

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

## Calibration and cache testing

The 1280×720 benchmark requires a rendered image above 1664×936 on both axes. Smaller or unstable images leave the existing tier unchanged. New measurements use both median and 95th-percentile render time. The 24 fps benchmark excludes High at 32 ms p95 and Balanced at 36 ms p95. The HUD reports configured shader files. A configured file alone cannot confirm GPU execution.

On Linux, run `python3 scripts/reader_probe/check.py` with mpv 0.42, Rust, Cargo and FFmpeg. It builds a separate example plugin and plays synthetic MKV and MP4 files against a loopback HTTP server. The reader starts with a 64 KiB range and coalesces sequential reads up to 256 KiB. It checks each range and strong ETag before caching data in a 256 KiB temporary disk ring. The default player uses RAM. Tests cover interrupted reads, changed files, ignored ranges and access errors. Normal builds and releases exclude this experiment.

Run `python3 scripts/signal_smoke.py` for tagged SDR, PQ and HLG playback with stereo, 5.1 and 7.1 PCM. Run `python3 scripts/recovery_smoke.py` for a seven-second stall and a truncated response. Both use null outputs. Physical display and audio-device checks remain separate.

## Documentation

- [DESIGN.md](DESIGN.md): Palette, typography, and overlay behavior.
- [ARCHITECTURE.md](ARCHITECTURE.md): Crate layout, mpv C-plugin ABI, governor state machine, and CI workflows.
- [CONTRIBUTING.md](CONTRIBUTING.md): Local checks and coding standards.
- [SECURITY.md](SECURITY.md): Asset verification and vulnerability reporting.

## License

GNU General Public License v3.0. See [LICENSE](LICENSE).
