"""Re-run integration checks locally and list every acceptance case with its evidence."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import sys

ROOT = Path(__file__).resolve().parents[1]


def run():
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

    def execute(args, **kwargs):
        print(*args, flush=True)
        try:
            return subprocess.run(args, cwd=ROOT, check=True, **kwargs)
        except subprocess.CalledProcessError as failure:
            if failure.stdout:
                print(failure.stdout, flush=True)
            raise

    execute(["cargo", "build", "--workspace", "--locked"])
    with tempfile.TemporaryDirectory() as tmp:
        files = {name: Path(tmp) / name for name in ["selection", "chapter", "picture"]}
        env = dict(os.environ)
        env.pop("NEON_SELECTION_JSON", None)
        for key, path in files.items():
            env[f"NEON_{key.upper()}_OUT"] = str(path)
        output = execute(
            ["cargo", "test", "--workspace", "--locked", "--", "--format=pretty"],
            env=env,
            stdout=subprocess.PIPE,
            text=True,
        )
        tests = re.findall(r"^test ([^ ]+) \.\.\. ok$", output.stdout, re.MULTILINE)
        results = {k: json.loads(p.read_bytes()) for k, p in files.items()}
    baseline = json.loads((ROOT / "evidence/actual.json").read_text())
    if baseline != results:
        raise SystemExit("Production adapter outputs changed")
    lua_checks = ("ui_smoke", "ui_edge", "preview_smoke")
    evidence = {}
    for group in ["selection", "chapter"]:
        for key in results[group]:
            evidence[key] = {"adapter": group}
    for key, case in cases.items():
        observed = {}
        if "excluded" in case:
            observed["excluded"] = case["excluded"]
        if "runtime" in case:
            observed["related_checks"] = list(case["runtime"])
        if "test_prefix" in case:
            matched = [
                t for t in tests if t.split("::")[-1].startswith(case["test_prefix"])
            ]
            if not matched:
                raise SystemExit(f"Missing Rust evidence for {key}")
            observed["related_tests"] = matched
        if case.get("adapter") == "picture":
            matches = [k for k in results["picture"] if k.startswith(key)]
            if not matches:
                raise SystemExit(f"Missing picture evidence for {key}")
            observed["picture_cases"] = matches
        if "lua" in case:
            if case["lua"] not in lua_checks:
                raise SystemExit(f"Unknown Lua suite for {key}")
            observed.setdefault("related_checks", []).append(case["lua"] + ".lua")
        evidence[key] = observed or {"review_required": True}

    for script in sorted({f for row in cases.values() for f in row.get("runtime", [])}):
        if not re.fullmatch(r"[a-z0-9_]+\.py", script):
            raise SystemExit("Invalid script")
        execute([sys.executable, "scripts/" + script])
    lua = os.environ.get("NEON_LUA", "lua")
    for file in lua_checks:
        execute([lua, "scripts/" + file + ".lua"])
    execute([sys.executable, "scripts/render_ui.py"])
    report.write_text(json.dumps(evidence, sort_keys=True, indent=2) + "\n")
    print(
        len(evidence),
        "cases indexed,",
        sum("review_required" in v for v in evidence.values()),
        "without mapped evidence",
    )


if __name__ == "__main__":
    run()
