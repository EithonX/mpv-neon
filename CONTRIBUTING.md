# Contributing to Neon

Contributions are welcome. Keep changes focused, verifiable, and aligned with Neon's performance and video accuracy goals.

## Prerequisites

- Rust (version pinned in `rust-toolchain.toml`)
- Lua 5.2 (`luac5.2` for syntax verification)
- Python 3.11+ and Git
- mpv 0.42+, FFmpeg and OpenSSL (for actual playback and local HTTPS provider journeys)

## Local checks

Run `python scripts/prepare_dependencies.py` (or `python3` on Linux/macOS) once after a fresh checkout, before running Cargo. It verifies and applies the temporary [zbus security backport](SECURITY.md#temporary-zbus-security-backport). Subsequent runs verify the existing files without network access. If the prepared tree differs, remove only `vendor/zbus-5.19.0` and rerun the preparation.

Run the relevant checks locally before submitting a change.

```bash
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
for file in ui/neon_ui/*.lua; do luac5.2 -p "$file"; done
python3 scripts/hygiene_check.py
cargo build --locked --workspace
python3 scripts/e2e_smoke.py
python3 scripts/discovery_smoke.py
python3 scripts/online_subtitle_journeys.py
python3 scripts/signal_smoke.py
python3 scripts/recovery_smoke.py
lua5.2 scripts/calibration_smoke.lua
python3 scripts/locale_check.py
NEON_LANGUAGE=es lua5.2 scripts/locale_smoke.lua
python3 scripts/release_check.py --test
python3 scripts/install_edge.py
```

Run `python3 scripts/stress_suite.py --profile stress` before release review.
The weekly stress workflow and manual dispatch retain seeded replay reports;
release packaging also requires the quick stress campaign on the exact release
commit. See [stress testing](docs/stress-testing.md) for replay and hardware checks.

On Linux, `python3 scripts/compare_playback.py path/to/local.mkv` compares the installed release build with stock mpv using paired trials and a local HTTP origin. Build with `cargo build --locked --release --workspace` first. It is a diagnostic, not a release performance claim. Do not commit personal media or private URLs.

The Linux CI native Settings and mpv E2E jobs retain synthetic visual evidence for three days, including passing runs. Review the actual images after interaction changes. The rendered OSD journey uses libmpv's software render API and checksum-pinned upstream control scripts; it does not establish GPU performance or Windows desktop appearance.

Before tagging, run Upstream Asset Sync and review the proposed URLs, hashes and archive members. The release workflow requires `python3 scripts/sync_upstream.py --check`. CI checks the declared Rust 1.93 floor on Linux and uses the pinned release toolchain for the native matrix.

## Player translations

Copy `locales/es.json` to a two-letter language file in the same directory. Translate the values and retain the English keys and format markers. Run `python3 scripts/locale_check.py --write` and commit the catalog and generated Lua together. Test with `NEON_LANGUAGE` set to your language. Check clipped labels on a narrow window, keyboard selection and the two subtitle menus. Never translate track names, filenames or command IDs. This catalog covers menu and idle labels. Status text, diagnostics, dynamic playback details and the installer still have English strings.

## Release procedure

Dispatch Release from main for a numbered beta or stable version. Normal tags use `vX.Y.Z` or `vX.Y.Z-beta.N`. Alpha and RC builds stay out of the beta feed. No scheduled job publishes a beta.

Configure required reviewers in the GitHub environments named `beta` and `stable` if you want a manual approval gate. Referencing the environment alone does not enforce approval. Before approving, compare the candidate summary and commit with the tested revision, check all four archive names and rehearse a fresh install, upgrade and rollback. The publishing job downloads those same artifacts and compares their checksum manifest with the candidate digest. A published tag cannot be overwritten by this workflow. Use a new tag if the bytes need to change. Review any existing draft and remove unrelated assets before retrying. Candidate artifacts expire after four days.

## Engineering rules

- Keep decision logic in `neon-core`; isolate mpv, OS and network I/O at the boundaries.
- Treat missing data, stale data, failure and success as different states. Never report a default or cached result as a fresh measurement.
- Recovery must be explicit, bounded and visible. Do not replace a failed feature with another implementation silently.
- Reproduce defects before changing code. Test the user-facing entry point and assert observable state or side effects, not merely successful execution. Include invalid input, cancellation, dependency failure and recovery.
- Review interaction changes at normal and compact sizes, with mouse and keyboard. Verify focus, active selection, loading and error feedback, dismissal, and return navigation. Inspect real rendered frames; a nonempty render does not establish visual correctness.
- Use comments for constraints the code cannot express, especially FFI safety and platform contracts. Keep rationale in documentation.
- Lua does not launch external processes. Do not commit build output or runtime state.

See [maintaining Neon](docs/maintaining.md) for versioning and releases.
