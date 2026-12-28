# Security

Security fixes ship in new releases; published versions are not rewritten.

## Verify your installation

Neon verifies pinned upstream assets and release archives with SHA-256.
Checksums protect against mismatched downloads, not a compromised publisher.
Review the [installers](scripts/) before executing them. Keep installation
files writable only by trusted users.

Neon rejects unsafe archive paths and linked runtime files. The player UI
does not launch external processes. Rust panics are contained at the mpv C
entry point; this is not a security sandbox.

New Neon history entries are local media paths only. Use `neon open --private`
or disable history in Settings. Existing history is stored on your device. Saved moments use local file and edition identity; private sessions neither read nor write them. Online subtitle searches are explicit and send only the chosen title or provider ID, language and episode; no playback headers or signed stream URLs. Direct API keys stay in the process environment. The manual SkipDB lookup shares only the entered IMDb identity, episode (if any), and playback duration with SkipDB; no media path or stream credentials. It is unavailable in private/offline sessions.

## Dependency audit

Linux accessibility and portal dependencies use zbus 5.x. Neon uses the
published zbus 5.19.1 security release, which fixes
[RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724.html)
(unknown D-Bus header fields and flags). The temporary local backport is no
longer needed.

Release audits inspect the actual locked registry graph without advisory,
architecture, operating-system or severity filters. Unexpected local or
non-registry dependencies and reported vulnerabilities block release.

## Report privately

Use [GitHub private vulnerability reporting](https://github.com/EithonX/mpv-neon/security/advisories/new).
Include the affected release, reproduction steps, and platform. Do not include
credentials, private URLs, or personal media paths.
