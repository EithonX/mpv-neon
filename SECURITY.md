# Security Policy

## Supported Versions

Only the latest tagged release on the `main` branch receives security updates.

## Supply-Chain and Runtime Safeguards

- **Pinned upstream assets:** Every shader, companion script, and font listed in `manifest.json` is verified against its SHA-256 digest before installation.
- **Safe archive extraction:** `neon-cli` rejects `.zip` and `.7z` entries containing parent-directory traversal (`..`), absolute paths, symbolic links, or uncompressed payloads exceeding 512 MiB.
- **Crash isolation:** The native C-plugin wraps its mpv entry point in `std::panic::catch_unwind` so Rust panics never unwind across the C ABI boundary.
- **Zero shell injection in UI:** The Lua UI never spawns subprocesses or constructs shell command strings.

Release checksums and Windows runtime digests come from GitHub. They detect mismatched downloads but cannot establish trust independently of the release account. Review the bootstrap scripts before running them. A release with missing asset hashes fails the packaging gate.

Snapshot inventories detect accidental changes. Keep the installation and snapshots writable only by trusted users. Replacement is per item. If a process is killed or power fails, preserve any `.neon-swap-*` directories and the last complete snapshot before repair.

Watch history can contain filenames and URLs. Set `save-watch-history=no` in `user.conf` to disable new entries.

## Reporting a Vulnerability

Do not open a public GitHub issue for security vulnerabilities. Report them privately through GitHub Security Advisories on `https://github.com/EithonX/mpv-neon/security/advisories/new`.

Include:

1. A clear description of the vulnerability and affected component (`neon-cli`, `neon-plugin`, `neon-ui`, or install scripts).
2. Minimal steps to reproduce.
3. Any suggested mitigation or patch.

You can expect an initial acknowledgement within 5 business days.
