#!/usr/bin/env python3
"""Run bounded, seeded Neon stress lanes and retain replayable logs/results."""
from __future__ import annotations

import argparse
import ctypes
from dataclasses import asdict, dataclass
import datetime as dt
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
MAX_SEED = 2_147_483_646
LANES = ("core", "ui", "native", "native-ui", "settings-model", "settings-native", "lifecycle", "calibration", "reconnect")
PROFILES = {
    "quick": dict(seeds=1, core=1000, ui=10000, native=20, native_ui=100,
                  settings=8, lifecycle=1, reconnect=2, idle=2, wall_minutes=30),
    "stress": dict(seeds=3, core=10000, ui=100000, native=150, native_ui=1000,
                   settings=32, lifecycle=3, reconnect=6, idle=10, wall_minutes=60),
    "soak": dict(seeds=4, core=25000, ui=250000, native=500, native_ui=5000,
                 settings=48, lifecycle=3, reconnect=12, idle=30, wall_minutes=110),
}
SECRETS = ("GITHUB_TOKEN", "GH_TOKEN", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN",
           "NEON_HISTORY_RESUME", "NEON_OPENSUBTITLES_KEY", "NEON_OPENSUBTITLES_TOKEN", "NEON_SUBDL_KEY")


@dataclass(frozen=True)
class Case:
    lane: str
    name: str
    command: list[str]
    env: dict[str, str]
    timeout: int


def seed_for(seed: int, offset: int) -> int:
    return ((seed - 1 + offset * 104729) % MAX_SEED) + 1


def make_plan(profile, seed, lanes, target, assets, output, lua, python, launcher=None):
    counts = PROFILES[profile]
    exe = target / "debug" / "neon"
    plan = []
    for index in range(counts["seeds"]):
        s = seed_for(seed, index)
        def add(lane, name, command, timeout, env=None):
            if lane in lanes:
                plan.append(Case(lane, f"{name}-{s}", list(map(str, command)), env or {}, timeout))
        def script(name, *args):
            return [python, f"scripts/{name}", *args]
        add("core", "core", ["cargo", "test", "--locked", "-p", "neon-core", "--test", "seeded_stress",
                               "--", "--nocapture"], 900,
            {"NEON_CORE_STRESS_SEED": str(s), "NEON_CORE_STRESS_CASES": str(counts["core"])})
        add("ui", "ui", [lua, "scripts/ui_stress.lua", "--seed", s, "--steps", counts["ui"],
                           "--trace", output / f"ui-{s}.trace"], 600)
        add("native", "native", script("native_stress.py", "--seed", s, "--iterations", counts["native"],
                                         "--assets", assets, "--vo", "null", "--timeout", 900,
                                         "--idle-seconds", counts["idle"], "--report", output / f"native-{s}.json"), 960)
        libmpv = ([launcher] if launcher else []) + script("ui_stress_native.py", "--seed", s,
            "--steps", counts["native_ui"], "--trace", output / f"native-ui-{s}.trace")
        add("native-ui", "native-ui", libmpv, 960)
        add("settings-model", "settings-model", ["cargo", "test", "--locked", "-p", "neon-cli",
             "--bin", "neon", "settings_seeded_stress", "--", "--ignored", "--nocapture"], 900,
            {"NEON_SETTINGS_STRESS_SEED": str(s), "NEON_SETTINGS_STRESS_ITERATIONS": str(counts["settings"])})
        add("settings-native", "settings-native", ["xvfb-run", "-a", "-s", "-screen 0 1600x1000x24",
             *script("settings_stress.py", "--binary", exe, "--seed", s, "--iterations",
                     counts["settings"], "--report", output / f"settings-native-{s}.json")], 900)
        # Installer scenarios exercise a full profile and can copy large binaries. Run once per
        # campaign, while the cheaper adversarial models and player scenarios cycle through seeds.
        if index == 0:
            add("lifecycle", "lifecycle", script("lifecycle_stress.py", exe, "--seed", s,
                  "--rounds", counts["lifecycle"], "--assets-dir", assets), 1200)
            add("calibration", "calibration", [lua, "scripts/calibration_smoke.lua"], 180)
            add("reconnect", "reconnect", script("native_reconnect_stress.py", "--seed", s,
                "--cases", counts["reconnect"], "--report", output / f"reconnect-{s}.json"), 900)
        if profile != "quick" and index == 0:
            add("native", "native-x11", ["xvfb-run", "-a", "-s", "-screen 0 1280x720x24",
                  *script("native_stress.py", "--seed", s, "--iterations", min(120,counts["native"]),
                          "--assets", assets, "--vo", "x11", "--timeout", 900,
                          "--idle-seconds", counts["idle"], "--report", output / f"native-x11-{s}.json")], 960)
    return plan


def enable_child_subreaper():
    # The stress runner is Linux-only and starts each case in its own session.
    # Adopt orphaned descendants ourselves: container PID 1 may not reap them.
    # In particular, xvfb-run can signal its server in an exit trap without
    # waiting for it. An unreaped zombie still makes killpg(pgid, 0) succeed.
    if sys.platform == "linux":
        pr_set_child_subreaper = 36
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(pr_set_child_subreaper, 1, 0, 0, 0) != 0:
            err = ctypes.get_errno()
            raise OSError(err, "could not enable stress descendant reaping")


def reap_group(process):
    # Only reap adopted children after Popen has reaped its own direct child.
    # Restrict waitpid to this case's process group.
    if sys.platform != "linux" or process.poll() is None:
        return
    while True:
        try:
            pid, _ = os.waitpid(-process.pid, os.WNOHANG)
        except ChildProcessError:
            return
        except InterruptedError:
            continue
        if pid == 0:
            return


def stop_group(process):
    if os.name == "posix":
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(process.pid, sig)
            except ProcessLookupError:
                break
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                pass
            if not remaining_group(process):
                break
    elif process.poll() is None:
        process.kill()
    process.wait(timeout=5)
    # SIGKILL is asynchronous; wait for and reap adopted exits.
    remaining_group(process)


def remaining_group(process):
    if os.name != "posix":
        return False
    # Poll once more after the last sleep so a child that exits and is reaped
    # during the grace period cannot be reported as a live leak.
    for attempt in range(6):
        reap_group(process)
        try:
            os.killpg(process.pid, 0)
        except ProcessLookupError:
            return False
        if attempt < 5:
            time.sleep(0.1)
    return True


def run_case(case: Case, base_env: dict[str, str], output: Path, deadline: float):
    log = output / f"{case.name}.log"
    started = time.monotonic()
    result = {"lane":case.lane,"name":case.name,"command":case.command,
              "timeout_seconds":case.timeout,"environment_overrides":case.env,"log":log.name}
    if started >= deadline:
        return {**result,"status":"not_run","reason":"campaign deadline reached","elapsed_seconds":0}
    env = {**base_env, **case.env}
    print(f"START {case.name}", flush=True)
    with log.open("w", encoding="utf-8") as out:
        process = None
        try:
            enable_child_subreaper()
            process = subprocess.Popen(case.command, cwd=ROOT, env=env, stdout=out,
                                       stderr=subprocess.STDOUT, start_new_session=os.name == "posix")
            result["returncode"] = process.wait(timeout=min(case.timeout, max(0.1, deadline-time.monotonic())))
            result["status"] = "passed" if result["returncode"] == 0 else "failed"
            if remaining_group(process):
                result.update(status="failed",reason="test left a live descendant process group")
                stop_group(process)
        except subprocess.TimeoutExpired:
            result.update(status="timeout",reason="bounded test deadline exceeded")
            if process is not None:
                stop_group(process)
        except OSError as exc:
            result.update(status="failed",reason=str(exc))
        except BaseException:
            if process is not None:
                stop_group(process)
            raise
    result["elapsed_seconds"] = round(time.monotonic()-started,2)
    print(f"{result['status'].upper()} {case.name} ({result['elapsed_seconds']}s)", flush=True)
    return result


def write_report(path, report):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(report, indent=2, sort_keys=True)+"\n", encoding="utf-8")
    tmp.replace(path)


def git_value(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=PROFILES, default="stress")
    parser.add_argument("--seed", type=int, default=20261228)
    parser.add_argument("--only", choices=LANES, action="append", help="Run selected lanes (repeatable)")
    parser.add_argument("--output", type=Path, help="Fresh report directory")
    parser.add_argument("--target-dir", type=Path, default=Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")))
    parser.add_argument("--assets", type=Path, help="Existing verified Lite stress assets (otherwise fetch pinned fixtures)")
    parser.add_argument("--cache-dir", type=Path, default=ROOT / ".neon-fixture-cache")
    parser.add_argument("--lua", default=shutil.which("lua5.2") or shutil.which("lua5.4") or "lua")
    parser.add_argument("--python", default=sys.executable, help="Interpreter for native Python journeys")
    parser.add_argument("--libmpv-launcher", help="Optional executable wrapper for native libmpv Python only")
    parser.add_argument("--skip-build", action="store_true", help="Use already-built binaries at --target-dir")
    parser.add_argument("--plan", action="store_true", help="Print deterministic plan without running anything")
    args = parser.parse_args(argv)
    if not 1<=args.seed<=MAX_SEED:
        parser.error(f"seed must be 1..{MAX_SEED}")
    if sys.platform != "linux" and not args.plan:
        parser.error("Linux native stress suite requires POSIX; use native CI and the Windows GPU validation driver on Windows")
    output=(args.output or ROOT/"target"/"neon-stress"/dt.datetime.now(dt.UTC).strftime("%Y%m%d-%H%M%S-%f")).resolve()
    target=args.target_dir.resolve()
    assets=(args.assets or output/"assets").resolve()
    lanes=set(args.only or LANES)
    plan=make_plan(args.profile,args.seed,lanes,target,assets,output,args.lua,args.python,args.libmpv_launcher)
    if args.plan:
        print(json.dumps([asdict(c) for c in plan],indent=2))
        return 0
    output.mkdir(parents=True,exist_ok=False)
    report={"profile":args.profile,"seed":args.seed,"commit":git_value("rev-parse","HEAD"),
            "tree":git_value("rev-parse","HEAD^{tree}"),"dirty":bool(git_value("status","--porcelain")),
            "started_utc":dt.datetime.now(dt.UTC).isoformat(),"target_dir":str(target),
            "assets":str(assets),"results":[],"status":"incomplete"}
    report_path=output/"report.json"
    write_report(report_path,report)
    env=os.environ.copy()
    for key in SECRETS:
        env.pop(key,None)
    env.update(CARGO_TARGET_DIR=str(target), NEON_LANGUAGE="en",
        NEON_TEXT_FONT_DIR=str(assets/"fonts"), NEON_PINNED_FONTS=str(assets/"fonts"),
        NEON_MODERNZ_LUA=str(assets/"scripts"/"modernz.lua"),
        NEON_MODERNZ_ICONS=str(assets/"fonts"/"modernz-icons.ttf"),
        NEON_PAUSE_INDICATOR_LUA=str(assets/"scripts"/".pause-indicator-upstream.inc"))
    deadline=time.monotonic()+PROFILES[args.profile]["wall_minutes"]*60
    binary_lanes=lanes.intersection({"native","native-ui","settings-native","lifecycle","reconnect"})
    blocked={}
    def setup(case):
        result=run_case(case,env,output,deadline)
        report["results"].append(result)
        write_report(report_path,report)
        return result["status"]=="passed"
    if binary_lanes-set(blocked) and not args.skip_build:
        build=Case("setup","build",["cargo","build","--locked","--workspace"],{},1200)
        if not setup(build):
            for lane in binary_lanes:
                blocked[lane]="exact checkout build failed"
    if binary_lanes-set(blocked):
        if not (target/"debug"/"neon").is_file() or not (target/"debug"/"libneon.so").is_file():
            report["results"].append({"lane":"setup","name":"binary-check","status":"failed",
                "reason":"Missing native Linux manager/plugin; build the same checkout"})
            for lane in binary_lanes:
                blocked[lane]="missing native binaries"
            write_report(report_path,report)
        elif args.assets is None and binary_lanes.intersection({"native","native-ui","settings-native","lifecycle"}):
            asset_case=Case("setup","prepare-assets",[args.python,"scripts/prepare_stress_assets.py",
                 "--output",str(assets),"--cache-dir",str(args.cache_dir.resolve())],{},300)
            if not setup(asset_case):
                for lane in binary_lanes.intersection({"native","native-ui","settings-native","lifecycle"}):
                    blocked[lane]="pinned asset preparation failed"
    try:
        for case in plan:
            if case.lane in blocked:
                result={"name":case.name,"lane":case.lane,"command":case.command,
                        "status":"not_run","reason":blocked[case.lane]}
            else:
                result=run_case(case,env,output,deadline)
            report["results"].append(result)
            write_report(report_path,report)
    except KeyboardInterrupt:
        report["status"]="cancelled";write_report(report_path,report);return 130
    report["status"]="passed" if all(r["status"]=="passed" for r in report["results"]) else "failed"
    report["finished_utc"]=dt.datetime.now(dt.UTC).isoformat()
    write_report(report_path,report)
    print(f"Stress campaign {report['status']}: {report_path}",flush=True)
    return 0 if report["status"]=="passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
