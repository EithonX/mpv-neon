"""Run the production adapters and compare their fresh reports with reviewed outputs."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "crates/core/tests/fixtures"
SNAPSHOT = ROOT / "evidence/actual.json"


def run():
    with tempfile.TemporaryDirectory() as tmp:
        env = os.environ.copy()
        env.pop("NEON_SELECTION_JSON", None)
        paths = {k: Path(tmp) / k for k in ("selection", "chapter", "picture")}
        for name, path in paths.items():
            env[f"NEON_{name.upper()}_OUT"] = str(path)
        subprocess.run(["cargo", "test", "--locked", "--workspace"], cwd=ROOT, env=env, check=True)
        results = {k: json.loads(p.read_bytes()) for k, p in paths.items()}
    for key, file, size in [("selection", "selection.json", 48), ("chapter", "chapter-cases.json", 16)]:
        cases = json.loads((FIXTURES / file).read_bytes())
        expected = {c["id"]: c["expected"] for c in cases}
        if len(cases) != size or len(expected) != size or expected != results[key]:
            raise SystemExit(f"{key} adapter mismatch")
    return json.dumps(results, sort_keys=True, indent=2) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="refresh the reviewed snapshot")
    args = parser.parse_args()
    out = ROOT / "target/neon-evidence"
    out.mkdir(parents=True, exist_ok=True)
    actual = out / "actual.json"
    ledger = out / "ledger.md"
    for file in (actual, ledger):
        file.unlink(missing_ok=True)
    report = run()
    actual.write_text(report, encoding="utf-8")
    if args.write:
        SNAPSHOT.write_text(report, encoding="utf-8")
    if report != SNAPSHOT.read_text(encoding="utf-8"):
        raise SystemExit(f"Adapter output changed. Compare {actual} with {SNAPSHOT}")
    ref = subprocess.run(["git", "rev-parse", "--verify", "HEAD"], cwd=ROOT,
                                  stderr=subprocess.DEVNULL, text=True, stdout=subprocess.PIPE).stdout.strip()
    ledger.write_text(f"Source revision {ref or 'uncommitted tree'}\n\n"
                      + SNAPSHOT.with_name("ledger.md").read_text(encoding="utf-8"), encoding="utf-8")


if __name__ == "__main__":
    main()
