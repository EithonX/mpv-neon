#!/usr/bin/env python3
"""CI hygiene gate enforcing anti-slop, no-em-dash, and zero-leak rules."""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

SKIP_DIRS = {".git", "target", "__pycache__", "staging", "snapshots"}
TEXT_EXTS = {
    ".rs",
    ".lua",
    ".toml",
    ".json",
    ".md",
    ".yml",
    ".yaml",
    ".sh",
    ".ps1",
    ".py",
}

BANNED_WORDS = [
    "seamless",
    "next-gen",
    "blazing-fast",
    "cutting-edge",
    "comprehensive",
    "unlock",
    "elevate",
    "robust",
    "leverage",
    "supercharge",
    "game-changer",
    "delve",
]

LEAK_PATTERNS = [
    re.compile(r"C:\\Users\\", re.IGNORECASE),
    re.compile(r"mpv\.rocks", re.IGNORECASE),
    re.compile(r"mpv-manager", re.IGNORECASE),
]

ASCII_BANNER_RE = re.compile(r"(={6,}|#{6,}|\*{6,})")
EMOJI_RE = re.compile(
    "[\U0001F300-\U0001FAFF\U00002600-\U000027BF]"
)


def should_scan(path: Path) -> bool:
    if any(part in SKIP_DIRS for part in path.parts):
        return False
    if path.name == "anti_slop_check.py" or path.name == "Cargo.lock" or path.name == "LICENSE":
        return False
    return path.suffix.lower() in TEXT_EXTS


def main() -> int:
    violations: list[str] = []

    for path in sorted(ROOT.rglob("*")):
        if any(part in SKIP_DIRS for part in path.parts):
            continue
        if path.is_file() and path.suffix == ".lock" and path.name != "Cargo.lock":
            violations.append(f"{path.relative_to(ROOT)}: forbidden .lock file tracked")
            continue
        if not path.is_file() or not should_scan(path):
            continue

        rel = path.relative_to(ROOT)
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue

        for lineno, line in enumerate(text.splitlines(), start=1):
            if "\u2014" in line:
                violations.append(f"{rel}:{lineno}: contains forbidden em dash")
            if EMOJI_RE.search(line):
                violations.append(f"{rel}:{lineno}: contains emoji")
            if ASCII_BANNER_RE.search(line):
                violations.append(f"{rel}:{lineno}: contains decorative ASCII banner")
            low = line.lower()
            for word in BANNED_WORDS:
                if re.search(rf"\b{re.escape(word)}\b", low):
                    violations.append(f"{rel}:{lineno}: contains banned word '{word}'")
            for pat in LEAK_PATTERNS:
                if pat.search(line):
                    violations.append(f"{rel}:{lineno}: matches forbidden legacy/leak pattern")

    if violations:
        print("Anti-slop check FAILED:", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        return 1

    print("Anti-slop check PASSED: 0 violations.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
