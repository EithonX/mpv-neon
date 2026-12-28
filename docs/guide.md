# Neon player guide

## Commands

Pass `--dir <path>` before any subcommand to target a custom install directory. Use `--color auto|always|never`, `--no-progress`, `--plain` or `--verbose` to adjust output. Destructive uninstall, rollback, channel switches and downgrades require confirmation; noninteractive use requires explicit `--yes`. Interactive purge requires typing `purge`. Close all Neon player windows before updating, repairing, rolling back or uninstalling that installation. Preferences may still be edited while a player is open; reopen it to apply the saved settings. Windows uses an empty session lock file to coordinate playback and manager operations; it contains no viewing data and is also used in private playback. Refused or cancelled operations do not create a manager lock or recover/prune an installation. An interactive cancellation returns exit code 130. Installing again in the same directory after a keep-preferences uninstall reuses valid Neon preferences and calibration; unrelated or unverified data is not removed.

If an interrupted update cannot be recovered normally, `neon recover journal` reviews and archives its invalid journal without deleting current files or transaction backups. This is not a repair; run `neon doctor` and repair the exact installed release or restore a verified snapshot afterward. If the ownership receipt is missing, `neon recover ownership` reviews reconstruction from the installed versions receipt and intact generated files. Unverified scripts, fonts and runtime files are excluded from ownership; a later release update refuses to overwrite a conflicting unverified component. Both recovery actions require confirmation (`--yes` for unattended use).


| Command | Description |
| :--- | :--- |
| `neon install [--tier <auto\|lite\|balanced\|high>] [--preset <default\|potplayer>] [--channel <stable\|beta>] [--bundle-dir <path>] [--offline] [--skip-binaries] [--skip-calibrate]` | Create a new installation with plugin, UI, pinned assets and Windows runtime binaries, then register desktop launchers. Fresh installs from a beta manager follow beta unless a channel is explicitly chosen; existing preferences keep their selected channel. Existing installations use `update` or `repair`. |
| `neon update [--channel <stable\|beta>] [--offline\|--force] [--yes]` | Update managed files. Offline mode recompiles configuration. Force bypasses download reuse |
| `neon check [--json]` | Compare the selected channel with the installed release, show the release notes link and inspect local managed files without installing anything |
| `neon status [--json]` | Inspect the local release receipt and configuration without contacting release servers |
| `neon repair [--yes]` | Restore the exact recorded release after review; requires a valid installed tag and checksum |
| `neon open [--private] [--safe] [--disk-buffer] [--online-previews] [paths...]` | Start the installed player after verifying its core playback files. Private suppresses Neon history, saved moments, preferences, chapter lookups and title requests. Safe explicitly opens mpv without Neon scripts or user configuration |
| `neon inspect <file> [--display <width>x<height>] [--json]` | Preview treatment from local media metadata; no playback or benchmark |
| `neon history [--search <text>] [--json]` | Browse local history; use `resume <id>`, `repair` or `clear` where appropriate |
| `neon moments [repair\|clear]` | Inspect or manage local moments, including unavailable media |
| `neon settings [--terminal]` | Open desktop or terminal preferences |
| `neon config <action>` | Reference, inspect, edit or transfer preferences; use `neon config --help` for all actions |
| `neon rollback [snapshot] [--yes]` | Restore the latest or named snapshot without touching user overrides |
| `neon recover <journal\|ownership> [--yes]` | Review damaged installation records, preserving current files and backups |
| `neon cache [--json]` | Report cache sizes and verification; `neon cache clear` removes only the verified release archive after confirmation |
| `neon calibrate [--workload <mode>] [--bit-depth 8\|10]` | Measure the selected SDR render workload and save verified limits |
| `neon apply` | Recompile `mpv.conf`, `input.conf`, and `script-opts/*.conf` from `neon.toml` |
| `neon preset <default\|potplayer>` | Switch between `default` and `potplayer` keybindings and re-apply |
| `neon doctor [--json\|--markdown\|--share]` | Inspect mpv version, GPU/RAM, plugin, shaders, fonts, `ffmpeg`, `yt-dlp`, `deno`, and config syntax |
| `neon register` | Register Neon as a desktop app (Start Menu shortcut and file associations on Windows, `.desktop` on Linux, `~/Applications/Neon.app` on macOS) |
| `neon default-apps` | Refresh desktop registration and open Neon's supported Windows default-app settings; on Linux/macOS explain how to choose Neon manually. Never modifies current choices automatically. |
| `neon uninstall [--purge-user] [--yes\|--dry-run]` | Remove verified Neon-managed files, snapshots, recognized generated shader caches, owned Windows runtime binaries and desktop integration. Preferences, calibration, overrides, history and saved moments are kept unless `--purge-user` is passed. `--dry-run` previews the removal scope without writing anything. Unverified files and unrelated cache contents are left intact. The install directory retains its coordination lock even after a purge; it contains no viewing data. |

### Default player and complete removal

On Windows 11, run `neon default-apps` and choose Neon in the Settings page that opens. Windows protects user default choices; Neon uses the [supported Default Apps settings URI](https://learn.microsoft.com/en-us/windows/apps/develop/launch/launch-default-apps-settings) and does not edit protected UserChoice data. On older Windows releases, select Neon manually if the general Default Apps page opens. Linux and macOS use the desktop/file manager or Finder's **Open with** selection; Neon registers itself as a choice, not as a forced default. The player, Windows app entry and manager, Mac launcher and Settings use the familiar upstream [mpv artwork](https://mpv.io/).

To preview a complete Neon-only purge, then confirm it:

```sh
neon uninstall --purge-user --dry-run
neon uninstall --purge-user --yes
```

Close Neon first. The second command removes verified Neon files and generated shader caches plus the named personal Neon data (including preferences, overrides, calibration, history, saved moments and recognized backups). It never forces removal of unrelated media, arbitrary cache files, snapshots or directories; `--yes` bypasses only the confirmation prompt, not ownership or active-player safeguards. There is no force-recursive uninstall. On Windows a verified running manager may be removed after it exits; the CLI reports this as pending. Unverified files and the small coordination lock can remain in the install directory. The lock avoids races with a concurrent reinstall and contains no personal playback data. Review any remaining files before removing them yourself; never recursively delete an install directory that also contains unrelated data.

## Keybindings

Switch to PotPlayer-style bindings (`a` audio menu, `l` subtitles menu, `h` chapters menu, `L` cycle sub, double right-click fullscreen) at any time with `neon preset potplayer`.

| Key | Action |
| :--- | :--- |
| `Right click`, `Menu` or `Shift+F10` | Open or close the cascading menu (in `potplayer` preset, double right-click toggles fullscreen) |
| `Left click` | Click active skip pill or Continue Watching row; otherwise toggle pause |
| Double left click | Fullscreen on the default preset |
| Up / Down or wheel | Volume up / down by 2 |
| Page Up / Page Down | Next / previous chapter. Hold Shift to seek forward / back five minutes |
| Ctrl+Alt+Up / Down | Adjust audio delay by +100 / -100 ms |
| Ctrl+Alt+Left / Right | Adjust subtitle delay by -100 / +100 ms |
| Ctrl+Alt+Backspace | Reset both delays |
| Esc / q | Quit during playback |
| `Left` / `Right` | Seek -5s / +5s (native OSD shows the resulting playback position) |
| `Ctrl+Left` / `Ctrl+Right` | Seek -30s / +30s |
| `Shift+Left` / `Shift+Right` | Seek -1m 25s / +1m 25s |
| `Alt+Left` / `Alt+Right` | Seek -1s / +1s exact |
| `z` / `x` / `c` | Toggle saved fast speed (`z`), speed -0.1x (`x`), speed +0.1x (`c`), `Backspace` resets to 1.0x |
| `Tab` | Jump past an active Intro/Outro/Recap skip pill |
| `Ctrl+F` | Search dialogue. With two tracks selected, Tab switches the search track |
| `b` | Toggle debanding override for the current file |
| `\` (hold) | Hold for live A/B shader comparison (original vs. active stack) |
| `Ctrl+i` | Toggle the Render Telemetry HUD |
| `Ctrl+l` | Cycle Smart Subtitle mode (Primary, Dual, Off) |
| `Ctrl+Shift+C` | Export the local A-B loop to MKV without re-encoding via `ffmpeg` |
| `Ctrl+Z` | Undo a verified skip within five seconds, until the next seek |
| `Ctrl+Shift+L` | Lock common playback controls across playlist entries. Hold Esc for 750 ms or use the shortcut again to release; unlocks when playback returns to idle |
| `Ctrl+Shift+R` | Retry an interrupted direct stream after automatic attempts run out |

Short status notices use bounded durations and expire even while playback is paused. Skip prompts and undo notices display the assigned playback shortcut when one is available. The optional Render HUD is a deliberate persistent overlay until toggled off.

The player menus support English, Spanish, Bengali and Hindi. They follow `LC_ALL`, `LC_MESSAGES` or `LANG` when supplied by the launch environment; otherwise English is used. To choose a different language, set `NEON_LANGUAGE` to `en`, `es`, `bn` or `hi` before opening the player. For example, `$env:NEON_LANGUAGE = "bn"; neon open` in PowerShell, or `NEON_LANGUAGE=bn neon open` on Linux/macOS. This changes the in-player menu language, not subtitle/audio preferences or the English manager and Settings window.

## Returning to a video

On the home screen, **Open file** accepts one path or URL, including paths with spaces, without requiring mpv command syntax. **Open Clipboard** accepts one local path or HTTP(S) URL. Absolute local file URIs (`file:///…`, `file://localhost/…` or `file:/…`) work in the player, `neon open`, and local `neon inspect`; relative file URIs and remote file authorities are rejected. Enter network paths explicitly in their native form. For a literal name beginning `file:`, use a path such as `./file:movie.mkv`. The file and subtitle pickers own their input until submitted or dismissed; file changes invalidate unsubmitted actions.

Select a recent file to continue. Right-click it, click the ellipsis or press Shift+Enter to restart, remove one entry or clear saved positions. Clearing affects only Neon history. A running Neon session cannot restore a position another session removed. An already-open file without a saved record also waits until the next open to record again if history was cleared or an item was removed while it played.

To keep saved positions off the home screen, set `show_recent = false` in `[ui]`. Open the file and choose **Playback > Saved position** to jump back. Set `hub_history = false` to stop recording as well. Explicit mpv launch flags `--save-watch-history=no` or `--save-position-on-quit=no` also disable Neon's history and resume for that launch, without disabling separately saved moments or volume preferences. The generated mpv configuration disables mpv's own history by default; that default does not disable Neon history. Private playback skips both. Neon saves local files longer than 30 seconds. The first five seconds protect an existing position from an accidental open. Play from start or seeking back after watching resets it deliberately. The final five seconds reset it. While playing, Neon checkpoints progress at most every 30 seconds; it also saves on normal file close. A busy history lock queues the position and retries during playback or idle instead of blocking the player; quitting gives pending positions a bounded final lock wait. The pending queue is limited to 200 records and reports if it fills. History reads and filesystem writes remain synchronous.

**Saved moments** in the playback menu stores the current timestamp of a seekable local file with known duration. Open a saved entry to jump to it, rename it or confirm its deletion. Moments belong to the exact file and edition; a moved, modified or different cut does not inherit old timestamps. Private playback does not read or write them. Up to 64 moments per file and 1,024 total are retained without automatic eviction.

- **Playback > Reload Current** reopens the same playlist entry. Resume needs a seekable file with matching duration, edition and known size when available. With known size and matching track identity, pinned subtitle choices, visibility and per-slot timing are restored. Selected local text subtitle files are reattached only if their content is verified unchanged. A later manual selection on the same verified file can survive reload; fixed command-line track choices take priority on new playlist entries. `--aid=auto` and `--sid=auto` are not fixed track choices.
- **Playback > A-B Loop** exposes the actual start and end points, precise time editing, remaining repetitions, a jump to start and keyframe-aligned clip export. Loop changes made through this menu are local to the current file. Setting the end before the start or seeking a stale media item is refused.
- **Playback > Sleep timer** pauses playback after the chosen wall-clock duration, including across playlist transitions. It never quits the player or deletes progress. Cancel it from the same menu. It is not persisted across launches.
- **Playback > Stop after this video** holds the last frame once. It temporarily disables file and A-B repeating, restores still-owned settings and the remaining repeat count if cancelled, and cancels explicitly when an outside action changes those settings. Seeking back from the held frame keeps the stop armed for the next end of this video. Choose the next item to continue. An exact reload preserves the loop range and remaining repetitions for the verified media.
- **Playback > Go to time…** accepts seconds, `m:ss` or `h:mm:ss`, including up to three fractional digits. It preserves the current play/pause state.
- **Playback > Go live** appears for network streams with a moving seek range and no known duration.
- **Video > Editions** selects a cut when the file offers several. Neon uses local chapters and skips shared resume and external timing for these files.
- **Tools > Keyboard and mouse** searches Neon actions and their effective playback shortcuts, excluding temporary menu and text-input bindings. Overrides identify the binding owner or input configuration. **Keybinds** opens mpv's full list.

## Track selection and search

Select an occupied subtitle track to swap the two slots. Choosing None pins that slot off. Choosing a subtitle mode again returns both slots to automatic selection. Selecting a search result applies the current delay for that slot.

**Track continuity**, in Audio and Subtitles, remembers manual embedded track choices and Off across episodes of the same recognized series and season in the same live queue, including direct jumps. Choose **Keep choices for playlist** to extend that intent to queued movies or other titles. Tracks match by language, role and metadata, not stream number. If the intended track is missing or ambiguous, configured automatic selection applies and the menu reports why. Use **Use defaults** to discard those choices. External subtitle files and their timing are not copied to other titles. **More episodes** remains available at the end of a previously extended queue; it excludes episodes already queued and refuses stale queue changes. Reloading the exact same media can reattach a selected local text subtitle only when its content is unchanged. Delay and subtitle rate can also return for an unchanged automatically selected sidecar. After editing a selected subtitle file, reload that subtitle in mpv and explicitly reselect it in Neon before reloading the video; a same-path file replacement alone is not treated as consent to restore it.

**Subtitles > Dialogue navigation** jumps to the previous, current or next text cue on either selected slot, using that slot's delay and subtitle speed. It leaves playback paused or playing as before. Embedded cues must already be in mpv's memory; bitmap subtitles and unverified frame-rate mappings are unavailable. No fixed-time seek substitutes for a missing line.

Right-click the subtitle button for the second track, audio for output devices, or playlist for chapters. Each subtitle slot has its own visibility and timing controls. Neon timing corrections and generated timing shortcuts affect the current file rather than the next episode. Changing the selected subtitle restores a still-owned adjustment; explicit mpv properties or user configuration can set their own baseline. **Load subtitle file** accepts an absolute path to an SRT, ASS, SSA or VTT file.

Choose **Find subtitles** in either subtitle slot. The public sources work without an account or API key. Correct the suggested title and language before searching. Title selection, release candidates, download progress, and errors appear in the same track menu. Close it without interrupting playback or reopen it to continue. Cancel lookup stops the current selection; a completed download appears with its source among the regular tracks. Available candidates remain until you clear results, change the selected track or load another file. **Remove external subtitle** unloads a downloaded or local subtitle from this file without deleting a local user-owned file. Removing a selected track leaves that slot off; removing an unselected track leaves both selections unchanged.

| Source | Try | What gets sent |
| --- | --- | --- |
| Stremio | `Frieren S01E04 \| en` or `Interstellar \| en` | Cinemeta gets the title. The OpenSubtitles add-on gets the selected IMDb ID and episode. Enter an IMDb ID directly to skip Cinemeta |
| Gestdown | `Breaking Bad S01E01 \| en` | Gestdown gets the title, then the selected show ID, season, episode and language |
| OpenSubtitles API | `Interstellar \| en` | OpenSubtitles gets the title, language and any episode numbers. Requires `NEON_OPENSUBTITLES_KEY`. Downloads can use `NEON_OPENSUBTITLES_TOKEN` and count against quota |
| SubDL API | `Interstellar \| en` | SubDL gets the title, then the confirmed ID, season, episode and language. Requires your own `NEON_SUBDL_KEY` under [SubDL's terms](https://subdl.com/terms). Only individual raw SRT downloads; access or quota errors are reported without anonymous fallback |

Check the suggested title before submitting. For a show, include the season. Pick a release to load its temporary SRT without replacing the current track until the download is validated and attached. Results distinguish matching episode metadata from missing episode metadata. OpenSubtitles explicitly marks missing film/series titles as unverified and excludes contradictory titles; Gestdown checks the returned show name against the selected show. Unverified candidates require your selection. Gestdown supports individual episode downloads, including verified single-episode entries from season packs. Neon does not download an entire season archive. Release hints are not proof of timing compatibility; compare the actual dialogue. Release matching stays local.

Primary selects full dialogue in your preferred language by default, even when it matches the spoken audio. It prefers regular subtitle tracks over CC/SDH unless you enable `subtitles.prefer_accessibility`; eligible CC/SDH remains usable when no ordinary dialogue track exists. Explicit dub captions are preferred for matching spoken language. For signs-only playback when audio already matches your preferred language, turn **Full dialogue** off in the player or set `neon config set subtitles.always_dialogue false`. Dual still favors complementary signs and explicit dub captions.

Explicit mpv track selections, including `--sid=no`, take priority over automatic selection. Commentary audio uses a matching, unambiguous commentary subtitle rather than movie dialogue. `subtitles.dubtitles_only` requires explicit dub wording for captions matching spoken language; `subtitles.allow_translation_second` opts into translation fallback. An empty `slang` delegates automatic language selection to mpv. Ctrl+L then switches between mpv automatic selection and Off; Dual requires preferred languages. CC or SDH alone does not establish a dub match. Unlabeled tracks show **Type unknown**.

For networks using a private certificate authority, `NEON_SUBTITLE_CA_BUNDLE` accepts an absolute path to a trusted PEM bundle for online subtitle requests only. It replaces the default roots for those requests. Certificate and hostname verification stay enabled.

No automatic provider requests. Private mode, `NEON_OFFLINE=1` and `NEON_ONLINE_SUBS=0` hide online search. Disable individual sources with `NEON_STREMIO_SUBS=0`, `NEON_GESTDOWN=0` or by leaving the direct API key unset. Keep credentials out of settings and issue reports.

**Sync a line** by pausing at the start of the dialogue. Press Ctrl+F, find the line, then Shift+click it or press Shift+Enter. Only the chosen track's delay changes. The line must be within 30 seconds. Use **Undo timing** in that slot to revert.

**Check for drift** by marking three lines in order, at least a minute apart. Pause at each spoken line, find it with Ctrl+F, then Ctrl+click or press Ctrl+Enter. Review the three offsets before applying. A consistent delay works on either slot. Speed correction requires a single indexed local primary track because mpv shares subtitle speed between slots. Adding a second track releases it. **Undo sync** restores the previous timing. The subtitle file stays untouched.

When playing a single recognized local episode, **Playlist → More episodes** lists later episodes in the same folder and season. Queueing stops at the first gap or duplicate. Pick an individual release to append it.

Moving to another menu cancels an unfinished online search or release chooser; a subtitle already selected for download still finishes if the video and tracks have not changed. Local text tracks can be searched across the file. For direct HTTP playback, Played searches up to 1,024 recently displayed text cues per slot in memory. The list clears when the file closes. Bitmap subtitles have no text index.

Clip export keeps audio, video, subtitles and attachments when compatible with Matroska. It starts near a keyframe. Publishing requires a filesystem with hard links. If a filename is taken, Neon appends a number.

## Configuration and Overrides

Online installation, update and repair keep all pinned quality-profile assets, regardless of the current profile. Offline installation requires the selected profile's assets and also records optional verified shader files you provide. If an incomplete installation lacks shaders for a newly selected profile, run `neon update` online before selecting it. Regular and private playback refuse missing or modified core files rather than silently launching stock mpv; `neon open --safe` remains available.

An update performed by the beta.11 manager may leave the new generated pause-indicator receipt incomplete and provision only the active quality profile. Neon verifies the installed manager, exact embedded generated script, owned pinned upstream and all other required managed files before completing missing generated script records on the next normal launch. Run `neon update` with the new manager to prepare any remaining quality profiles; `neon status` reports both conditions without changing files.

Generated player configuration is verified against typed settings when `neon open` runs; detected drift is regenerated with a backup. Keep persistent advanced edits in `user.conf` and `user-input.conf`. Run `neon config preview --json` for the effective settings and their sources. Use `neon config undo` to inspect the previous settings from a CLI edit, then `neon config undo --apply` to swap them back. These edits use one small backup file, `neon.previous.toml`. The last three release snapshots stay available for `neon rollback`.

New installs use schema 2. Absent settings follow the release. Explicit values stay pinned even if they currently match a default. Machine calibration lives in `neon-calibration.json` for schema 2. Legacy schema 1, including files without a schema marker, uses its embedded calibrated tier (Balanced if omitted), independent of that file; migration carries that calibrated tier into machine state. For an existing installation, preview `neon config migrate` first. An exact match to the bundled legacy template, after accounting for calibration, can inherit current defaults. An edited full legacy template needs a choice: `--inherit-legacy-defaults` keeps differing values pinned and lets matching defaults follow releases; `--preserve-legacy-values` pins all supplied values, including old enabled online settings. Preview shows actual effective changes, including AniSkip and battery guard. Handwritten sparse legacy files keep their explicit choices. Import/export uses the same review; the settings window directs ambiguous legacy transfers to the CLI. Applying a migration normalizes TOML formatting and saves the exact original in `neon.pre-migration.toml`.

```sh
neon config migrate --apply
# For an edited generated legacy template, choose one policy first:
neon config migrate --inherit-legacy-defaults --apply
neon config set subtitles.default_mode dual
neon config explain subtitles.default_mode
neon config reset subtitles.default_mode
neon config export preferences.toml
neon config import preferences.toml
```

Import previews the replacement. Add `--apply` to review and confirm the full replacement. Use `--apply --yes` for unattended imports. Run `neon config reference` for available keys, `neon config show` for effective settings or `neon config edit` to open the file. Set `EDITOR` to an executable path to choose an editor. The terminal command waits for the editor or system opener and reports a failure exit; the desktop preferences window launches it asynchronously. Opening a missing `user.conf` or `user-input.conf` from `neon config edit` creates only that empty override. `neon config reference` is available even before installation.

First-run setup presents a review with recommended preferences. Use Up/Down and Enter to customize, Escape to go back, and Ctrl+C to cancel before installing. Language selection supports search, Space to toggle and Alt+Up/Down to reorder. Online skip lookups are off by default in both interactive and unattended setup; opt in to share a provided MyAnimeList ID, episode and duration with AniSkip, explicitly submit a title to AniList, or send an IMDb ID and duration to SkipDB. The existing `skip.aniskip` key controls all three providers; disabling it hides and blocks their lookups. Set `NEON_NONINTERACTIVE=1` for unattended setup or `--plain` for numbered prompts. Local playback history excludes URLs, including authenticated streams. Only unfinished local media appears under Continue watching. Neon removes GitHub credentials from its child processes, and removes subtitle-provider credentials from private, safe and offline player launches and its managed helpers and editors. Regular online playback retains provider credentials for explicit lookups; other mpv scripts and built-in helpers are not isolated from the player environment. Private mode does not conceal playback from a media host.

The Playlist and Chapters menus open at the current item. Lists of 12 or more entries include a search action at the top. Press Home to reach it. Playlist search keeps the original order.

**Chapters > Skip segments** lists recognized intervals, their time ranges and sources. Open a segment to see its start/end and choose where to jump. Changed chapter lists update immediately; unavailable or stale entries cannot seek. A marker ending near the end of the file is navigation-only, not an automatic jump to EOF.

- **Find on AniSkip**: enter a MyAnimeList ID and episode, e.g. `52991 3`. Requires the online skip lookups preference. Use **Find title on AniList** to explicitly send an edited title to AniList, choose the matching season or media entry, and confirm that entry’s episode for AniSkip. [AniList](https://anilist.co/) supplies the MAL identity, not skip timestamps. No title or episode is transmitted automatically, and results are held only for the current file. If its rate limit is reached, Neon waits before another explicit search; there is no automatic retry or alternate provider. The direct MAL ID route remains available. For a recognizable local episode filename, the prompt shows the detected episode; enter the ID alone to use that number or enter both the ID and an episode to correct it.
- **Find on SkipDB**: enter an IMDb title ID (movie), or title ID, season, and episode (series), e.g. `tt0903747 1 1`. Requires the online skip lookups preference. This makes one read-only request to [SkipDB](https://skipdb.tv/) with that identity and the media duration. Neon uses exact-duration, unshifted markers with provider confidence of at least 70%; estimates and uncertain matches are not offered. Attribution and the provider's confidence appear in the segment details. [SkipDB data terms](https://skipdb.tv/terms).

These lookups are always explicit, apply only to the current load, and are unavailable in private/offline sessions or when the media edition cannot be confirmed. If your network uses a private certificate authority, set `NEON_METADATA_CA_BUNDLE` to an absolute path to a trusted PEM certificate bundle for AniList, AniSkip and SkipDB requests. This replaces the default trust roots for those requests without disabling TLS verification. Local chapter boundaries take priority. A successful manual lookup replaces the prior community source; failures keep previously validated markers and report what happened. Community timings always require an explicit click or the assigned skip shortcut (Tab by default), even with automatic local skipping enabled. Automatic chapter skips wait for playback, yield to an active A-B loop, and do not override a seek into the segment. Manual skipping remains available. An ending that leads directly to an explicitly named post-credits scene shows **Skip to post-credits scene**.

Seekable HTTP(S) MKV and MP4 files with a known duration can retry after a premature ending, including in a playlist. With the default keep-open setting, Neon holds the current entry until the last 12 seconds. Up to three attempts use the same playlist entry after 2, 6 and 15 seconds. If Windows reports a lost connection or Linux loses a previously observed default IPv4 route, Neon can wait up to ten minutes without spending retries. No ping is sent. A reported HTTP 401, 403, 404, 410 or 429 during a failed reconnect stops automatic retries. When the status is unavailable, the normal retry limit applies. A new playlist entry cancels recovery. Expired links need a fresh URL. If the reported duration changes by a second or more, or a known file size changes, Neon pauses and cancels the resume seek. Neon can restore embedded subtitle selections made in its menu when the entry, known size, duration and track metadata still match. Fixed choices such as `--sid=no` apply unless a later manual choice is verified for the same entry.

During a reconnect, **Tools** offers **Retry now** and **Cancel reconnect**. For matching files of known size, Neon restores verified subtitle timing and checks embedded audio track identity before restoring its delay. The last confirmed track or timing adjustment, remaining repeats, loop markers, and stop-after intent follow a verified reconnect. Seeking back into available cache cancels the pending reload without disabling future recovery or spending an attempt. Changes to pause and speed during the retry wait are retained. If a sleep timer expires during interruption, reconnect stays paused.

**Tools > Buffer** shows playable seconds at the current speed, incoming throughput, estimated demand, packet data and cache limits. Memory pressure reduces the RAM allowance. Growth requires three consecutive checks with enough headroom. Repeated stalls can raise mpv's rebuffer target to 4, 8 and 12 seconds of playback, capped by the estimated cache window. The target returns to normal after 90 seconds without a stall. Explicit command-line cache limits disable automatic sizing. A manual edit to the active cache settings releases Neon’s remaining owned cache properties and suspends automatic sizing for that file. Turning mpv cache off during playback also releases any Neon disk buffer; required stream reads continue without disk read-ahead until the next file.

### Large direct files (experimental)
Run `neon open --online-previews "https://example.org/movie.mkv"` for repeatable public links. This enables the disk reader and lets FFmpeg fetch a frame after a 150 ms hover while playback is healthy. Signed links and private sessions are excluded.


Try `neon open --disk-buffer "https://example.org/movie.mkv"` for one session. Use `neon config set cache.disk_buffer true` to keep it enabled or `neon config reset cache.disk_buffer` to return to RAM caching.

For direct HTTP(S) MKV and MP4 links, Neon uses the first MiB to verify byte ranges, file size and a strong ETag. It checks the validator on every subsequent range. The disk reader targets 90 seconds at the current playback speed including the RAM buffer. **Tools > Buffer** shows additional data on disk and the space limit.

The temporary file can grow to 1 GiB, capped at 10% of free space after reserving 2 GiB or 5% of the volume, whichever is greater. One player per user temp directory can use it. Slow disk operations reduce read-ahead; normal grouping resumes after repeated fast reads or writes. If storage fails midstream, the reader drops the file and serves requested blocks in memory. Closing the stream releases the temporary data once outstanding work stops.

Leave this off for single-use links. A failed range check can cause mpv to open the URL again. Private sessions, URLs with a query string or embedded credentials, custom HTTP headers and `NEON_METERED=1` bypass the reader. On Windows, metered, roaming or data-limit hints suspend extra disk read-ahead while requested reads continue. Set `NEON_METERED=0` to ignore these hints. For a one-time override on a configured installation, set `NEON_DISK_BUFFER=0`.

### Checking the signal

- **Video > Signal** shows coded size and color, post-filter input, actual rendered image size, VO target transfer and primaries, configured scalers and tone mapping, effective frame budget, pass timings and separate decoder and output drops. Still images and album artwork report image properties without motion-performance estimates; audio-only playback and idle have no video signal or Render HUD. Two consecutive windows of output drops are required before reducing optional shaders. A low buffer or decoder drops suspend that decision. With the Auto quality profile and a non-Purist picture style, a paused seek can restore one tier after 90 seconds of measured headroom on AC. Renewed rendering pressure cancels the trial. Neon allows one trial per file.
- Switching to battery keeps automatic quality active. Set `hardware.battery_guard` to `true` to cap the player at Lite and suspend smoothing on battery.
- **Audio > Signal** shows input and output rates, channel counts, configured filters and sync. **Audio > Fine sync** adjusts delay in 10, 25 or 100 ms steps. Reset returns to zero. Neon-owned adjustments are scoped to the selected audio track and return to the prior delay when you switch tracks; outside timing overrides are left intact.
- **Audio > Output device > Request exclusive output** is available for PCM on WASAPI, CoreAudio, AudioUnit and PipeWire. Confirm to pause and request the device for this file. Other apps may go silent. Choose **Return to shared output** to release it. An invalid route at the follow-up check cancels the request. A request cannot prove bit-perfect output.
- Switching devices pauses active audio. Neon also pauses if an explicitly selected device disappears from mpv's list. Automatic OS routing can change without notice. Check the output before resuming. Neon’s speed controls refuse non-neutral changes while audio is actually using bitstream passthrough; resetting to 1.0x remains available. Custom mpv commands are not intercepted. Saved volume is restored within mpv’s configured volume limit. A lower session cap does not overwrite the saved preference. Portable launches retain preferences; two running players merge independently changed volume and speed preferences.
- **Audio > Acoustics** waits for a PCM audio path before configuring Night Cinema or Headphone Crossfeed. **Filter initialized** means mpv confirms that the matching filter instance exists, not that the physical output is verified. Neon suspends its own filter and Smooth Pans during bitstream passthrough or a compatible passthrough request, then restores the requested profile on PCM. User filters are left intact; if a custom chain controls startup audio, explicitly select a profile to append it when the Neon label is available.
- Neon leaves its custom shaders off for unrecognized transfer functions, PQ, HLG, wide-gamut sources, quarter-turn rotation and still images. A configured shader list describes the request. The display and driver determine the final output.
- Debanding is off by default: bitrate and bit depth alone cannot establish visible banding. Toggle **Video > Deband** or press `b` for the current file, or enable it by default in preferences. Purist leaves optional processing off. Existing `video.deband_mode = "auto"` preferences mean Off; new choices are On and Off.

`mpv.conf`, `input.conf` and the built-in `script-opts/*.conf` are generated deterministically from `neon.toml`. Put personal overrides in:

- `user.conf` (included after the generated defaults in `mpv.conf`)
- `user-input.conf` (appended to the end of `input.conf`)

Explicit HDR peak detection, scaler, shader-list, deband, interpolation, video-sync, and subtitle visibility options in `user.conf` take priority over Neon automation. Local includes and applied profile references are respected; options in automatic profiles are reserved for the session because mpv does not expose which profile owns an individual option. Unreadable or ambiguous configuration conservatively reserves those controls. Other automation remains available. Restart mpv after editing. Session diagnostics list the reserved options.

Open any of these files with `neon config edit user.conf`, `neon config edit user-input.conf`, or `neon config edit mpv.conf`. Generated output editing requires confirmation; add `--yes` only for intentional unattended access. `neon config path mpv.conf` prints the resolved file path.

Both override files are preserved across updates and rollbacks. If you edited a generated file directly, `neon doctor` flags the change. Rebuilding saves changed contents beside each generated file as `<filename>.saved-…`, including the four built-in script options. Older files without a checksum get the same protection when their contents differ. Rollback recompiles your current settings and key bindings with the selected release. If its compiler rejects them, the current installation stays active.

Neon manages its recorded files in `scripts`, `script-opts`, `shaders` and `fonts`. Keep personal modifications in the supported overrides; close mpv and its helpers before uninstalling or updating. A rollback restores the CLI, plugin, managed config, version records and Windows runtime files from a completed snapshot. Keep the installation in the same location. Older snapshots without an inventory cannot be selected.

### Settings in neon.toml

Keep the top-level `schema_version`. Open `neon config edit` or use your own editor. On managed launches, `neon open` checks the resolved settings and `user-input.conf` and recompiles changed preferences offline. If `neon.toml` cannot be parsed, launch stops with the error and preserves your edits. Use `neon open --safe` to explicitly bypass Neon or fix the settings and run `neon apply`. Run `neon apply` before launching mpv directly.

| Section | Keys |
| --- | --- |
| hardware | tier, calibrated_tier, battery_guard, drop_governor |
| video | shader_mode, deband_mode, smooth_pans, icc_auto |
| audio | acoustics, alang, default_volume |
| subtitles | slang, smart_subs, always_dialogue, prefer_accessibility, allow_translation_second, dubtitles_only, default_mode, secondary_position, font, font_size |
| cache | enabled, network_only, ram_override_mib, disk_buffer |
| skip | enabled, aniskip, auto_skip |
| ui | accent_color, idle_hub, hub_history, show_recent, render_hud |
| input | preset |
| updates | channel |

## Calibration and cache testing

The 1280×720 benchmark requires a rendered image above 1664×936 on both axes. Smaller or unstable images leave the existing tier unchanged. New measurements use both median and 95th-percentile render time. At 24 fps each frame has about 41.7 ms. High requires median below 29.2 ms and p95 below 34.2 ms; Balanced normally requires median below 31.25 ms and p95 below 37.5 ms, with at most one renderer drop. A tight Balanced pass can qualify when median and p95 are below the actual 24 fps deadline (about 41.7 ms), playback is paced correctly, and both renderer and decoder report zero drops. Tight passes are limited to the measured 24 fps workload; a 40 ms render is not extrapolated to faster or larger unmeasured content. Missing drop telemetry or unpaced playback cannot qualify. Neon reports the failed thresholds and may measure a smaller source within the remaining time. A measured 720p result is never replaced by a compact result; compact records never promote larger unmeasured source/output dimensions. Each tier and cadence is measured in its own short mpv process, starting with Lite. The exact shader chain is configured before opening the sample. Playback stays paused until the first rendered frame shows the intended chain, so shader compilation cannot consume the sample. The 60-second overall limit includes startup and measurement; shader-heavy 24 fps phases may use up to 30 seconds for initial renderer startup, while other phases may use up to 12 seconds. Only after playback advances does the separate 12-second measurement limit begin. If a phase runs out of time, the report identifies whether it was opening the sample, waiting for the renderer, or measuring playback. A 60 fps pass plays the same sample at 2.5×. Higher tiers are tested only when the lower tier qualifies, and 60 fps cannot exceed the proven 24 fps tier. Qualification requires at least 40 distinct valid timing observations. A consistently over-budget workload can be rejected early after at least 12 observations whose fastest measured rendering time exceeds the frame deadline by 15%. Missing renderer evidence, a stalled process or exhausted time budget is an inconclusive comparison, not measured failure. An independently measured lower tier remains a conservative cap; a compatible higher prior measurement is retained if the newer comparison is inconclusive. A partial calibration explicitly identifies unmeasured tiers and does not claim the comparison finished. Neon saves the latest per-tier comparison outcome (qualified, measured rejection, startup/playback timeout, shader unconfirmed, inconclusive, or not tested) separately from any retained qualified limit; inspect it with `neon doctor`. Bounded renderer compiler messages are diagnostic only and ordinary warnings do not reject timing evidence. The profile explicitly marks whether the fast workload qualified. If Lite at 60 fps does not qualify or cannot be measured, Lite remains a safety cap, not a claim of smooth playback. Profile limits outside measured workload report unmatched instead of pretending the safe cap was measured. The Auto quality profile checks the actual shader plan against observed post-filter dimensions, measured output and playback rate, even when Anime or Cinema is selected manually. Purist disables optional processing. Fixed quality profiles explicitly bypass measurement limits, but retain enabled drop and battery protection. Measurements distinguish 8-bit SDR 4:2:0 (yuv420p or NV12) from 10-bit SDR 4:2:0 (yuv420p10 or P010). Missing renderer evidence, HDR and different surface classes do not inherit those measurements. A plan with no optional shaders needs no measured limit. The default standard workload measures CfL independently; neural luma and SSim require their own targeted measurement. Auto never infers those expensive shaders from a chroma or legacy standard receipt. Explicitly selected GPU adapters and different rendering backends cannot reuse the stored result. mpv does not expose the active GPU name and driver as properties. Managed launches require a single identified GPU and matching driver before Auto can use targeted expensive shaders; multi-GPU, unknown, and direct mpv launches keep those shaders disabled. Run `neon doctor` after hardware or driver changes and recalibrate if needed. Run `neon calibrate` while plugged in and again on battery for separate limits. Battery measurements use `neon-battery.json`. With battery guard enabled, unmeasured battery workloads use at most Lite. Returning to AC defers the quality increase until a pause or the next file. Changing the benchmark shader files invalidates the measurements. Check `neon doctor` after a shader update.

**Tools > Session** shows the selected filters. **Configured** means mpv read back the expected asset. **Timed pass** means a matching render pass reported positive timing in the fresh frame data. Some backends omit pass labels.

A temporary failure while reading required data retries that range up to three times. Failed speculative read-ahead pauses without retrying in the background. Verified cached data remains usable; a successful demanded range with the same identity resumes reduced one-block read-ahead. Numeric and HTTP-date Retry-After waits up to ten minutes are respected, including across seeks; longer or invalid waits, denial, or a missing source stop further network reads. Demand retry waiting is bounded and cancelable. If needed data is unavailable, playback reports an interruption. A changed file immediately invalidates cached data. Remote previews are unavailable while read-ahead is paused.

Run `python3 scripts/disk_smoke.py` after building the workspace to exercise the shipping plugin against a local HTTP server. It checks MKV and MP4 playback, seeking, a changed ETag, competing players and bypass modes.

For regression testing, `python3 scripts/disk_smoke.py` exercises the shipping reader against a loopback origin, including interrupted reads, validator changes and private playback. It does not rely on a duplicate experimental plugin.

Run `python3 scripts/signal_smoke.py` for tagged SDR, PQ and HLG playback with stereo, 5.1 and 7.1 PCM. Run `python3 scripts/recovery_smoke.py` for a seven-second stall, a truncated response, a failed reconnect in a queue and normal advance after recovery. Both use null outputs. Physical display and audio-device checks remain separate.

When the file changes, Neon discards requests for the previous file and stops its obsolete subtitle extraction. Starting a newer subtitle or marker lookup supersedes the previous request; explicit clip exports remain independent of the playlist. FFmpeg operations stop on exit. An HTTP request already in progress may still need to reach its transport timeout; Neon checks cancellation before starting subsequent HTTP steps.

### Editing the playlist

Click the ellipsis, right-click a row or press Right to open its actions. Choose **Play next**, move the item to the end or remove it. The current item offers a confirmation to clear up to 200 upcoming entries. **Undo playlist edit** reverses the last change while the same item is playing and the list still matches. Restoring removed files brings back their paths. Per-entry playback options may be lost.

### Laptop playback

With up to 8 GiB of detected RAM and at least six available logical processors, Neon sets five software decoder threads for a single 4K HEVC video at 20–30.1 fps including playback speed at open. A positive thread count in `user.conf` or an explicit command-line value takes priority. Use `--vd-lavc-threads=0` to test mpv's automatic choice. Calibration can use an 854×480 pattern on smaller displays.

Start with `neon calibrate` (8-bit SDR). The default test measures chroma independently, never starting a neural shader. If the 720p test qualifies beyond Lite on a matching 1080p display, Neon may also measure native 1080p chroma within the same 60-second budget. A skipped or inconclusive
optional workload is reported and never saved as a new supplemental measurement. Cancellation
leaves all existing measurements unchanged. You can also run
`neon calibrate --workload chroma-upscale-720p` independently; other targeted
measurements are optional:

| Media | Workload |
| :--- | :--- |
| SD anime (up to 854×480) | `sd-anime-upscale` |
| 720p anime or cinema upscaled | `anime-upscale-720p` or `cinema-upscale-720p` |
| 1080p on a 1080p display | `native-1080p` |
| 1080p upscaled to a larger display | `anime-upscale-1080p` or `cinema-upscale-1080p` |
| 4K SDR downscaled | `downscale-4k` |

For 10-bit SDR content add `--bit-depth 10` to a matching targeted command
after the standard calibration. The benchmark uses an actual HEVC 10-bit
sample; it cannot substitute an 8-bit measurement. Each targeted test runs a sequence of isolated fullscreen windows
within a shared 60-second budget. Use a display appropriate for the requested
geometry; these are not HDR shader benchmarks. The Windows D3D11 path can reuse a small calibration-only shader cache after a completed targeted enhanced-shader comparison. Cache identity includes the benchmark shader bytes, exact mpv binary and adjacent DLL contents, runtime version, renderer, workload, bit depth, GPU and driver. The cache is optional, checked and capped at 16 MiB; one matching snapshot is retained. Unknown devices or runtimes, incomplete comparisons and unsafe cache content cannot add new persisted cache data. This does not preload shaders from ordinary playback or prove a shader is fast just because it compiled. Cold compilation may still exceed the fixed time budget; a warm shader may still miss its frame deadline. The default chroma calibration does not run an expensive prewarm. The cache is listed separately by `neon cache` and a recognized snapshot is removed on uninstall.
Esc cancels without replacing existing records. Normal and battery workload
records are independent. The standard profile remains active for its workload;
additional records apply only to their measured source, rendered image size,
SDR bit-depth class, renderer API and qualifying cadence, with untested shader
chains excluded. SD anime and 720p chroma records bound smaller source/output axes like the standard workload; all other targeted geometries are exact. A complete
measured chain takes precedence over a higher-labelled incomplete subset.
Supplemental files bind to the exact base receipt. The new standard-chroma receipt is distinct from the legacy neural receipt; older releases may require recalibration after rollback. Reinstall and update preserve both; stale shader fingerprints invalidate only the affected measurement, and unrelated bound receipts remain usable. Changed CfL files require redoing the standard calibration. These are synthetic test
patterns, not guarantees for every codec, driver, clip or render size.


For direct streams, buffer capacity estimates how much time could fit at the average bitrate. Actual buffered time varies. Disk buffering skips long token-like directories and needs a strong validator to resume separate byte ranges safely. Playback can still use mpv's RAM cache.

## Settings and media preflight

Run `neon settings` or choose Settings in the player menu. The window runs only
when opened. On a machine without a graphical session, use
`neon settings --terminal` or the scriptable `neon config` commands. Applying or reloading preferences does not change an already-running player; reopen it to use the saved settings.

Settings are held as a draft until Apply. Custom values are pinned by intent;
Follow default removes the override. Review lists the before and after values,
including explicit pins equal to a default. If the source or generated
configuration changes outside Settings, Reload merges only non-conflicting
field edits. Conflicts leave the draft and disk untouched. Saved preferences take effect when the player is reopened.

Configuration shows the actual files. Use `user.conf` for persistent mpv
options and `user-input.conf` for personal bindings. Generated `mpv.conf`
and `input.conf` can also be opened directly with confirmation, and modified
generated output is backed up when rebuilt. Conditional profiles, explicit
launch options and session choices can supersede saved values.

`neon inspect file.mkv --display 1920x1080` reads local metadata through
FFprobe on Linux and macOS, or the bundled mpv reader on Windows. Choose
`--metadata-source mpv` or `--metadata-source ffprobe` to use the other
reader explicitly. A missing or failed reader returns an error. The mpv
reader uses null audio/video output and a forced local media demuxer.
The quality planner and subtitle selector are shared with the player.
Container stream indexes are not mpv track IDs; the audio estimate can be
overridden with `--audio-stream INDEX`. No remote provider lookup, visible playback,
audio output or GPU benchmark is performed. The source transfer, primaries and
rotation are reported when known. HDR, unsupported color spaces, and quarter-turn
rotation exclude optional shader candidates; missing signal metadata is reported
as unknown. SDR candidates are geometric estimates only: actual renderer size,
output color, calibrated headroom, external subtitles and launch overrides are
not known until playback.

If the bootstrap installer refuses an unverified existing manager, download the
recorded release archive and its `SHA256SUMS.txt` from [GitHub Releases](https://github.com/EithonX/mpv-neon/releases).
Verify the archive checksum, extract it to a separate directory, and run the
extracted manager with `--dir <installation-path> repair`. Do not execute the
unverified manager. If the installed receipt is missing or corrupt, preserve
your personal files and recover a verified backup or install into a new directory.

`neon status` is offline; `neon check` compares with the selected channel. Both inspect the installed release and configuration, not runtime compatibility. Normal playback requires a verified mpv 0.42 or newer; run `neon doctor` to diagnose the runtime. On Windows, a verified alternate runtime is reported by `status` and `doctor`; `update` retries the preferred pinned build, including when the Neon release is already current.
Both report the target installation path and manager version; an online comparison includes a link to the published release. Both return a failure exit status for unverified local integrity or configuration drift. A network error is reported separately from local inspection, never as a current release. The quality profile ceiling is a stored cap, not a claim that the current media qualifies for those shaders. An incomplete cache listing or an unverified release download also returns failure without removing anything.
`neon repair` uses the exact recorded release tag and archive checksum rather
than silently upgrading. `neon history` lists local records by stable ID;
`neon history resume ID` and the home-screen Resume command seek only after verifying the current local file, duration and saved history entry. Changed durations, alternate editions or unavailable positions do not receive stale seeks. Existing history matches the path and duration, not a full file fingerprint. New records carry an opaque identity that survives progress updates, not deletion and recreation. Legacy entries use exact snapshots until saved again; relist history after upgrading. A small random deletion marker contains no media information and is removed by uninstall --purge-user. Concurrent protection requires current Neon players; older players must be closed before edits. Normal Open file does not request Neon resume.
`neon history clear` clears only Neon's own history log after confirmation. Close all Neon player windows before clearing or repairing history or moments.
If the history log is corrupt, Neon reports the error and preserves the file
rather than erasing it on the next save. Run `neon history repair` to review and
retain valid local records while discarding invalid, duplicate or over-limit
records. New history writes cap record count, title size and total file size.
`neon moments` reports saved moment counts; `neon moments repair` repairs
individual malformed records in a recognized JSON document. `neon moments clear`
removes the entire store (including moments from unavailable media) after
confirmation. An unparseable or unknown-format document is never rewritten
by repair. For privacy, these repairs do not create hidden backups. Close
playback before editing local data.
`neon cache` reports the release download and shader cache; `neon cache clear`
removes only a verified inactive release archive after review. Shader and
temporary stream data are kept because they may still be in use.

The calibration summary compares measured p95 render time against the 24 fps
frame deadline. A failed baseline measurement, including missing required assets, sample
generation failure, or an unsustained Lite baseline, exits with an error and
leaves the previous settings unchanged. An inconclusive upper tier instead
reports a partial calibration and saves only verified evidence and conservative caps.
Portable preference import/export in Settings does not include device calibration;
import is a draft until applied, and export never overwrites an existing file.
