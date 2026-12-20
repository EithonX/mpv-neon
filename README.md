# Neon

Neon sets up mpv for Windows, Linux and macOS. It pairs signs with captions for dubbed anime, adjusts rendering to the hardware and retries interrupted direct streams.

**Windows x64** includes the player and playback tools. **Linux x64** and **macOS** use your installed mpv 0.42+ and FFmpeg.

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

Press **Enter** for the recommended setup, **L** for local chapters or **C** to choose languages, dual subtitles, history and controls. Use **Q** to cancel before installation. Set `NEON_REDUCED_MOTION=1` for plain progress output. Unix beta installation needs Python 3.

The installer checks the downloaded archive against the release checksum. Running the bootstrap script trusts the repository and publisher. A checksum from the same release detects corruption but cannot establish publisher identity independently.

Neon starts with a hardware estimate. Run `neon calibrate` for a visible GPU test, or set `NEON_CALIBRATE=1` before installation to request that test during setup. Keep the test window visible. Cancel with Esc to keep the previous tier.

The Windows runtime source must publish a SHA-256 digest for each selected binary. On Unix these programs remain under your system package manager. Subtitle extraction accepts up to 8 MiB and has a 45-second FFmpeg deadline. Clip exports have a 180-second deadline and refuse to overwrite existing files.

## Updates and support

Run `neon check` to check the active channel and `neon update` to install. For installs with a recorded release digest, opening Neon without media starts a background check when its 24-hour cache expires. A later launch shows an available update on the idle screen. Private and safe mode skip checks. Set `NEON_UPDATE_CHECK=0`, `NEON_OFFLINE=1` or `NEON_METERED=1` to suppress automatic checks. The offline flag also hides online subtitle search.

Use `neon doctor --share` for an issue report. It prints a local JSON summary with check names, outcomes, platform and basic hardware information. It sends nothing. Review ordinary doctor output before sharing it because it includes paths and diagnostic text.

Set `NEON_LANGUAGE` to `es` (Spanish), `bn` (Bengali) or `hi` (Hindi) for translated menus, skip prompts and signal labels. English remains the fallback. This choice is independent of audio and subtitle languages.

## Commands

Pass `--dir <path>` before any subcommand to target a custom install directory.

| Command | Description |
| :--- | :--- |
| `neon install [--tier <auto\|lite\|balanced\|high>] [--preset <default\|potplayer>] [--channel <stable\|beta>] [--bundle-dir <path>] [--offline] [--skip-binaries] [--skip-calibrate]` | Install plugin, UI, pinned assets, and Windows runtime binaries, then register desktop launchers |
| `neon update [--channel <stable\|beta>] [--offline\|--force]` | Update managed files. Offline mode recompiles configuration. Force bypasses download reuse |
| `neon check` | Compare the selected channel with the installed release without installing it |
| `neon open [--private] [--safe] [--disk-buffer] [--online-previews] [paths...]` | Start the player. Private suppresses Neon history, preferences, chapter lookups and title requests. Safe also bypasses scripts and user configuration |
| `neon rollback [snapshot]` | Restore the latest or named snapshot without touching user overrides |
| `neon calibrate` | Run the 60-frame mpv benchmark per available tier and save the machine tier |
| `neon apply` | Recompile `mpv.conf`, `input.conf`, and `script-opts/*.conf` from `neon.toml` |
| `neon preset <default\|potplayer>` | Switch between `default` and `potplayer` keybindings and re-apply |
| `neon doctor [--json\|--markdown\|--share]` | Inspect mpv version, GPU/RAM, plugin, shaders, fonts, `ffmpeg`, `yt-dlp`, `deno`, and config syntax |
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

Choose **Find subtitles** in either subtitle slot. The first two options work without an account or API key.

| Source | Try | What gets sent |
| --- | --- | --- |
| Stremio | `Frieren S01E04 \| en` or `Interstellar \| en` | Cinemeta gets the title. The OpenSubtitles add-on gets the selected IMDb ID and episode. Enter an IMDb ID directly to skip Cinemeta |
| Gestdown | `Breaking Bad S01E01 \| en` | Gestdown gets the title, then the selected show ID, season, episode and language |
| OpenSubtitles API | `Interstellar \| en` | OpenSubtitles gets the title, language and any episode numbers. Requires `NEON_OPENSUBTITLES_KEY`. Downloads can use `NEON_OPENSUBTITLES_TOKEN` and count against quota |

Check the suggested title before submitting. For a show, include the season. Pick a release to load its temporary SRT. Release matching stays local. With matching audio and subtitle languages, primary favors signs or forced tracks and secondary favors explicit dub captions. CC or SDH alone does not establish a dub match. Unlabeled tracks show **Type unknown**.

No automatic provider requests. Private mode, `NEON_OFFLINE=1` and `NEON_ONLINE_SUBS=0` hide online search. Disable individual sources with `NEON_STREMIO_SUBS=0`, `NEON_GESTDOWN=0` or by leaving the direct API key unset. Keep credentials out of settings and issue reports.

**Sync a line** by pausing at the start of the dialogue. Press Ctrl+F, find the line, then Shift+click it or press Shift+Enter. Only the chosen track's delay changes. The line must be within 30 seconds. Use **Undo timing** in that slot to revert.

**Check for drift** by marking three lines in order, at least a minute apart. Pause at each spoken line, find it with Ctrl+F, then Ctrl+click or press Ctrl+Enter. Review the three offsets before applying. A consistent delay works on either slot. Speed correction requires a single indexed local primary track because mpv shares subtitle speed between slots. Adding a second track releases it. **Undo sync** restores the previous timing. The subtitle file stays untouched.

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

Recommended setup enables missing chapter lookup through Jikan and AniSkip. Press L to disable this lookup. Set `NEON_NONINTERACTIVE=1` for unattended setup. Unattended fresh installs leave lookup off. Local playback history excludes URLs. Private mode does not isolate third-party scripts or conceal playback from a media host.

The Playlist and Chapters menus open at the current item. Lists of 12 or more entries include a search action at the top. Press Home to reach it. Playlist search keeps the original order.

With chapter lookup enabled, choose **Chapters > Set AniSkip episode** and enter a MyAnimeList ID followed by the episode number, for example `52991 3`. The correction applies to the current load. Private mode hides this action. Local chapter boundaries take priority. Community timings always require a click or Tab, even with automatic local skipping enabled. An ending that leads directly to an explicitly named post-credits scene shows **Skip to post-credits scene**.

Seekable HTTP(S) MKV and MP4 files with a known duration can retry after a premature ending, including in a playlist. With the default keep-open setting, Neon holds the current entry until the last 12 seconds. Up to three attempts use the same playlist entry after 2, 6 and 15 seconds. If Windows reports a lost connection or Linux loses a previously observed default IPv4 route, Neon can wait up to ten minutes without spending retries. No ping is sent. A reported HTTP 401, 403, 404, 410 or 429 during a failed reconnect stops automatic retries. When the status is unavailable, the normal retry limit applies. A new playlist entry cancels recovery. Expired links need a fresh URL. If the reported duration changes by a second or more, or a known file size changes, Neon pauses and cancels the resume seek. Neon can restore embedded subtitle selections made in its menu when the entry, known size, duration and track metadata still match. Explicit choices such as `--sid=no` take priority.

During a reconnect, **Tools** offers **Retry now** and **Cancel reconnect**. For matching files of known size, Neon restores subtitle timing, and checks the embedded audio track ID, language, title and codec before restoring the track and audio delay.

**Tools > Buffer** shows playable seconds at the current speed, incoming throughput, estimated demand, packet data and cache limits. Memory pressure reduces the RAM allowance. Growth requires three consecutive checks with enough headroom. Repeated stalls can raise mpv's rebuffer target to 4, 8 and 12 seconds of playback, capped by the estimated cache window. The target returns to normal after 90 seconds without a stall. Explicit command-line cache limits disable automatic sizing.

### Large direct files
Run `neon open --online-previews "https://example.org/movie.mkv"` for repeatable public links. This enables the disk reader and lets FFmpeg fetch a frame after a 150 ms hover while playback is healthy. Signed links and private sessions are excluded.


Try `neon open --disk-buffer "https://example.org/movie.mkv"` for one session. Use `neon config set cache.disk_buffer true` to keep it enabled or `neon config reset cache.disk_buffer` to return to RAM caching.

For direct HTTP(S) MKV and MP4 links, Neon uses the first MiB to verify byte ranges, file size and a strong ETag. It checks the validator on every subsequent range. The disk reader targets 90 seconds at the current playback speed including the RAM buffer. **Tools > Buffer** shows additional data on disk and the space limit.

The temporary file can grow to 1 GiB, capped at 10% of free space after reserving 2 GiB or 5% of the volume, whichever is greater. One player per user temp directory can use it. Slow writes reduce read-ahead. If storage fails midstream, the reader drops the file and serves requested blocks in memory. Closing the stream releases the temporary data once outstanding work stops.

Leave this off for single-use links. A failed range check can cause mpv to open the URL again. Private sessions, URLs with a query string or embedded credentials, custom HTTP headers and `NEON_METERED=1` bypass the reader. On Windows, metered, roaming or data-limit hints suspend extra disk read-ahead while requested reads continue. Set `NEON_METERED=0` to ignore these hints. For a one-time override on a configured installation, set `NEON_DISK_BUFFER=0`.

### Checking the signal

- **Video > Signal** shows the decoder, transfer, primaries, frame budget, pass timings and separate decoder and output drops. Two consecutive windows of output drops are required before reducing optional shaders. A low buffer or decoder drops suspend that decision. In Auto, a paused seek can restore one tier after 90 seconds of measured headroom on AC. Renewed rendering pressure cancels the trial. Neon allows one trial per file.
- Switching to battery keeps automatic quality active. Set `hardware.battery_guard` to `true` to cap the player at Lite and suspend smoothing on battery.
- **Audio > Signal** shows input and output rates, channel counts, filters and sync. **Audio > Fine sync** adjusts delay in 10, 25 or 100 ms steps. Reset returns to zero.
- **Audio > Output device > Request exclusive output** is available for PCM on WASAPI, CoreAudio, AudioUnit and PipeWire. Confirm to pause and request the device for this file. Other apps may go silent. Choose **Return to shared output** to release it. An invalid route at the follow-up check cancels the request. A request cannot prove bit-perfect output.
- Switching devices pauses active audio. Neon also pauses if an explicitly selected device disappears from mpv's list. Automatic OS routing can change without notice. Check the output before resuming. Saved volume above 100% is capped at 100% on launch.
- Neon leaves its custom shaders off for unrecognized transfer functions, PQ, HLG, wide-gamut sources, quarter-turn rotation and still images. A configured shader list describes the request. The display and driver determine the final output.

`mpv.conf` and `input.conf` are generated deterministically from `neon.toml`. Put personal overrides in:

- `user.conf` (included before conditional profiles in `mpv.conf`)
- `user-input.conf` (appended to the end of `input.conf`)

Both override files are preserved across updates and rollbacks. If you edited a generated file directly, `neon doctor` flags the change. Rebuilding saves the previous contents beside that file as `mpv.conf.saved-…` or `input.conf.saved-…`. Older files without a checksum get the same protection. Rollback also restores the saved settings from the selected snapshot.

The directories `scripts`, `script-opts`, `shaders` and `fonts` belong to Neon. Back up any additions before an online update. Close mpv and its helpers first. A rollback restores the CLI, plugin, managed config, version records and Windows runtime files from a completed snapshot. Keep the installation in the same location. Older snapshots without an inventory cannot be selected.

### Settings in neon.toml

Keep the top-level `schema_version`. Open `neon config edit` or use your own editor. On managed launches, `neon open` checks the resolved settings and `user-input.conf` and recompiles changed preferences offline. If `neon.toml` cannot be parsed, local files open in safe mode and your edits stay intact. Use `neon open --safe` to bypass the configuration or `neon apply` to see the error. Run `neon apply` before launching mpv directly.

| Section | Keys |
| --- | --- |
| hardware | tier, calibrated_tier, battery_guard, drop_governor |
| video | shader_mode, deband_mode, smooth_pans, icc_auto |
| audio | acoustics, alang, default_volume |
| subtitles | slang, smart_subs, default_mode, secondary_position, font, font_size |
| cache | enabled, network_only, ram_override_mib, disk_buffer |
| skip | enabled, aniskip, auto_skip |
| ui | accent_color, idle_hub, hub_history, render_hud |
| input | preset |
| updates | channel |

## Calibration and cache testing

The 1280×720 benchmark requires a rendered image above 1664×936 on both axes. Smaller or unstable images leave the existing tier unchanged. New measurements use both median and 95th-percentile render time. The 24 fps benchmark excludes High at 32 ms p95 and Balanced at 36 ms p95. A second pass targets 60 fps by playing the same sample at 2.5×. Schema 2 saves both tiers. Auto uses the active picture dimensions and playback rate to limit shader work. The HUD reports configured shader files. A configured file alone cannot confirm GPU execution.

Run `python3 scripts/disk_smoke.py` after building the workspace to exercise the shipping plugin against a local HTTP server. It checks MKV and MP4 playback, seeking, a changed ETag, competing players and bypass modes.

On Linux, run `python3 scripts/reader_probe/check.py` with mpv 0.42, Rust, Cargo and FFmpeg. It builds a separate example plugin and plays synthetic MKV and MP4 files against a loopback HTTP server. The reader starts with a 64 KiB range and coalesces sequential reads up to 256 KiB. It checks each range and strong ETag before caching data in a 256 KiB temporary disk ring. The default player uses RAM. Tests cover interrupted reads, changed files, ignored ranges and access errors. Normal builds and releases exclude this experiment.

Run `python3 scripts/signal_smoke.py` for tagged SDR, PQ and HLG playback with stereo, 5.1 and 7.1 PCM. Run `python3 scripts/recovery_smoke.py` for a seven-second stall, a truncated response, a failed reconnect in a queue and normal advance after recovery. Both use null outputs. Physical display and audio-device checks remain separate.

## Documentation

- [DESIGN.md](DESIGN.md): Palette, typography, and overlay behavior.
- [ARCHITECTURE.md](ARCHITECTURE.md): Crate layout, mpv C-plugin ABI, governor state machine, and CI workflows.
- [CONTRIBUTING.md](CONTRIBUTING.md): Local checks and coding standards.
- [SECURITY.md](SECURITY.md): Asset verification and vulnerability reporting.

## License

GNU General Public License v3.0. See [LICENSE](LICENSE).
