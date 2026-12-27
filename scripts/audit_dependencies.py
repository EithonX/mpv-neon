"""Audit the registry graph including the reviewed temporary zbus backport."""
import hashlib
import json
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
VENDOR = "vendor/zbus-5.19.0"
VERSION = "5.19.0"
UPSTREAM_SHA = "5db4be7c075cb421e4b7ee645541604239bd243ba7c357511f4ff3a74b555907"
VENDOR_SHA = "ca655dbd93ee366415e73e94f4ba1da274f2a263b29deaa6ef55b30e89abcc7a"
ADVISORY = "RUSTSEC-2026-0724"
ADVISORY_SHA = "cf12573ee76c18ad8af1461279d58c425253a11ae2761af89c345a2ca2e1df52"
WORKSPACE = {"neon-cli", "neon-core", "neon-plugin"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def checked_stat(path):
    info = path.lstat()
    require(not stat.S_ISLNK(info.st_mode)
            and not (getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT),
            f"Linked vendor path: {path}")
    return info


def require_directory(path):
    require(stat.S_ISDIR(checked_stat(path).st_mode),
            f"Not a regular vendor directory: {path}")


def vendor_digest(root):
    require_directory(root.parent)
    require_directory(root)
    files = []

    def visit(directory):
        for path in sorted(directory.iterdir(), key=lambda entry: entry.name):
            info = checked_stat(path)
            if stat.S_ISDIR(info.st_mode):
                visit(path)
            else:
                require(stat.S_ISREG(info.st_mode), f"Non-regular vendor path: {path}")
                files.append((path.relative_to(root).as_posix(), hashlib.sha256(path.read_bytes()).hexdigest()))

    visit(root)
    return hashlib.sha256(json.dumps(files, separators=(",", ":")).encode()).hexdigest()


def check_cargo_config(root):
    for name in ("config", "config.toml"):
        path = root / ".cargo" / name
        if path.exists() or path.is_symlink():
            config = tomllib.loads(path.read_text())
            require(not ({"source", "patch", "replace", "paths"} & config.keys()),
                    f"Unsupported Cargo source override in {name}")


def registry_lock(lock, manifest):
    require(manifest.get("patch") == {"crates-io": {"zbus": {"path": VENDOR}}}
            and "replace" not in manifest, "Unexpected Cargo registry override")
    original = tomllib.loads(lock)
    require("patch" not in original, "Unused lockfile override")
    packages = original["package"]
    local = [p for p in packages if "source" not in p]
    require(len(local) == len(WORKSPACE) + 1
            and {p["name"] for p in local} == WORKSPACE | {"zbus"},
            "Unexpected local Cargo package")
    zbus = [p for p in packages if p["name"] == "zbus"]
    require(len(zbus) == 1 and zbus[0]["version"] == VERSION
            and "source" not in zbus[0] and "checksum" not in zbus[0],
            "Unexpected zbus package identity")
    for p in packages:
        if "source" in p:
            require(p["source"] == REGISTRY
                    and re.fullmatch(r"[0-9a-f]{64}", p.get("checksum", "")),
                    f"Unsupported audit source: {p['name']}")
    start = f'[[package]]\nname = "zbus"\nversion = "{VERSION}"\n'
    require(lock.count(start) == 1, "Unexpected zbus lockfile encoding")
    replacement = start + f'source = "{REGISTRY}"\nchecksum = "{UPSTREAM_SHA}"\n'
    audit_lock = lock.replace(start, replacement)
    zbus[0].update(source=REGISTRY, checksum=UPSTREAM_SHA)
    require(tomllib.loads(audit_lock) == original, "Audit lock differs beyond zbus identity")
    return audit_lock, len(packages)


def check_report(report, exit_code, package_count):
    require(exit_code == 1, f"Unexpected cargo-audit exit code: {exit_code}")
    require(report["lockfile"]["dependency-count"] == package_count,
            "Cargo audit did not inspect the expected lockfile")
    database = report["database"]
    require(database["advisory-count"] > 0 and database["last-updated"]
            and re.fullmatch(r"[0-9a-f]{40}", database["last-commit"]),
            "Missing advisory database provenance")
    settings = report["settings"]
    require(settings["ignore"] == [] and settings["target_arch"] == []
            and settings["target_os"] == [] and settings["severity"] is None
            and set(settings["informational_warnings"]) == {"unmaintained", "unsound", "notice"},
            "Cargo audit applied vulnerability filters")
    vulns = report["vulnerabilities"]
    require(vulns["found"] is True and vulns["count"] == 1 and len(vulns["list"]) == 1,
            "Expected exactly the reviewed upstream advisory; inspect the full report")
    finding = vulns["list"][0]
    advisory, package = finding["advisory"], finding["package"]
    require(advisory["id"] == ADVISORY and advisory["package"] == "zbus"
            and package["name"] == "zbus" and package["version"] == VERSION
            and package["source"] == REGISTRY and package["checksum"] == UPSTREAM_SHA,
            "Unexpected advisory or package identity")
    reviewed = {key: finding[key] for key in ("advisory", "versions", "affected")}
    review_sha = hashlib.sha256(json.dumps(reviewed, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    require(review_sha == ADVISORY_SHA, "Reviewed advisory has changed; review the backport again")
    for warnings in report["warnings"].values():
        for warning in warnings:
            require(warning["package"]["name"] != "zbus", "New advisory or warning for vendored zbus")


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Use: python3 scripts/audit_dependencies.py /absolute/path/to/cargo-audit")
    try:
        check_cargo_config(ROOT)
        require(vendor_digest(ROOT / VENDOR) == VENDOR_SHA,
                "Vendored zbus differs from the reviewed security backport")
        lock, count = registry_lock((ROOT / "Cargo.lock").read_text(),
                                    tomllib.loads((ROOT / "Cargo.toml").read_text()))
        executable = Path(sys.argv[1]).resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix="neon-audit-") as work:
            path = Path(work) / "Cargo.lock"
            path.write_text(lock, encoding="utf-8", newline="\n")
            result = subprocess.run(
                [str(executable), "audit", "--json", "--file", str(path),
                 "--db", str(Path(work) / "advisory-db"),
                 "--url", "https://github.com/RustSec/advisory-db.git"],
                cwd=work, stdout=subprocess.PIPE, text=True, check=False,
            )
        print(result.stdout, flush=True)
        check_report(json.loads(result.stdout), result.returncode, count)
    except (OSError, ValueError, TypeError, KeyError) as error:
        raise SystemExit(f"Dependency audit failed: {error}") from error
    print(f"{ADVISORY}: reviewed local zbus backport verified; all registry vulnerabilities audited.")


if __name__ == "__main__":
    main()
