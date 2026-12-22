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
