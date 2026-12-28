# Neon stress testing

Normal CI checks every change. The separate **Stress** workflow runs a rotating
seed on Mondays and can be dispatched manually before a beta. Release packaging
also waits for the quick campaign on its exact signed-source revision. It uses synthetic
media, disposable profiles and checksum-pinned Lite assets; it never installs
Neon into the caller's actual player configuration or contacts subtitle services.

On Linux, with Rust, mpv 0.42+, FFmpeg, Lua, Python and Xvfb installed:

```sh
python3 scripts/stress_suite.py --profile stress --seed 20261228
```

- `quick`: one seed and short, representative native journeys.
- `stress`: three reproducible seeds, 100,000 simulated UI actions per seed,
  larger native and Settings runs and destructive lifecycle tests against
  disposable installations only.
- `soak`: four seeds, 250,000 simulated UI actions per seed and extended native runs.

Use `--plan` to inspect commands without executing them, `--only <lane>`
(repeatable) to rerun a failing lane, and `--output <new-directory>` to retain logs.
The report identifies the source revision, dirty state, seed, exact commands,
deadlines, exit status and artifacts. A timeout or unavailable prerequisite is
a failure/incomplete run, not a pass. `--skip-build` is intended only for binaries
built from the same checkout. Every run builds by default.

The native playback tests use synthetic local or loopback media. Visual tests
use software rendering/Xvfb; they do not certify physical GPU throughput or
Windows/macOS desktop behavior. The ordinary cross-platform CI remains required.
Before publishing a beta, test the actual hardware with bounded calibration,
native scaling, video and audio playback and representative files you are
authorized to use. Do not declare a release production-ready merely because
the stress report is green.

On your physical Windows laptop, after installing the beta, run from a
PowerShell 7 terminal in this checkout:

```powershell
pwsh -NoProfile -File .\scripts\windows_hardware_stress.ps1
```

This uses the installed native player, plugin and UI with isolated temporary
preferences and an original synthetic 720p test pattern at 24 and 60 fps. It
does not alter the installation, associations or saved settings. Each source
generation and playback phase is time-limited; Escape cancels playback.
A JSON report is saved locally, not uploaded. It checks GPU timings, actual
subtitle selection, menu ownership, pause, seeking and resizing. It intentionally
does not exercise audio output or recommend a calibration tier. The optional
`-IncludeShaderTest` enables a short checksum-pinned chroma-only workload;
leave it off on a device with previous GPU freezes.
