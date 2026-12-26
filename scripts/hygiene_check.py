#!/usr/bin/env python3
"""Repository hygiene gate for formatting, comment discipline, and leak prevention."""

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
    ".conf",
}
SOURCE_EXTS = {".rs", ".lua", ".py", ".sh", ".ps1"}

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
    re.compile(r"\bi[3579]-\d{4,5}[A-Z]{1,3}\b", re.IGNORECASE),
    re.compile(r"\bDESKTOP-[A-Z0-9]{6,}\b", re.IGNORECASE),
    re.compile(r"/home/(?!user\b|example\b)[A-Za-z0-9._-]+/"),
    re.compile(r"/Users/(?!user\b|example\b|shared\b)[A-Za-z0-9._-]+/"),
]

ASCII_BANNER_RE = re.compile(r"(={6,}|#{6,}|\*{6,})")
NUMBERED_STEP_COMMENT_RE = re.compile(r"^\s*(//|#|--)\s*\d+\.\s+")
EMOJI_RE = re.compile("[\U0001F300-\U0001FAFF\U00002600-\U000027BF]")


def should_scan(path: Path) -> bool:
    if any(part in SKIP_DIRS for part in path.parts):
        return False
    if path.name in {"hygiene_check.py", "Cargo.lock", "LICENSE"}:
        return False
    return path.suffix.lower() in TEXT_EXTS


def main() -> int:
    violations: list[str] = []

    if (ROOT / "neon-state.json").exists():
        violations.append("neon-state.json: stray runtime state file present at repository root")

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

        is_source = path.suffix.lower() in SOURCE_EXTS
        if rel.as_posix().startswith("ui/neon_ui/") and re.search(
            r"\b(?:subprocess(?:_detached)?|os\s*\.\s*execute|io\s*\.\s*popen)\b"
            r"|\bcommandv?(?:_async)?\s*\(\s*[\"']run\b"
            r"|\bcommand_native(?:_async)?\s*\([^)]*[\"'](?:run|subprocess)[\"']"
            r"|\butils\s*\.\s*subprocess\b",
            text,
        ):
            violations.append(f"{rel}: UI scripts cannot run external processes")

        if (rel.as_posix().startswith("ui/neon_ui/") and rel.name != "renderer.lua"
                and re.search(r"\bmp\s*\.\s*osd_message\s*\(", text)):
            violations.append(f"{rel}: use the bounded renderer.notice duration interface")

        for lineno, line in enumerate(text.splitlines(), start=1):
            if "\u2014" in line:
                violations.append(f"{rel}:{lineno}: contains forbidden em dash")
            if EMOJI_RE.search(line):
                violations.append(f"{rel}:{lineno}: contains emoji")
            if ASCII_BANNER_RE.search(line):
                violations.append(f"{rel}:{lineno}: contains decorative ASCII banner")
            if is_source and NUMBERED_STEP_COMMENT_RE.search(line):
                violations.append(f"{rel}:{lineno}: contains numbered step comment")
            low = line.lower()
            if rel.suffix == ".rs":
                low = low.replace(".unlock()", "")
            for word in BANNED_WORDS:
                if re.search(rf"\b{re.escape(word)}\b", low):
                    violations.append(f"{rel}:{lineno}: contains banned word '{word}'")
            for pat in LEAK_PATTERNS:
                if pat.search(line):
                    violations.append(f"{rel}:{lineno}: matches forbidden legacy/leak pattern")

    if violations:
        print("Repo hygiene check FAILED:", file=sys.stderr)
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        return 1

    print("Repo hygiene check PASSED: 0 violations.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
