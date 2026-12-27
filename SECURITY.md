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

## Temporary zbus security backport

Linux accessibility and portal dependencies still require zbus 5.x. Neon
prepares the published MIT-licensed zbus 5.19.0 archive (SHA-256
`5db4be7c075cb421e4b7ee645541604239bd243ba7c357511f4ff3a74b555907`,
upstream revision `7518d73db4dbf830ec1c9c43865bf8aeae9a8ffd`) with a targeted
parser fix for [RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724.html)
(unknown D-Bus header fields and flags). The upstream MIT license is retained. Only the three-file diff in
`patches/zbus-5.19.0.patch` is tracked. The preparation script downloads the
pinned archive from crates.io, verifies its SHA-256, applies the patch into
a temporary directory and verifies the resulting tree before making it
available to Cargo. CI and release builds run this step before Cargo; local
builds use `python scripts/prepare_dependencies.py` (see CONTRIBUTING.md).

The original version still appears vulnerable to registry scanners. The release
audit verifies every prepared file, reinserts its original registry identity in
a temporary audit lockfile, and requires precisely the reviewed advisory and
no additional vulnerabilities. It does not ignore the advisory in RustSec.
Any changed prepared file, advisory scope, additional zbus warning or other
vulnerability blocks the release. Remove this backport and its audit disposition
when compatible dependencies resolve to an upstream fixed version (6.9.0 or newer).

## Report privately

Use [GitHub private vulnerability reporting](https://github.com/EithonX/mpv-neon/security/advisories/new).
Include the affected release, reproduction steps, and platform. Do not include
credentials, private URLs, or personal media paths.
