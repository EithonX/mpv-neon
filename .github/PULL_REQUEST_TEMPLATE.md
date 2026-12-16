## Summary

Describe the problem this pull request solves and why the chosen approach is the right fit.

## Verification

- [ ] `cargo fmt --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes
- [ ] `luac5.2 -p ui/neon_ui/*.lua` passes
- [ ] `python3 scripts/anti_slop_check.py` passes
- [ ] `python3 scripts/e2e_smoke.py` passes

## Hardware / Platform Notes

If this touches rendering, shaders, power probes, or platform registration, note the OS and GPU tested.
