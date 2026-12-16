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
from urllib.parse import urlsplit
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST_PATH = ROOT / "manifest.json"
USER_AGENT = "neon-upstream-sync/1.0"


def http_get(url: str) -> bytes:
    headers = {"User-Agent": USER_AGENT}
    token = os.environ.get("GITHUB_TOKEN")
    if urlsplit(url).scheme != "https":
        raise ValueError("HTTPS required")
    req = urllib.request.Request(url, headers=headers)
    if token and urlsplit(url).netloc == "api.github.com":
        req.add_unredirected_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=30) as resp:
        payload = resp.read(64 * 1024 * 1024 + 1)
        if not payload or len(payload) > 64 * 1024 * 1024:
            raise ValueError("Unexpected asset size")
        return payload


def latest_release_tag(repo: str) -> str | None:
    if "/" not in repo:
        return None
    url = f"https://api.github.com/repos/{repo}/releases/latest"
    try:
        data = json.loads(http_get(url).decode("utf-8"))
        return data.get("tag_name")
    except (urllib.error.URLError, json.JSONDecodeError):
        return None


def major_version(tag: str) -> int | None:
    m = re.search(r"(\d+)\.", tag)
    return int(m.group(1)) if m else None


def substitute_version(url: str, old_ver: str, new_ver: str) -> str:
    updated = url.replace(old_ver, new_ver)
    if old_ver.startswith("v"):
        old_bare = old_ver.lstrip("v")
        new_bare = new_ver.lstrip("v")
        if old_bare and new_bare:
            updated = updated.replace(old_bare, new_bare)
    return updated


def sha256_url(url: str, cache: dict[str, str]) -> str:
    if url in cache:
        return cache[url]
    payload = http_get(url)
    digest = hashlib.sha256(payload).hexdigest()
    cache[url] = digest
    return digest


def main() -> int:
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    if "--check" in sys.argv:
        missing = [a["id"] for a in manifest["assets"]
                   if not re.fullmatch(r"[0-9a-fA-F]{64}", a.get("sha256", ""))]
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
                try:
                    new_hash = sha256_url(new_url, hash_cache)
                except urllib.error.URLError as exc:
                    print(
                        f"warn: keeping {asset['id']} at {old_ver} (failed to fetch {new_url}: {exc})",
                        file=sys.stderr,
                    )
                else:
                    old_maj = major_version(old_ver)
                    new_maj = major_version(new_ver)
                    if old_maj is not None and new_maj is not None and new_maj > old_maj:
                        breaking = True
                    asset["version"] = new_ver
                    asset["url"] = new_url
                    asset["sha256"] = new_hash
                    changed = True

        if not asset.get("sha256"):
            try:
                asset["sha256"] = sha256_url(asset["url"], hash_cache)
                changed = True
            except urllib.error.URLError as exc:
                print(f"warn: could not hash {asset['id']}: {exc}", file=sys.stderr)

    if any(not a.get("sha256") for a in manifest["assets"]):
        print("Incomplete asset hashes, leaving manifest unchanged", file=sys.stderr)
        return 1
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
    raise SystemExit(main())
