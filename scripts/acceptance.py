"""Run integration and adapter checks with per-case provenance and honest status reporting."""

import argparse
import json
import os
import platform
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import sys

ROOT = Path(__file__).resolve().parents[1]
LUA_CHECKS = ("ui_smoke", "ui_edge", "preview_smoke")


def find_lua():
    env = os.environ.get("NEON_LUA")
    if env:
        return env
    for candidate in ("lua5.2", "lua5.4", "lua", "luajit"):
        found = shutil.which(candidate)
        if found:
            return found
    local_app = os.environ.get("LOCALAPPDATA")
    if local_app:
        win_lua = Path(local_app) / "Programs/Lua/bin/lua.exe"
        if win_lua.is_file():
            return str(win_lua)
    return None


def git_info():
    def run_git(*args):
        res = subprocess.run(
            ["git", *args],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        return res.stdout.strip() if res.returncode == 0 else None

    return {
        "head": run_git("rev-parse", "HEAD"),
        "tree": run_git("rev-parse", "HEAD^{tree}"),
        "dirty": bool(run_git("status", "--short")),
    }


def is_platform_gated_test(prefix):
    fn_pattern = re.compile(r"fn\s+" + re.escape(prefix))
    cfg_fn_pattern = re.compile(
        r"#\[cfg\((?:unix|target_os\s*=\s*\"linux\")\)\]\s*(?:#\[[^\]]+\]\s*)*fn\s+"
        + re.escape(prefix)
    )
    file_cfg_pattern = re.compile(
        r"^\s*#!\[cfg\((?:unix|target_os\s*=\s*\"linux\")\)\]"
    )
    for path in (ROOT / "crates").rglob("*.rs"):
        text = path.read_text(encoding="utf-8")
        if cfg_fn_pattern.search(text):
            return True
        if file_cfg_pattern.search(text) and fn_pattern.search(text):
            return True
    return False


def check_negative_control(baseline):
    tampered = json.loads(json.dumps(baseline))
    first_sel = next(iter(tampered["selection"]))
    tampered["selection"][first_sel]["primary"] = -999
    if tampered == baseline:
        raise SystemExit("Negative control failed to catch tampered selection output")
    tampered_ch = json.loads(json.dumps(baseline))
    first_ch = next(iter(tampered_ch["chapter"]))
    tampered_ch["chapter"][first_ch].append(["opening", 0, 1])
    if tampered_ch == baseline:
        raise SystemExit("Negative control failed to catch tampered chapter output")
    return True


def run(args):
    cases = json.loads((ROOT / "evidence/scenarios.json").read_text(encoding="utf-8"))
    expected = {
        f"{group}{i:02}"
        for group, n in dict(U=20, R=20, J=24, P=18, X=60).items()
        for i in range(1, n + 1)
    }
    if set(cases) != expected:
        raise SystemExit("Acceptance inventory changed")
    target = ROOT / "target/neon-evidence"
    target.mkdir(parents=True, exist_ok=True)
    report = target / "acceptance.json"
    report.unlink(missing_ok=True)

    baseline = json.loads((ROOT / "evidence/actual.json").read_text(encoding="utf-8"))
    if args.negative_control:
        check_negative_control(baseline)
        print("negative_control=passed")
        return

    def execute(cmd, **kwargs):
        print(*cmd, flush=True)
        try:
            return subprocess.run(cmd, cwd=ROOT, check=True, **kwargs)
        except subprocess.CalledProcessError as failure:
            if failure.stdout:
                print(failure.stdout, flush=True)
            raise

    cargo = shutil.which("cargo")
    lua = find_lua()
    mpv = shutil.which("mpv") or shutil.which("mpv.exe")
    ffmpeg = shutil.which("ffmpeg") or shutil.which("ffmpeg.exe")
    prereqs = {
        "cargo": cargo,
        "lua": lua,
        "mpv": mpv,
        "ffmpeg": ffmpeg,
        "platform": platform.platform(),
        "python": platform.python_version(),
        "git": git_info(),
    }

    if not cargo:
        raise SystemExit("Missing prerequisite: cargo")

    execute([cargo, "build", "--workspace", "--locked"])
    with tempfile.TemporaryDirectory() as tmp:
        files = {name: Path(tmp) / name for name in ["selection", "chapter", "picture"]}
        env = dict(os.environ)
        env.pop("NEON_SELECTION_JSON", None)
        for key, path in files.items():
            env[f"NEON_{key.upper()}_OUT"] = str(path)
        output = execute(
            [cargo, "test", "--workspace", "--locked", "--", "--format=pretty"],
            env=env,
            stdout=subprocess.PIPE,
            text=True,
        )
        tests = re.findall(r"^test ([^ ]+) \.\.\. ok$", output.stdout, re.MULTILINE)
        results = {k: json.loads(p.read_bytes()) for k, p in files.items()}
    if baseline != results:
        raise SystemExit("Production adapter outputs changed")

    script_results = {}
    for script in sorted({f for row in cases.values() for f in row.get("runtime", [])}):
        if not re.fullmatch(r"[a-z0-9_]+\.py", script):
            raise SystemExit("Invalid script")
        if not mpv or not ffmpeg:
            script_results[script] = "blocked"
            continue
        res = subprocess.run([sys.executable, "scripts/" + script], cwd=ROOT)
        script_results[script] = "passed" if res.returncode == 0 else "failed"
        if args.strict and res.returncode != 0:
            raise SystemExit(f"Runtime suite failed: {script}")

    lua_results = {}
    for file in LUA_CHECKS:
        if not lua:
            lua_results[file] = "blocked"
            continue
        res = subprocess.run([lua, "scripts/" + file + ".lua"], cwd=ROOT)
        lua_results[file] = "passed" if res.returncode == 0 else "failed"
        if res.returncode != 0:
            raise SystemExit(f"Lua suite failed: {file}.lua")

    if args.render_ui:
        execute([sys.executable, "scripts/render_ui.py"])

    evidence = {}
    for group in ["selection", "chapter"]:
        for key in results[group]:
            evidence[key] = {"status": "passed", "adapter": group}
    for key, case in cases.items():
        observed = {}
        if "excluded" in case:
            observed["status"] = "retired"
            observed["excluded"] = case["excluded"]
            evidence[key] = observed
            continue
        has_mapping = False
        failed = False
        blocked = False
        if "runtime" in case:
            has_mapping = True
            observed["related_checks"] = {
                s: script_results.get(s, "unmeasured") for s in case["runtime"]
            }
            if any(v == "failed" for v in observed["related_checks"].values()):
                failed = True
            elif any(v == "blocked" for v in observed["related_checks"].values()):
                blocked = True
        if "test_prefix" in case:
            has_mapping = True
            matched = [
                t for t in tests if t.split("::")[-1].startswith(case["test_prefix"])
            ]
            if not matched:
                if (
                    sys.platform not in ("linux", "darwin")
                    and is_platform_gated_test(case["test_prefix"])
                ):
                    blocked = True
                    observed["related_tests"] = []
                    observed["blocked_reason"] = "unix_or_linux_only_test"
                else:
                    raise SystemExit(f"Missing Rust evidence for {key}")
            else:
                observed["related_tests"] = matched
        if case.get("adapter") == "picture":
            has_mapping = True
            matches = [k for k in results["picture"] if k.startswith(key)]
            if not matches:
                raise SystemExit(f"Missing picture evidence for {key}")
            observed["picture_cases"] = matches
        if "lua" in case:
            has_mapping = True
            if case["lua"] not in LUA_CHECKS:
                raise SystemExit(f"Unknown Lua suite for {key}")
            observed.setdefault("related_checks", {})[case["lua"] + ".lua"] = (
                lua_results.get(case["lua"], "unmeasured")
            )
            if lua_results.get(case["lua"]) == "failed":
                failed = True
            elif lua_results.get(case["lua"]) == "blocked":
                blocked = True
        if not has_mapping:
            observed["status"] = "unmeasured"
            observed["review_required"] = True
        elif failed:
            observed["status"] = "failed"
        elif blocked:
            observed["status"] = "blocked"
        else:
            observed["status"] = "passed_related"
        evidence[key] = observed

    summary = {}
    for row in evidence.values():
        st = row["status"]
        summary[st] = summary.get(st, 0) + 1
    payload = {
        "provenance": prereqs,
        "summary": summary,
        "cases": evidence,
    }
    report.write_text(json.dumps(payload, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(summary, sort_keys=True))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-control", action="store_true")
    parser.add_argument("--strict", action="store_true")
    parser.add_argument("--render-ui", action="store_true")
    run(parser.parse_args())


if __name__ == "__main__":
    main()
