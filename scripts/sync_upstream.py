#!/usr/bin/env python3
"""Checks upstream GitHub releases for manifest.json entries and refreshes SHA-256 hashes."""

from __future__ import annotations

import datetime
import errno
import hashlib
import http.client
from email.utils import parsedate_to_datetime
import json
import os
import re
import socket
import sys
import tempfile
import time
import urllib.error
import urllib.request
from urllib.parse import quote, urlsplit, urlunsplit
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST_PATH = ROOT / "manifest.json"
USER_AGENT = "neon-upstream-sync/1.0"
MAX_PAYLOAD_BYTES = 64 * 1024 * 1024
MAX_RUNTIME_BYTES = 512 * 1024 * 1024
HASH_CHUNK_BYTES = 1024 * 1024
VISUAL_FIXTURE_BYTES = 2 * 1024 * 1024
FIXTURE_ATTEMPTS = 4
MAX_RETRY_DELAY = 30
TRANSIENT_HTTP = {429, 500, 502, 503, 504}


class SyncError(Exception):
    pass


class RetryableFetch(SyncError):
    def __init__(self, message, retry_after=0):
        super().__init__(message)
        self.retry_after = retry_after


def retry_after_seconds(value):
    if not value:
        return 0
    try:
        if value.isdecimal():
            return int(value)
        date = parsedate_to_datetime(value)
        if date is not None and date.tzinfo is not None:
            return max(0, (date - datetime.datetime.now(datetime.timezone.utc)).total_seconds())
    except (ValueError, OverflowError, TypeError):
        pass
    return 0


def transient_transport(error):
    return (
        isinstance(error, (TimeoutError, ConnectionError, http.client.IncompleteRead))
        or isinstance(error, socket.gaierror) and error.errno == socket.EAI_AGAIN
        or isinstance(error, OSError) and error.errno in {errno.ENETUNREACH, errno.EHOSTUNREACH}
    )


DOWNLOAD_HOSTS = {
    "github.com", "api.github.com", "raw.githubusercontent.com",
    "gist.githubusercontent.com", "release-assets.githubusercontent.com",
    "objects.githubusercontent.com", "github-releases.githubusercontent.com",
}


class GitHubRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        parsed = urlsplit(newurl)
        if parsed.scheme != "https" or parsed.netloc not in DOWNLOAD_HOSTS:
            raise SyncError("Upstream download redirected outside GitHub HTTPS")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def http_open(url: str, *, revalidate: bool = False, accept: str | None = None):
    headers = {"User-Agent": USER_AGENT}
    if revalidate:
        headers["Cache-Control"] = "no-cache"
    if accept is not None:
        headers["Accept"] = accept
    token = os.environ.get("GITHUB_TOKEN")
    if urlsplit(url).scheme != "https" or urlsplit(url).netloc not in DOWNLOAD_HOSTS:
        raise SyncError(f"GitHub HTTPS required: {url}")
    req = urllib.request.Request(url, headers=headers)
    if token and urlsplit(url).netloc == "api.github.com":
        req.add_unredirected_header("Authorization", f"Bearer {token}")
    try:
        return urllib.request.build_opener(GitHubRedirect()).open(req, timeout=30)
    except urllib.error.HTTPError as exc:
        with exc:
            if exc.code in TRANSIENT_HTTP:
                raise RetryableFetch(f"failed to fetch {url}: {exc}",
                                     retry_after_seconds(exc.headers.get("Retry-After"))) from exc
            raise SyncError(f"failed to fetch {url}: {exc}") from exc
    except (urllib.error.URLError, OSError, http.client.HTTPException) as exc:
        error = exc.reason if isinstance(exc, urllib.error.URLError) else exc
        failure = RetryableFetch if transient_transport(error) else SyncError
        raise failure(f"failed to fetch {url}: {exc}") from exc


def bounded_chunks(url: str, limit: int, *, revalidate: bool = False, accept: str | None = None):
    with http_open(url, revalidate=revalidate, accept=accept) as resp:
        declared = resp.headers.get("Content-Length")
        if declared is not None and (not declared.isdecimal() or int(declared) > limit):
            raise SyncError(f"invalid or oversized response from {url} ({limit // (1024 * 1024)} MiB cap)")
        total = 0
        while True:
            try:
                chunk = resp.read(min(HASH_CHUNK_BYTES, limit - total + 1))
            except (OSError, http.client.HTTPException) as exc:
                failure = RetryableFetch if transient_transport(exc) else SyncError
                raise failure(f"failed to read {url}: {exc}") from exc
            if not chunk:
                break
            total += len(chunk)
            if total > limit:
                raise SyncError(f"response from {url} exceeds the {limit // (1024 * 1024)} MiB size cap")
            yield chunk
        if declared is not None and int(declared) != total:
            raise RetryableFetch(f"incomplete response from {url}")
        if not total:
            raise SyncError(f"empty response from {url}")


def http_get(url: str) -> bytes:
    return b"".join(bounded_chunks(url, MAX_PAYLOAD_BYTES))


def fixture_bytes(name, url, limit, *, accept=None):
    for attempt in range(FIXTURE_ATTEMPTS):
        try:
            return b"".join(bounded_chunks(url, limit, revalidate=True, accept=accept))
        except RetryableFetch as exc:
            if attempt + 1 == FIXTURE_ATTEMPTS:
                raise
            delay = max(2**attempt, exc.retry_after)
            if delay > MAX_RETRY_DELAY:
                raise SyncError(f"{name}: server retry delay exceeds fixture download budget") from exc
            print(f"{name}: {exc}; retrying in {delay:g}s ({attempt + 2}/{FIXTURE_ATTEMPTS})",
                  file=sys.stderr, flush=True)
            time.sleep(delay)


def raw_contents_api(asset):
    parsed = pinned_url_parts(asset.get("url"))
    if not parsed or parsed[0] != "raw.githubusercontent.com" or not asset_url_matches(asset):
        return None
    _, parts = parsed
    owner, repo, ref, *path = parts
    if not all(re.fullmatch(r"[A-Za-z0-9_.-]+", name) for name in (owner, repo)):
        return None
    file_path = "/".join(quote(part, safe="") for part in path)
    return f"https://api.github.com/repos/{owner}/{repo}/contents/{file_path}?ref={quote(ref, safe='')}"


def fetch_pinned(asset: dict, limit: int = MAX_PAYLOAD_BYTES, *, cache_dir: Path | None = None) -> bytes:
    name, url, expected = asset["id"], asset["url"], asset["sha256"]
    if not isinstance(expected, str) or not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise SyncError(f"{name} has an invalid checksum")
    cache_path = None
    if cache_dir is not None:
        cache_dir.mkdir(parents=True, exist_ok=True)
        cache_path = cache_dir / expected
        if cache_dir.is_symlink() or cache_path.is_symlink():
            raise SyncError(f"{name}: linked fixture cache path")
        if cache_path.exists():
            if not cache_path.is_file():
                raise SyncError(f"{name}: non-regular fixture cache entry")
            with cache_path.open("rb") as source:
                data = source.read(limit + 1)
            if 0 < len(data) <= limit and hashlib.sha256(data).hexdigest() == expected:
                return data
            print(f"{name}: invalid cached fixture; downloading verified bytes", file=sys.stderr, flush=True)
    try:
        data = fixture_bytes(name, url, limit)
    except RetryableFetch:
        fallback = raw_contents_api(asset)
        if fallback is None:
            raise
        print(f"{name}: raw CDN unavailable; fetching the same pinned file via GitHub Contents API",
              file=sys.stderr, flush=True)
        data = fixture_bytes(name, fallback, limit, accept="application/vnd.github.raw+json")
    if hashlib.sha256(data).hexdigest() != expected:
        raise SyncError(f"{name} checksum mismatch")
    if cache_path is not None:
        temporary = None
        try:
            with tempfile.NamedTemporaryFile(dir=cache_dir, delete=False) as output:
                temporary = Path(output.name)
                output.write(data)
            temporary.replace(cache_path)
        finally:
            if temporary is not None:
                temporary.unlink(missing_ok=True)
    return data


def latest_release(repo: str) -> dict | None:
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo) or any(part in (".", "..") for part in repo.split("/")):
        raise SyncError("Invalid upstream repository name")
    url = f"https://api.github.com/repos/{repo}/releases/latest"
    try:
        data = json.loads(http_get(url).decode("utf-8"))
    except json.JSONDecodeError as exc:
        raise SyncError(f"invalid JSON from {url}: {exc}") from exc
    if not isinstance(data, dict):
        raise SyncError(f"unexpected release payload from {url}")
    return data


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


def pinned_url_parts(url: object) -> tuple[str, list[str]] | None:
    if not isinstance(url, str):
        return None
    try:
        parsed = urlsplit(url)
    except ValueError:
        return None
    parts = parsed.path.split("/")[1:]
    if (
        parsed.scheme != "https" or parsed.query or parsed.fragment
        or parsed.netloc not in {"github.com", "raw.githubusercontent.com", "gist.githubusercontent.com"}
        or not parts or any(not part or part in (".", "..") or "%" in part or "\\" in part or any(ord(c) < 32 for c in part) for part in parts)
    ):
        return None
    return parsed.netloc, parts


def release_url_matches(url: object, version: object, repo: str | None = None) -> bool:
    parsed = pinned_url_parts(url)
    if not parsed or not isinstance(version, str):
        return False
    host, parts = parsed
    return (
        host == "github.com" and len(parts) == 6
        and parts[2:5] == ["releases", "download", version]
        and bool(version) and version != "latest"
        and (repo is None or "/".join(parts[:2]).casefold() == repo.casefold())
    )


def asset_url_matches(asset: dict) -> bool:
    parsed = pinned_url_parts(asset.get("url"))
    version, repo = asset.get("version"), asset.get("repo")
    if not parsed or not isinstance(version, str) or not isinstance(repo, str):
        return False
    host, parts = parsed
    if host == "github.com":
        return release_url_matches(asset["url"], version, repo)
    if host == "raw.githubusercontent.com":
        return len(parts) >= 4 and "/".join(parts[:2]).casefold() == repo.casefold() and parts[2] == version
    return (
        host == "gist.githubusercontent.com" and asset.get("pinned") is True
        and len(parts) == 5 and parts[0].casefold() == repo.split("/")[0].casefold()
        and re.fullmatch(r"[0-9a-f]{32}", parts[1]) is not None
        and parts[2:4] == ["raw", version]
        and re.fullmatch(r"[0-9a-f]{40}", version) is not None
    )


def pin_is_valid(pin: object, repo: str | None = None) -> bool:
    return (
        isinstance(pin, dict)
        and release_url_matches(pin.get("url"), pin.get("version"), repo)
        and re.fullmatch(r"[0-9a-f]{64}", pin.get("sha256", "")) is not None
    )


def runtime_pins(manifest: dict) -> list[tuple[str, object, str]]:
    bins = manifest.get("upstream_binaries", {})
    pins = []
    for tool in ("mpv_windows", "ffmpeg_windows"):
        source = bins.get(tool, {})
        for slot in ("v3", "baseline", "fallback_v3", "fallback_baseline"):
            repo = source.get("fallback_repo" if slot.startswith("fallback_") else "primary_repo", "")
            pins.append((f"{tool}.{slot}", source.get(slot), repo))
    pins.append(("ytdlp_windows", bins.get("ytdlp_windows"), "yt-dlp/yt-dlp"))
    pins.append(("deno_windows", bins.get("deno_windows"), "denoland/deno"))
    return pins


def comparable_version(tag: str) -> tuple[int, int, int] | None:
    match = re.fullmatch(r"v?(\d+)\.(\d+)(?:\.(\d+))?", tag)
    if match:
        return tuple(int(part or 0) for part in match.groups())
    match = re.fullmatch(r"(\d{4})-?(\d{2})-?(\d{2})(?:-[0-9a-f]+)?", tag)
    if match:
        try:
            date = datetime.date(*map(int, match.groups()))
            return date.year, date.month, date.day
        except ValueError:
            return None
    return None


def transition_requires_review(old: str, new: str) -> bool:
    if old == new:
        return False
    previous, candidate = comparable_version(old), comparable_version(new)
    if previous is None or candidate is None:
        raise SyncError(f"Cannot order upstream versions {old!r} and {new!r}; review manually")
    if candidate < previous:
        raise SyncError(f"Refusing upstream downgrade from {old} to {new}")
    return candidate == previous or candidate[0] != previous[0] or (previous[0] == 0 and candidate[1] != previous[1])


def sync_runtime_pins(manifest: dict) -> tuple[bool, bool] | None:
    bins = manifest.setdefault("upstream_binaries", {})
    cache: dict[str, dict | None] = {}

    def release(repo: str) -> dict | None:
        if repo not in cache:
            cache[repo] = latest_release(repo)
        return cache[repo]

    changed = False
    review = False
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
            if not pin_is_valid(pin, repo):
                print(f"warn: no pinned {tool}.{slot} asset in {repo}", file=sys.stderr)
                return None
            if source.get(slot) != pin:
                old = source.get(slot, {})
                if isinstance(old, dict) and old.get("version"):
                    if old["version"] == pin["version"] and old.get("sha256") != pin["sha256"]:
                        raise SyncError(f"Upstream asset changed at the same version: {tool}.{slot}")
                    review |= transition_requires_review(old["version"], pin["version"])
                source[slot] = pin
                changed = True
    for tool, repo, asset_name in (
        ("ytdlp_windows", "yt-dlp/yt-dlp", "yt-dlp.exe"),
        ("deno_windows", "denoland/deno", "deno-x86_64-pc-windows-msvc.zip"),
    ):
        found = release(repo)
        pin = select_release_asset(found, asset_name) if found else None
        if not pin_is_valid(pin, repo):
            print(f"warn: no pinned {tool} asset in {repo}", file=sys.stderr)
            return None
        if bins.get(tool) != pin:
            old = bins.get(tool, {})
            if isinstance(old, dict) and old.get("version"):
                if old["version"] == pin["version"] and old.get("sha256") != pin["sha256"]:
                    raise SyncError(f"Upstream asset changed at the same version: {tool}")
                review |= transition_requires_review(old["version"], pin["version"])
            bins[tool] = pin
            changed = True
    for stale in ("ytdlp_windows_url", "deno_latest_url", "deno_zip_template"):
        if bins.pop(stale, None) is not None:
            changed = True
    return changed, review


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


def sha256_url(url: str, cache: dict[tuple[str, int], str], limit: int = MAX_PAYLOAD_BYTES) -> str:
    key = (url, limit)
    if key not in cache:
        digest = hashlib.sha256()
        for chunk in bounded_chunks(url, limit):
            digest.update(chunk)
        cache[key] = digest.hexdigest()
    return cache[key]


def verified_release_asset_digest(release: dict, url: str, cache: dict[tuple[str, int], str]) -> str:
    assets = release.get("assets")
    if not isinstance(assets, list):
        raise SyncError("Invalid upstream release assets")
    name = urlsplit(url).path.rsplit("/", 1)[-1]
    matches = [
        asset for asset in assets
        if isinstance(asset, dict) and asset.get("name") == name
    ]
    if len(matches) != 1:
        raise SyncError(f"Missing or ambiguous upstream release asset: {name}")
    asset = matches[0]
    digest = asset.get("digest")
    if (
        asset.get("browser_download_url") != url or asset.get("state") != "uploaded"
        or not isinstance(digest, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest)
    ):
        raise SyncError(f"Missing or invalid upstream release API digest: {name}; review manually")
    if sha256_url(url, cache) != digest[7:]:
        raise SyncError(f"Upstream release download differs from its API digest: {name}")
    return digest[7:]


def verify_manifest(manifest: dict) -> list[str]:
    errors: list[str] = []
    cache: dict[tuple[str, int], str] = {}
    entries: list[tuple[str, str, str, int]] = []
    for asset in manifest.get("assets", []):
        if asset_url_matches(asset):
            entries.append((asset.get("id", "?"), asset.get("url", ""), asset.get("sha256", ""), MAX_PAYLOAD_BYTES))
        else:
            errors.append(f"{asset.get('id', '?')}: URL does not match pinned upstream repository and version")
    for name, pin, repo in runtime_pins(manifest):
        if pin_is_valid(pin, repo):
            entries.append((name, pin["url"], pin["sha256"], MAX_RUNTIME_BYTES))
        else:
            errors.append(f"{name}: invalid runtime pin")
    for name, url, expected, limit in entries:
        if not url.startswith("https://") or "/releases/latest/" in url:
            errors.append(f"{name}: url is not a pinned https url: {url}")
            continue
        if not re.fullmatch(r"[0-9a-f]{64}", expected or ""):
            errors.append(f"{name}: sha256 is not 64 lowercase hex")
            continue
        try:
            actual = sha256_url(url, cache, limit)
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
                   or not asset_url_matches(a)]
        ids = [a.get("id") for a in manifest["assets"]]
        missing += [f"duplicate:{i}" for i in sorted({i for i in ids if ids.count(i) > 1})]
        missing += [name for name, pin, repo in runtime_pins(manifest) if not pin_is_valid(pin, repo)]
        if missing:
            print("Run Upstream Asset Sync and review these hashes:", *missing, file=sys.stderr)
            return 1
        return 0
    changed = False
    breaking = False
    release_cache: dict[str, dict | None] = {}
    hash_cache: dict[tuple[str, int], str] = {}

    for asset in manifest.get("assets", []):
        repo = asset.get("repo", "")
        old_ver = asset.get("version", "")
        old_url = asset.get("url", "")
        is_pinned = bool(asset.get("pinned", False))

        if not asset_url_matches(asset):
            raise SyncError(f"Asset URL does not match declared repository and version: {asset.get('id')}")
        if not is_pinned:
            if repo not in release_cache:
                release_cache[repo] = latest_release(repo)
            release = release_cache[repo]
            new_ver = release.get("tag_name") if release else None
            if new_ver is not None and not isinstance(new_ver, str):
                raise SyncError(f"Invalid upstream release tag for {repo}")

            if new_ver and new_ver != old_ver and old_ver and old_ver in old_url:
                breaking |= transition_requires_review(old_ver, new_ver)
                new_url = substitute_version(old_url, old_ver, new_ver)
                if not asset_url_matches(dict(asset, version=new_ver, url=new_url)):
                    raise SyncError("Updated URL does not match declared repository and version")
                if urlsplit(new_url).netloc == "github.com":
                    new_hash = verified_release_asset_digest(release, new_url, hash_cache)
                else:
                    # Raw source files have no release-asset digest; the review boundary remains the PR.
                    new_hash = sha256_url(new_url, hash_cache)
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
    runtime_changed, runtime_review = pins_changed
    changed = changed or runtime_changed
    breaking = breaking or runtime_review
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
