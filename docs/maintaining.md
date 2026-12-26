# Maintaining Neon

## Source of truth

Keep the product in this repository. The three Rust crates are implementation details, not independent products. Cargo publishing is disabled. GitHub Releases is the distribution channel for the four platform archives and their checksum manifest. GitHub Packages would add a registry without solving an installation problem.

## Versioning

The workspace version is the release's base version. Use a new numbered beta (`vX.Y.Z-beta.N`) for each prerelease and `vX.Y.Z` for stable. Keep a published tag and its archives immutable; fixes receive a new version. The manager, plugin, configuration and receipt ship together. Change the configuration schema only when its representation or compatibility requires it, not on every release.

Keep `Cargo.lock`, the upstream asset manifest, and dependency notices in version control. Review dependencies as changes, not as floating downloads. After a lockfile change, regenerate notices with `python3 scripts/dependency_notices.py --write` and review the diff. A Dependabot PR failing this check is not a reason to weaken it. Upstream Sync proposes changes; it does not authorize a release.

## Review and release

1. Develop in a branch, keep changes focused, and merge after the CI matrix succeeds.
2. Review the exact commit and upstream manifest. Run the Release workflow from main or push a matching version tag.
3. Review all four candidate archives, hashes and release notes. Only publish after the verification jobs finish. Never repair an already-published archive in place.
4. Test a real installation and update on the supported operating systems. Headless playback does not certify hardware decoding, display output or native desktop behavior.

For automatic upstream pull requests, enable **Allow GitHub Actions to create and approve pull requests** in Settings → Actions → General. Otherwise open the verified sync branch as a pull request manually. The workflow does not approve or merge its own PR.

GitHub settings to configure manually: protect main from direct force pushes, require the CI checks, limit workflow token permissions, enable immutable releases, and protect release tags. Configure the beta and stable environments as appropriate for the maintainer's review process. These repository settings are not enforced by committing this document.

References: [GitHub immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases), [Actions security](https://docs.github.com/en/actions/reference/security/secure-use), [Cargo package publishing](https://doc.rust-lang.org/cargo/reference/manifest.html#the-publish-field).

## Failure policy

Normal playback is not a diagnostic mode. A broken configuration requires repair or an explicit safe-mode launch. Metadata readers must identify themselves and fail if unavailable. Cache age and calibration validity are part of the data, not presentation details. An optional capability may be unavailable without preventing playback, but its status must not claim that the capability is working.

Before merging a test, ask which regression makes it fail. Verify the real entry point when possible and distinguish synthetic fixtures, headless integration, and native hardware evidence.
