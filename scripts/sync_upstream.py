#!/usr/bin/env python3
"""Checks upstream GitHub releases for manifest.json entries and refreshes SHA-256 hashes."""

from __future__ import annotations

import hashlib
import json
import os
import re
import sys
import urllib.error
import urllib.request
from urllib.parse import urlsplit, urlunsplit
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST_PATH = ROOT / "manifest.json"
USER_AGENT = "neon-upstream-sync/1.0"
MAX_PAYLOAD_BYTES = 64 * 1024 * 1024


class SyncError(Exception):
    pass


def http_get(url: str) -> bytes:
    headers = {"User-Agent": USER_AGENT}
    token = os.environ.get("GITHUB_TOKEN")
    if urlsplit(url).scheme != "https":
        raise SyncError(f"HTTPS required: {url}")
    req = urllib.request.Request(url, headers=headers)
    if token and urlsplit(url).netloc == "api.github.com":
        req.add_unredirected_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            payload = resp.read(MAX_PAYLOAD_BYTES + 1)
    except urllib.error.URLError as exc:
        raise SyncError(f"failed to fetch {url}: {exc}") from exc
    if not payload:
        raise SyncError(f"empty response from {url}")
    if len(payload) > MAX_PAYLOAD_BYTES:
        raise SyncError(f"response from {url} exceeds the {MAX_PAYLOAD_BYTES // (1024 * 1024)} MiB size cap")
    return payload


def latest_release(repo: str) -> dict | None:
    if "/" not in repo:
        return None
    url = f"https://api.github.com/repos/{repo}/releases/latest"
    try:
        data = json.loads(http_get(url).decode("utf-8"))
    except json.JSONDecodeError as exc:
        raise SyncError(f"invalid JSON from {url}: {exc}") from exc
    if not isinstance(data, dict):
        raise SyncError(f"unexpected release payload from {url}")
    return data


def latest_release_tag(repo: str) -> str | None:
    release = latest_release(repo)
    return release.get("tag_name") if release else None


def select_release_asset(release: dict, pattern: str, baseline: bool = False) -> dict | None:
    for asset in release.get("assets", []):
        name = asset.get("name", "")
        if name == pattern or (
            pattern.endswith("-")
            and name.startswith(pattern)
            and name.endswith(".7z")
            and "-dev-" not in name
            and (not baseline or "-v3-" not in name)
        ):
            digest = asset.get("digest") or ""
            url = asset.get("browser_download_url") or ""
            if digest.startswith("sha256:") and re.fullmatch(r"[0-9a-f]{64}", digest[7:]):
                return {"version": release["tag_name"], "url": url, "sha256": digest[7:]}
            return None
    return None


def pin_is_valid(pin: object) -> bool:
    if not isinstance(pin, dict):
        return False
    version = pin.get("version", "")
    url = pin.get("url", "")
    return (
        bool(version)
        and url.startswith("https://")
        and "/releases/latest/" not in url
        and version in url
        and re.fullmatch(r"[0-9a-f]{64}", pin.get("sha256", "")) is not None
    )


def runtime_pins(manifest: dict) -> list[tuple[str, object]]:
    bins = manifest.get("upstream_binaries", {})
    pins = []
    for tool in ("mpv_windows", "ffmpeg_windows"):
        source = bins.get(tool, {})
        for slot in ("v3", "baseline", "fallback_v3", "fallback_baseline"):
            pins.append((f"{tool}.{slot}", source.get(slot)))
    for tool in ("ytdlp_windows", "deno_windows"):
        pins.append((tool, bins.get(tool)))
    return pins


def sync_runtime_pins(manifest: dict) -> bool | None:
    bins = manifest.setdefault("upstream_binaries", {})
    cache: dict[str, dict | None] = {}

    def release(repo: str) -> dict | None:
        if repo not in cache:
            cache[repo] = latest_release(repo)
        return cache[repo]

    changed = False
    for tool in ("mpv_windows", "ffmpeg_windows"):
        source = bins.get(tool)
        if not isinstance(source, dict):
            return None
        for slot, repo, pattern, baseline in (
            ("v3", source.get("primary_repo", ""), source.get("v3_pattern", ""), False),
            ("baseline", source.get("primary_repo", ""), source.get("baseline_pattern", ""), True),
            ("fallback_v3", source.get("fallback_repo", ""), source.get("v3_pattern", ""), False),
            (
                "fallback_baseline",
                source.get("fallback_repo", ""),
                source.get("baseline_pattern", ""),
                True,
            ),
        ):
            found = release(repo)
            pin = select_release_asset(found, pattern, baseline) if found else None
            if not pin_is_valid(pin):
                print(f"warn: no pinned {tool}.{slot} asset in {repo}", file=sys.stderr)
                return None
            if source.get(slot) != pin:
                source[slot] = pin
                changed = True
    for tool, repo, asset_name in (
        ("ytdlp_windows", "yt-dlp/yt-dlp", "yt-dlp.exe"),
        ("deno_windows", "denoland/deno", "deno-x86_64-pc-windows-msvc.zip"),
    ):
        found = release(repo)
        pin = select_release_asset(found, asset_name) if found else None
        if not pin_is_valid(pin):
            print(f"warn: no pinned {tool} asset in {repo}", file=sys.stderr)
            return None
        if bins.get(tool) != pin:
            bins[tool] = pin
            changed = True
    for stale in ("ytdlp_windows_url", "deno_latest_url", "deno_zip_template"):
        if bins.pop(stale, None) is not None:
            changed = True
    return changed


def major_version(tag: str) -> int | None:
    m = re.search(r"(\d+)\.", tag)
    return int(m.group(1)) if m else None


def substitute_version(url: str, old_ver: str, new_ver: str) -> str:
    if not all(re.fullmatch(r"[A-Za-z0-9._-]+", tag) and tag not in (".", "..") for tag in (old_ver, new_ver)):
        raise SyncError("Unsafe upstream release tag")
    parsed = urlsplit(url)
    parts = parsed.path.split("/")
    if parsed.scheme != "https" or parsed.query or parsed.fragment:
        raise SyncError(f"Unsupported upstream release URL: {url}")
    if parsed.netloc == "github.com" and len(parts) == 7 and parts[3:5] == ["releases", "download"]:
        version_index = 5
    elif parsed.netloc == "raw.githubusercontent.com" and len(parts) >= 5:
        version_index = 3
    else:
        raise SyncError(f"Unsupported upstream release URL: {url}")
    if parts[version_index] != old_ver:
        raise SyncError(f"Upstream release URL does not contain its exact old tag: {url}")
    parts[version_index] = new_ver
    if parsed.netloc == "github.com":
        # Versioned release filenames use a separate, delimited token.
        old_bare = old_ver.removeprefix("v")
        new_bare = new_ver.removeprefix("v")
        replacements = {old_ver: new_ver, old_bare: new_bare}
        for old, new in replacements.items():
            suffix = f"-{old}."
            if suffix in parts[-1]:
                stem, separator, extension = parts[-1].rpartition(suffix)
                if separator and extension.isalpha():
                    parts[-1] = f"{stem}-{new}.{extension}"
                    break
    return urlunsplit(parsed._replace(path="/".join(parts)))


def sha256_url(url: str, cache: dict[str, str]) -> str:
    if url in cache:
        return cache[url]
    payload = http_get(url)
    digest = hashlib.sha256(payload).hexdigest()
    cache[url] = digest
    return digest


def verify_manifest(manifest: dict) -> list[str]:
    errors: list[str] = []
    cache: dict[str, str] = {}
    entries: list[tuple[str, str, str]] = []
    for asset in manifest.get("assets", []):
        entries.append((asset.get("id", "?"), asset.get("url", ""), asset.get("sha256", "")))
    for name, pin in runtime_pins(manifest):
        if pin_is_valid(pin):
            entries.append((name, pin["url"], pin["sha256"]))
        else:
            errors.append(f"{name}: invalid runtime pin")
    for name, url, expected in entries:
        if not url.startswith("https://") or "/releases/latest/" in url:
            errors.append(f"{name}: url is not a pinned https url: {url}")
            continue
        if not re.fullmatch(r"[0-9a-f]{64}", expected or ""):
            errors.append(f"{name}: sha256 is not 64 lowercase hex")
            continue
        try:
            actual = sha256_url(url, cache)
        except Exception as exc:
            errors.append(f"{name}: failed to fetch {url}: {exc}")
            continue
        if actual != expected:
            errors.append(f"{name}: sha256 mismatch for {url}: manifest {expected}, actual {actual}")
    return errors

def main() -> int:
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    if "--verify" in sys.argv:
        errors = verify_manifest(manifest)
        for error in errors:
            print(f"verify: {error}", file=sys.stderr)
        if errors:
            return 1
        print("verify complete: every manifest hash matches its pinned url")
        return 0
    if "--check" in sys.argv:
        missing = [a["id"] for a in manifest["assets"]
                   if not re.fullmatch(r"[0-9a-f]{64}", a.get("sha256", ""))
                   or not a.get("url", "").startswith("https://")
                   or "/releases/latest/" in a.get("url", "")
                   or (a.get("version") and a["version"] not in a.get("url", ""))]
        ids = [a.get("id") for a in manifest["assets"]]
        missing += [f"duplicate:{i}" for i in sorted({i for i in ids if ids.count(i) > 1})]
        missing += [name for name, pin in runtime_pins(manifest) if not pin_is_valid(pin)]
        if missing:
            print("Run Upstream Asset Sync and review these hashes:", *missing, file=sys.stderr)
            return 1
        return 0
    changed = False
    breaking = False
    tag_cache: dict[str, str | None] = {}
    hash_cache: dict[str, str] = {}

    for asset in manifest.get("assets", []):
        repo = asset.get("repo", "")
        old_ver = asset.get("version", "")
        old_url = asset.get("url", "")
        is_pinned = bool(asset.get("pinned", False))

        if not is_pinned:
            if repo not in tag_cache:
                tag_cache[repo] = latest_release_tag(repo)
            new_ver = tag_cache[repo]

            if new_ver and new_ver != old_ver and old_ver and old_ver in old_url:
                new_url = substitute_version(old_url, old_ver, new_ver)
                new_hash = sha256_url(new_url, hash_cache)
                old_maj = major_version(old_ver)
                new_maj = major_version(new_ver)
                if old_maj is not None and new_maj is not None and new_maj > old_maj:
                    breaking = True
                asset["version"] = new_ver
                asset["url"] = new_url
                asset["sha256"] = new_hash
                changed = True

        if not asset.get("sha256"):
            asset["sha256"] = sha256_url(asset["url"], hash_cache)
            changed = True

    if any(not a.get("sha256") for a in manifest["assets"]):
        print("Incomplete asset hashes, leaving manifest unchanged", file=sys.stderr)
        return 1
    pins_changed = sync_runtime_pins(manifest)
    if pins_changed is None:
        print("Runtime pin sync failed, leaving manifest unchanged", file=sys.stderr)
        return 1
    changed = changed or pins_changed
    if changed:
        MANIFEST_PATH.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

    gh_out = os.environ.get("GITHUB_OUTPUT")
    if gh_out:
        with open(gh_out, "a", encoding="utf-8") as fh:
            fh.write(f"changed={'true' if changed else 'false'}\n")
            fh.write(f"breaking={'true' if breaking else 'false'}\n")

    print(f"sync complete: changed={changed} breaking={breaking}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except SyncError as exc:
        print(f"sync failed: {exc}", file=sys.stderr)
        print("manifest.json left unchanged", file=sys.stderr)
        raise SystemExit(1) from None
