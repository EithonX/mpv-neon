# Contributing to Neon

Contributions are welcome. Keep changes focused, verifiable, and aligned with Neon's performance and video accuracy goals.

## Prerequisites

- Rust 1.93+ (`rustfmt` and `clippy` components installed)
- Lua 5.2 (`luac5.2` for syntax verification)
- Python 3.11+
- `mpv` and `ffmpeg` (for the headless end-to-end smoke test)

## Mandatory Verification Gates

Every pull request must pass all six checks with zero warnings:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
luac5.2 -p ui/neon_ui/*.lua
python3 scripts/hygiene_check.py
cargo build --locked --workspace
python3 scripts/e2e_smoke.py
```

Before tagging, run Upstream Asset Sync and review the proposed URLs, hashes and archive members. Both publishing workflows require `python3 scripts/sync_upstream.py --check`. CI checks the declared Rust 1.93 floor on Linux and uses stable for the native matrix.

## Coding Standards

- **Domain logic belongs in `crates/core`:** Keep `crates/plugin` and `crates/cli` thin around FFI, OS probes, and I/O so business logic stays unit-tested in `neon-core`.
- **No Lua shell-outs:** Do not add `mp.command_native({name = "subprocess", ...})` calls to `ui/neon_ui/`. Add background tasks to `crates/plugin/src/worker.rs` instead.
- **Comments explain why:** Write comments for non-obvious ABI rules, platform workarounds, or mathematical thresholds. Do not narrate what the next line of code already says.
- **Repo hygiene gate:** CI rejects em dashes, banned marketing buzzwords, decorative ASCII banners, emojis, numbered-step narrating comments, stray state files, and leaked local paths across code and docs.
- **No binaries in git:** Never commit `.exe`, `.dll`, `.so`, `.dylib`, or `.lock` cache artifacts outside `Cargo.lock`.
