#!/usr/bin/env python3
"""Dispatch CI only for the exact verified upstream-sync branch contents."""
from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import subprocess
import sys
from typing import Callable

BRANCH = "chore/upstream-sync"
REF = f"git/ref/heads/{BRANCH}"
MANIFEST_LIMIT = 1024 * 1024


class DispatchError(RuntimeError):
    pass


def commit_sha(value: object) -> str:
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{40}", value):
        raise DispatchError("Expected an exact commit SHA")
    return value


def branch_head(api: Callable[[str], dict]) -> str:
    return commit_sha(api(REF).get("object", {}).get("sha"))


def verified_head(api: Callable[[str], dict], base: str, expected_hash: str) -> str:
    base = commit_sha(base)
    if not re.fullmatch(r"[0-9a-f]{64}", expected_hash):
        raise DispatchError("Missing verified manifest digest")
    head = branch_head(api)
    comparison = api(f"compare/{base}...{head}")
    if (comparison.get("merge_base_commit", {}).get("sha") != base
            or comparison.get("status") != "ahead"):
        raise DispatchError("Sync branch is not based on the verified source commit")
    if [file.get("filename") for file in comparison.get("files", [])] != ["manifest.json"]:
        raise DispatchError("Sync branch changes files other than the verified manifest")
    manifest = api(f"contents/manifest.json?ref={head}")
    if (manifest.get("type") != "file" or manifest.get("encoding") != "base64"
            or not isinstance(manifest.get("size"), int)
            or not 0 < manifest["size"] <= MANIFEST_LIMIT):
        raise DispatchError("Branch manifest is not a bounded regular file")
    payload = base64.b64decode("".join(manifest["content"].split()), validate=True)
    if len(payload) != manifest["size"] or hashlib.sha256(payload).hexdigest() != expected_hash:
        raise DispatchError("Sync branch manifest differs from the verified bytes")
    if branch_head(api) != head:
        raise DispatchError("Sync branch moved during verification; rerun upstream sync")
    return head


def dispatch_command(repo: str, head: str) -> list[str]:
    return ["gh", "workflow", "run", "ci.yml", "--repo", repo, "--ref", BRANCH,
            "--field", f"expected_sha={commit_sha(head)}"]


def main() -> int:
    repo = os.environ["GH_REPO"]
    base = os.environ["SYNC_BASE_SHA"]
    expected = os.environ["SYNC_MANIFEST_SHA256"]

    def api(path: str) -> dict:
        return json.loads(subprocess.check_output(
            ["gh", "api", f"repos/{repo}/{path}"], text=True
        ))

    try:
        head = verified_head(api, base, expected)
        subprocess.run(
            dispatch_command(repo, head),
            check=True,
        )
        print(f"Dispatched CI for verified sync branch {head}")
    except (DispatchError, subprocess.CalledProcessError, ValueError, KeyError, TypeError) as exc:
        print(f"Upstream sync dispatch refused: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
