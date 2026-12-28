"""Audit the actual locked registry graph, rejecting source overrides and vulnerabilities."""
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
WORKSPACE = {"neon-cli", "neon-core", "neon-plugin"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_cargo_config(root):
    for name in ("config", "config.toml"):
        path = root / ".cargo" / name
        if path.exists() or path.is_symlink():
            config = tomllib.loads(path.read_text())
            require(not ({"source", "patch", "replace", "paths"} & config.keys()),
                    f"Unsupported Cargo source override in {name}")


def registry_lock(lock, manifest):
    require(not ({"patch", "replace"} & manifest.keys()), "Unexpected Cargo registry override")
    original = tomllib.loads(lock)
    require("patch" not in original, "Unused lockfile override")
    packages = original["package"]
    local = [p for p in packages if "source" not in p]
    require(len(local) == len(WORKSPACE)
            and {p["name"] for p in local} == WORKSPACE,
            "Unexpected local Cargo package")
    for p in packages:
        if "source" in p:
            require(p["source"] == REGISTRY
                    and re.fullmatch(r"[0-9a-f]{64}", p.get("checksum", "")),
                    f"Unsupported audit source: {p['name']}")
    return len(packages)


def check_report(report, exit_code, package_count):
    require(exit_code == 0, f"Unexpected cargo-audit exit code: {exit_code}")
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
    require(vulns["found"] is False and vulns["count"] == 0 and vulns["list"] == [],
            "Vulnerabilities detected; inspect the full report")
    for warnings in report["warnings"].values():
        for warning in warnings:
            require(warning["package"]["name"] != "zbus", "New advisory or warning for zbus")


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Use: python3 scripts/audit_dependencies.py /absolute/path/to/cargo-audit")
    try:
        check_cargo_config(ROOT)
        path = ROOT / "Cargo.lock"
        count = registry_lock(path.read_text(), tomllib.loads((ROOT / "Cargo.toml").read_text()))
        executable = Path(sys.argv[1]).resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix="neon-audit-") as work:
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
    print("All locked registry vulnerabilities audited; no vulnerabilities found.")


if __name__ == "__main__":
    main()
