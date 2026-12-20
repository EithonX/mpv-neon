# Contributing to Neon

Contributions are welcome. Keep changes focused, verifiable, and aligned with Neon's performance and video accuracy goals.

## Prerequisites

- Rust 1.93+ (`rustfmt` and `clippy` components installed)
- Lua 5.2 (`luac5.2` for syntax verification)
- Python 3.11+
- `mpv` and `ffmpeg` (for the headless end-to-end smoke test)

## Mandatory Verification Gates

Run the relevant checks locally before submitting a change.

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
luac5.2 -p ui/neon_ui/*.lua
python3 scripts/hygiene_check.py
cargo build --locked --workspace
python3 scripts/e2e_smoke.py
python3 scripts/discovery_smoke.py
python3 scripts/signal_smoke.py
python3 scripts/recovery_smoke.py
python3 scripts/locale_check.py
NEON_LANGUAGE=es lua scripts/locale_smoke.lua
python3 scripts/release_check.py --test
python3 scripts/install_edge.py
```

Before tagging, run Upstream Asset Sync and review the proposed URLs, hashes and archive members. Both publishing workflows require `python3 scripts/sync_upstream.py --check`. CI checks the declared Rust 1.93 floor on Linux and uses stable for the native matrix.

## Player translations

Copy `locales/es.json` to a two-letter language file in the same directory. Translate the values and retain the English keys and format markers. Run `python3 scripts/locale_check.py --write` and commit the catalog and generated Lua together. Test with `NEON_LANGUAGE` set to your language. Check clipped labels on a narrow window, keyboard selection and the two subtitle menus. Never translate track names, filenames or command IDs. This catalog covers menu and idle labels. Status text, diagnostics, dynamic playback details and the installer still have English strings.

## Release procedure

Dispatch Release from main for a numbered beta or stable version. Normal tags use `vX.Y.Z` or `vX.Y.Z-beta.N`. Alpha and RC builds stay out of the beta feed. No scheduled job publishes a beta.

Configure required reviewers in the GitHub environments named `beta` and `stable` if you want a manual approval gate. Referencing the environment alone does not enforce approval. Before approving, compare the candidate summary and commit with the tested revision, check all four archive names and rehearse a fresh install, upgrade and rollback. The publishing job downloads those same artifacts and compares their checksum manifest with the candidate digest. A published tag cannot be overwritten by this workflow. Use a new tag if the bytes need to change. Review any existing draft and remove unrelated assets before retrying. Candidate artifacts expire after four days.

## Coding Standards

- **Domain logic belongs in `crates/core`:** Keep `crates/plugin` and `crates/cli` thin around FFI, OS probes, and I/O so business logic stays unit-tested in `neon-core`.
- **No Lua shell-outs:** Do not add `mp.command_native({name = "subprocess", ...})` calls to `ui/neon_ui/`. Add background tasks to `crates/plugin/src/worker.rs` instead.
- **Comments explain why:** Write comments for non-obvious ABI rules, platform workarounds, or mathematical thresholds. Do not narrate what the next line of code already says.
- **Repo hygiene gate:** CI rejects em dashes, banned marketing buzzwords, decorative ASCII banners, emojis, numbered-step narrating comments, stray state files, and leaked local paths across code and docs.
- **No binaries in git:** Never commit `.exe`, `.dll`, `.so`, `.dylib`, or `.lock` cache artifacts outside `Cargo.lock`.
