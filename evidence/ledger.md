# Adapter coverage

Run `python3 scripts/evidence.py` from a checkout. It runs the locked workspace tests and reads new reports from a temporary directory. CI archives the results from `target/neon-evidence`. Review changes to the checked-in snapshot with `git diff` after running with `--write`.

| Cases | Observation | Boundary |
| --- | --- | --- |
| S01-S48 | Primary and secondary track IDs from the selector | Excludes renderer visibility |
| C01-C16 | Chapter labels and intervals in milliseconds | Excludes external providers |
| P01-P06, P12 | Planned shaders, scaling and debanding including three P05 formats | Excludes GPU execution |

## Integration evidence

Run `cargo build --locked --workspace` first. CI runs the following scripts against the built player components.

| Check | Observations |
| --- | --- |
| `osd_journeys.py` | Actual libmpv software-rendered RGB frames: lock, release, speed/subtitle result, invalid notice duration, generated seek and delay feedback, menu/search removal and explicit HUD toggle on paused black video. |
| `interaction_journeys.py` | Generated default and PotPlayer bindings through actual mpv input; valid single/double-click window, modal navigation and dismissal, path with spaces, portable preference restore, audio profile changes and external filter removal. |
| `playback_journeys.py` | Generated config, selected audio/subtitle role transitions, late tracks, manual Off, actual locked input and local history. CI verifies and loads the pinned ModernZ Lua and icon font for the lock journey. |
| `queue_smoke.py` | J02, J04 and part of J18. Eight duplicate entries with distinct IDs, exact reload at 18 seconds, pause, speed, one-shot stop, repeat restoration and an F8 reassignment. |
| `history_smoke.py` | Local subset of J05. Private launch, accidental reopen, hidden recents with a seek, deletion by identity, clear and unchanged media files. |
| `edition_smoke.py` | Part of J19. Select the second Matroska edition through the page action and observe the chapter title and generation change. No live provider call. |
| `ui_edge.lua` | Includes delayed HTTP denial after end-file, stale live-window actions and recent-item menu dispatch with simulated mpv properties. |
| `runtime_smoke.py` | R01, R03, R04 and the playlist part of R06. Embedded ASS signs, CC, dialogue, late tracks, manual off, Compare while toggling deband, then Purist. See the 12 observations in the neon-runtime artifact. |
| `e2e_smoke.py` | Manual slot swap, stale generation rejection and explicit sid=no. |
| `disk_smoke.py` | Loopback MKV and MP4, two HTTP 503 responses, Retry-After, ETag changes and bypass conditions. |
| `preview_capture.py` | Actual FFmpeg subprocess, remote range fetch, second-scene pixel color and repeat hover. Eligibility properties and overlay rendering are simulated. |
| `recovery_smoke.py` | Interrupted stream, denied reconnect, queue recovery and private history. |

The Linux runtime checks use null video and audio outputs. They cannot establish driver performance, display fidelity or physical audio output. Pre-release beta readers are outside the supported update path.

## Acceptance inventory

Run `python3 scripts/acceptance.py` on Linux with the smoke-test prerequisites. Set `NEON_LUA` to choose a Lua executable. The runner compares fresh production adapter outputs, checks the Rust test references, executes the linked runtime and Lua suites, then renders three views through libass. It writes `target/neon-evidence/acceptance.json` only after all checks succeed.

The index covers 48 track selections, 16 chapter timelines and 142 scenarios. A related test may exercise just one part of a scenario. Entries marked `review_required` have no mapped check. The legacy beta bridge is excluded. The separate [playback comparison](benchmarks.md) gives the test conditions and raw trial data.

## Windows verification (Intel i5-1135G7 / Iris Xe / 8 GiB / 1920x1080)

Verified against isolated temp configs and read-only live `mpv v0.42.0-289-gaf46702b0` (`libplacebo v7.420.0`, `FFmpeg N-130109-g56e11dfd4`, `curl` HTTP backend) with `cargo` `1.100.1` (`stable-x86_64-pc-windows-gnu`) and Lua `5.4.6`.

- Fixed Windows A-B clip export publishing (`crates/plugin/src/worker.rs`) to use atomic no-clobber `MoveFileExW(..., 0)` where `hard_link` can fail with `ERROR_ACCESS_DENIED`. Verified via `publish_clip_no_clobber_preserves_existing_and_moves_to_free_dest` and `e2e_smoke.py`.
- Fixed Windows online seekbar previews (`crates/cli/src/thumbfast.lua`): `mpv` Windows `subprocess` delivers 0 bytes for `stdin_data`; Windows now uses a short-lived `ffconcat` temp manifest removed on completion, cancellation, error, and reset, while Unix keeps `stdin_data`/`pipe:0`. Verified via `preview_smoke.lua` and `preview_capture.py`.
- Verified `curl` HTTP fault matrix against kit `origin.py`: `ok` (1 hit, seekable), `401`/`403`/`404`/`410`/`429`/`503` (1 hit each, no retry), `unknown` (1 hit, `seekable=false`), `drop` (2 hits, recovered). `ui_edge.lua` asserts no retry for `curl` 403 and 410.
- Real D3D11 1920x1080 fullscreen 4K HEVC 10-bit (10s warm loop, `--drop_governor=false`): `lite` `d3d11va` no shader (0 drops, 1226.7 MiB peak WS), `balanced` `d3d11va` + `CfL_Prediction_Lite` (0 drops, 1376.6 MiB peak WS), `balanced` `d3d11va-copy` + `CfL_Prediction_Lite` (0 drops, 1623.1 MiB peak WS), `balanced` SW `threads=5` (0 drops, 971.7 MiB peak WS), `balanced` SW `threads=2` (0 drops, 867.3 MiB peak WS). Patch 25's 5-thread rule keeps SW 4K HEVC below 1 GiB on 8 GiB RAM with zero drops.
- Real WASAPI audio check: default device opened cleanly (`48000Hz mono 1ch float`, exit 0); missing explicit device GUID reported error cleanly without hanging playback.
- Added `integrity` SHA-256 verification to `neon doctor` (`crates/cli/src/doctor.rs`, `crates/cli/src/provision.rs`) reporting exact damaged owned files without deleting user files (`J14`).
- Mapped 47 additional scenarios across these Windows blocks (`U09`, `U13`, `U14`, `U20`, `X02`, `X06`, `X07`, `X08`, `X09`, `X10`, `X12`, `X15`, `X19`, `X20`, `X21`, `X22`, `X26`, `X27`, `X28`, `X29`, `X32`, `X35`, `X36`, `X42`, `X45`, `X46`, `X53`, `X54`, `X60`, `J01`, `J03`, `J06`, `J09`, `J10`, `J11`, `J14`, `J22`, `P13`, `P15`, `R07`, `R08`, `R09`, `R11`, `R13`, `R14`, `R17`, `R18`) with permanent Rust/Lua tests and verified `libass` 640x360 Japanese/Bengali/Arabic RTL renders.
- 8 scenarios remain honestly `unmeasured` (requiring physical hardware events, live GUI capture with external ModernZ/thumbfast, or human release governance): `J08` (device disappear reroute), `J21` (live GUI screenshot scope), `J23` (full eight-moment multi-display walkthrough), `X05` (redirected PowerShell install permissions matrix; basic non-interactive invalid-path refusal checked locally), `X11` (human release-promotion gate; release workflow requires explicit tag or dispatch), `X48` (upstream ModernZ OSC margin interaction with positioned ASS), `X57` (IEM exclusive-mode busy fallback), `X58` (physical headphone unplug event).
