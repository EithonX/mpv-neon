# Maintaining Neon

## Source of truth

Keep the product in this repository. The three Rust crates are implementation details, not independent products. Cargo publishing is disabled. GitHub Releases is the distribution channel for the four platform archives and their checksum manifest. GitHub Packages would add a registry without solving an installation problem.

## Versioning

The workspace version is the release's base version. Use a new numbered beta (`vX.Y.Z-beta.N`) for each prerelease and `vX.Y.Z` for stable. After stable, bump the workspace base version before publishing another beta series. Keep a published tag and its archives immutable; fixes receive a new version. The manager, plugin, configuration and receipt ship together. Change the configuration schema only when its representation or compatibility requires it, not on every release.

Keep `Cargo.lock`, the upstream asset manifest, and dependency notices in version control. Review dependencies as changes, not as floating downloads. After a lockfile change, regenerate notices with `python3 scripts/dependency_notices.py --write` and review the diff. A Dependabot PR failing this check is not a reason to weaken it. Upstream Sync proposes changes; it does not authorize a release.

## Review and release

1. Develop in a branch, keep changes focused, and merge after the CI matrix succeeds.
2. Review the exact commit and upstream manifest. Dispatch **Release** from main with channel **beta** and leave the tag blank to assign the next number. Stable defaults to the workspace version; a manually pushed version tag must point to a commit on main.
3. Review all four candidate archives, hashes and release notes. The release workflow packages the same verified commit, attests the candidate bytes, and verifies the uploaded draft asset names, sizes and SHA-256 digests before publishing. Never repair an already-published archive in place.
4. Test a real installation, update and repair on the supported operating systems. Headless playback does not certify hardware decoding, display output or native desktop behavior.

A beta retry reuses the highest draft only if it targets the same commit. Otherwise the next number is reserved, leaving the old draft for maintainer review. To resume another matching draft, enter its tag explicitly. A published release cannot be reused. Keep the current beta and at least its predecessor available: an installed manager repairs from the exact recorded version and checksum, not the latest release. Removing older assets can break repair for anyone still on those builds. Do not rewrite signed public commit history for cosmetic cleanup.

Linux release builds deliberately use Ubuntu 24.04 LTS to avoid raising the glibc floor when hosted runner labels change. A release check rejects native binaries requiring glibc newer than 2.39. This checks the binary ABI, not every distribution or GPU configuration.

Archive metadata is normalized (entry order, ownership, timestamps and permissions) so identical input files and compressor produce identical packages; this is not a claim of bit-for-bit reproducible native binaries. GitHub attests the four archives and the checksum manifest using its public Sigstore service. To verify a download, run `gh attestation verify <archive> --repo EithonX/mpv-neon --source-digest <release-commit>`. The release manager embeds its tag and exact source commit; native runners execute the manager and require its exact version output. The candidate verifier additionally checks that the identity occurs once in mapped, nonwritable binary contents and that the Linux plugin exports its dynamic entry point and required pointer hooks. These structural checks catch common packaging mistakes; they do not establish that arbitrary executable code is trustworthy. Automatic beta numbering refuses a second published beta for the same commit; use an explicitly requested new beta tag for an intentional rebuild. Older betas do not have these attestations. Provenance does not replace Windows/macOS code signing or notarization.

For automatic upstream pull requests, enable **Allow GitHub Actions to create and approve pull requests** in Settings → Actions → General. Otherwise open the verified sync branch as a pull request manually. If manually dispatching CI on that branch, provide its verified commit SHA as the expected revision. The workflow does not approve or merge its own PR.

GitHub settings to configure manually: protect main from direct force pushes, require the CI checks, limit workflow token permissions, enable immutable releases, and protect release tags. Keep beta and stable environments as separate release gates. For a solo maintainer, automatic beta publication after green verification is reasonable; use an explicit manual stable dispatch and review the candidate before publishing. Enable required environment reviewers only if your repository plan and reviewer arrangement support it. These repository settings are not enforced by committing this document.

References: [GitHub immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases), [Actions security](https://docs.github.com/en/actions/reference/security/secure-use), [Cargo package publishing](https://doc.rust-lang.org/cargo/reference/manifest.html#the-publish-field).

## Failure policy

Normal playback is not a diagnostic mode. A broken configuration requires repair or an explicit safe-mode launch. Metadata readers must identify themselves and fail if unavailable. Cache age and calibration validity are part of the data, not presentation details. An optional capability may be unavailable without preventing playback, but its status must not claim that the capability is working.

Before merging a test, ask which regression makes it fail. Verify the real entry point when possible and distinguish synthetic fixtures, headless integration, and native hardware evidence.

Upstream synchronization verifies exact GitHub repository and release/ref paths, rejects downgrades and unexpected same-version runtime digest changes, and labels pre-1.0 minor bumps and otherwise ambiguous same-order changes for manual review. New uploaded release assets must match their exact GitHub API asset digest before a pin is proposed. Raw source assets do not have that release metadata and remain a review decision. Matching hashes establish the byte identity of a pin, not trust in the upstream publisher. Review the upstream release and payload before merging.

macOS release binaries explicitly target macOS 11.0, the Apple Silicon Rust and current Xcode deployment baseline (see [Rust target support](https://doc.rust-lang.org/rustc/platform-support/apple-darwin.html), [Xcode deployment targets](https://developer.apple.com/xcode/system-requirements), [mpv requirements](https://github.com/mpv-player/mpv#system-requirements)). Release packaging rejects a different Mach-O deployment version, non-system dylib dependencies and invalid cplugin exports. The two macOS releases build and execute their manager on distinct Apple Silicon and Intel runners. This is a linker deployment floor, not a claim that the complete application or user-installed mpv has been tested on macOS 11.
