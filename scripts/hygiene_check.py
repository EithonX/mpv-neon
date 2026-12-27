#!/usr/bin/env python3
"""Check repository boundaries, not prose style."""
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
GENERATED_NAMES = {
    "neon-state.json", "neon-history.jsonl", "neon-history.json",
    "neon-calibration.json", "neon-battery.json", "neon.toml", "neon-moments.json", "user.conf",
    "installed-versions.json", ".neon-ownership.json", ".neon-release",
}
BUILD_SUFFIXES = {".exe", ".dll", ".so", ".dylib", ".pdb", ".pyc"}
BUILD_DIRS = {"target", "__pycache__", ".pytest_cache"}
SUBPROCESS = re.compile(
    r"\b(?:subprocess(?:_detached)?|os\s*\.\s*execute|io\s*\.\s*popen)\b"
    r"|\bcommandv?(?:_async)?\s*\(\s*[\"']run\b"
    r"|\bcommand_native(?:_async)?\s*\([^)]*[\"'](?:run|subprocess)[\"']"
    r"|\butils\s*\.\s*subprocess\b",
)
OSD = re.compile(r"\bmp\s*\.\s*osd_message\s*\(")


def check_paths(paths):
    for name in paths:
        path = Path(name)
        if (path.name in GENERATED_NAMES
                or path.suffix.lower() in BUILD_SUFFIXES
                or (path.suffix == ".lock" and path.name != "Cargo.lock")
                or name.startswith("dist/")
                or path.name.startswith("neon-moments.json.")
                or any(part in BUILD_DIRS for part in path.parts)):
            yield f"{name}: generated state or build output is tracked"
        if name.startswith("ui/neon_ui/") and path.suffix == ".lua":
            text = (ROOT / path).read_text(encoding="utf-8")
            if SUBPROCESS.search(text):
                yield f"{name}: player UI must not launch external processes"
            if path.name != "renderer.lua" and OSD.search(text):
                yield f"{name}: notices must use renderer.notice"


def main():
    paths = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT)
    violations = list(check_paths(name for name in paths.decode().split("\0") if name))
    if violations:
        print("\n".join(violations), file=sys.stderr)
        return 1
    print("Repository boundaries verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
