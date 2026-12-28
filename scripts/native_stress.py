"""Seeded, bounded real mpv playback lifecycle stress, with reproducible JSON evidence."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import queue
import random
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time

from e2e_smoke import locate_binaries

ROOT = Path(__file__).resolve().parent.parent


def make_plan(seed, iterations, files, assets, vo, profile, idle_seconds):
    rng = random.Random(seed)
    operations = []
    for i in range(iterations):
        operations.append({
            "file": 1 + i % 2,
            "transition": ("burst" if i % 5 == 1 else "queue" if i % 7 == 3 else "replace"),
            "seeks": [round(rng.uniform(1.0, 13.0), 3) for _ in range(3 + rng.randrange(4))],
            "aid": 1 + rng.randrange(2), "sid": 1 + rng.randrange(2),
            "speed": rng.choice([.75, 1.0, 1.25, 1.5, 2.0]),
            "modal": i % 3 == 0, "fullscreen": i % 5 == 0,
            "width": 640 if i % 2 == 0 else 800, "height": 360 if i % 2 == 0 else 450,
            "reload": i % 7 == 5, "stop": i % 2 == 0, "preview": i % 9 == 4,
        })
    return {"seed": seed, "files": [str(p) for p in files], "assets": assets, "vo": vo, "profile": str(profile), "worker_log": str(profile.parent / "workers.txt"), "idle_seconds": idle_seconds, "operations": operations}


def generate(root):
    dlg = root / "dialogue.srt"
    signs = root / "signs.srt"
    dlg.write_text("1\n00:00:01,000 --> 00:00:15,000\nSynthetic dialogue\n")
    signs.write_text("1\n00:00:02,000 --> 00:00:14,000\nSynthetic signs\n")
    files = [root / "Stress A.mkv", root / "Stress B.mkv"]
    for i, file in enumerate(files):
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"testsrc2=size=320x180:rate=24:duration=18",
            "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-i", dlg, "-i", signs,
            "-map", "0:v", "-map", "1:a", "-map", "1:a", "-map", "2:s", "-map", "3:s",
            "-t", "18", "-vf", f"drawbox=x=0:y=0:w=100:h=100:color={'red' if i == 0 else 'blue'}:t=fill",
            "-c:v", "mpeg4", "-q:v", "4", "-threads", "2", "-c:a", "aac", "-c:s", "srt",
            "-metadata", f"title=Stress {i}", "-metadata:s:a:0", "language=jpn",
            "-metadata:s:a:1", "language=eng", "-metadata:s:s:0", "language=eng",
            "-metadata:s:s:0", "title=English Full Dialogue", "-metadata:s:s:1", "language=eng",
            "-metadata:s:s:1", "title=English Signs & Songs", str(file),
        ], check=True, timeout=30)
    return files


def install_profile(cfg, cli, plugin, assets, worker_log, mpv):
    cfg.mkdir()
    text = "schema_version=2\n[hardware]\ntier='lite'\n"
    for name in ("neon.toml", "target-settings.toml"):
        (cfg / name).write_text(text)
    (cfg / "user.conf").write_text("")
    if assets:
        manifest = json.loads((ROOT / "manifest.json").read_text())
        # Font archive SHA is checked by the provisioning workflow; verify every standalone script/icon directly.
        for a in manifest["assets"]:
            if a["kind"] not in ("font", "script"):
                continue
            source = assets / a["dest"]
            if not source.is_file():
                raise RuntimeError(f"missing pinned fixture: {a['id']}")
            if "archive_member" not in a and hashlib.sha256(source.read_bytes()).hexdigest() != a["sha256"]:
                raise RuntimeError(f"pinned fixture checksum mismatch: {a['id']}")
            target = cfg / a["dest"]
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
    subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=30)
    shutil.copytree(ROOT / "ui/neon_ui", cfg / "scripts/neon_ui", dirs_exist_ok=True)
    shutil.copyfile(plugin, cfg / "scripts" / plugin.name)
    if assets:
        # Diagnostic executable wrapper records exact child PIDs, then execs the same real mpv.
        import shlex
        wrapper = cfg / "thumbnail-mpv"
        wrapper.write_text("#!/bin/sh\nprintf '%s\\n' \"$$\" >> " + shlex.quote(str(worker_log))
                           + "\nexec " + shlex.quote(mpv) + " \"$@\"\n")
        wrapper.chmod(0o755)
        with (cfg / "script-opts/thumbfast.conf").open("a") as f:
            f.write(f"\nmpv_path={wrapper}\nsocket={cfg}/thumb-ipc\nthumbnail={cfg}/thumb-image\n")


def resource(pid, worker_log):
    result = {}
    try:
        proc = Path(f"/proc/{pid}")
        for line in (proc / "status").read_text().splitlines():
            if line.startswith(("VmRSS:", "VmHWM:", "RssAnon:", "RssFile:", "VmData:", "Threads:")):
                k, v = line.split(":", 1)
                result[k] = int(v.split()[0])
        result["fd_count"] = len(list((proc / "fd").iterdir()))
        stat = (proc / "stat").read_text().split(") ", 1)[1].split()
        result["cpu_ticks"] = int(stat[11]) + int(stat[12])
        try:
            for line in (proc / "smaps_rollup").read_text().splitlines():
                if line.startswith(("Pss:", "Private_Dirty:")):
                    k, v = line.split(":", 1)
                    result[k] = int(v.split()[0])
        except OSError:
            pass
    except (OSError, ValueError, IndexError):
        pass
    alive = []
    if worker_log.exists():
        for worker in set(worker_log.read_text().splitlines()):
            try:
                cmd = Path(f"/proc/{int(worker)}/cmdline").read_bytes()
                if b"--ovc=rawvideo" in cmd and str(worker_log.parent).encode() in cmd:
                    alive.append(int(worker))
            except (OSError, ValueError):
                pass
    result["thumbnail_workers"] = sorted(alive)
    return result


def stop_process_group(process, failed):
    # mpv's subprocess may outlive the parent on a driver deadline; stop the
    # isolated process group, then explicitly check recorded thumbnail workers.
    if process.poll() is None or failed:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=4)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()


def cleanup_workers(worker_log, parent_pid):
    alive = resource(parent_pid, worker_log)["thumbnail_workers"]
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for worker in resource(parent_pid, worker_log)["thumbnail_workers"]:
            try:
                os.kill(worker, sig)
            except ProcessLookupError:
                pass
        if not resource(parent_pid, worker_log)["thumbnail_workers"]:
            break
        time.sleep(.2)
    return alive


def resize_window(title, width, height, data):
    result = subprocess.run(["xdotool", "search", "--name", f"^{title}$"], capture_output=True, text=True,
                            timeout=3, check=True)
    wid = result.stdout.splitlines()[-1]

    def geometry():
        output = subprocess.run(["xdotool", "getwindowgeometry", "--shell", wid], capture_output=True,
                                text=True, timeout=3, check=True).stdout
        values = dict(line.split("=", 1) for line in output.splitlines() if "=" in line)
        return int(values["WIDTH"]), int(values["HEIGHT"])

    before = geometry()
    data["x11_before"] = before
    if before != (width, height):
        subprocess.run(["xdotool", "windowsize", "--sync", wid, str(width), str(height)],
                       check=True, timeout=4)
    after = geometry()
    data["x11_after"] = after
    if abs(after[0]-width)>2 or abs(after[1]-height)>2:
        raise RuntimeError(f"X11 server resize failed: requested={width}x{height} actual={after}")


def run(args, root, report):
    cli, plugin = locate_binaries()
    mpv = shutil.which("mpv")
    if not mpv:
        raise RuntimeError("mpv not available")
    files = generate(root)
    cfg = root / "profile"
    workers = root / "workers.txt"
    install_profile(cfg, cli, plugin, args.assets, workers, mpv)
    plan = make_plan(args.seed, args.iterations, files, bool(args.assets), args.vo, cfg, args.idle_seconds)
    plan_file = root / "plan.json"
    plan_file.write_text(json.dumps(plan))
    report["plan"] = plan
    report["mpv_version"] = subprocess.run([mpv, "--version"], capture_output=True, text=True, check=True, timeout=5).stdout.splitlines()[0]
    report["events"] = []
    report["samples"] = []
    env = dict(os.environ, NEON_PRIVATE="1", NEON_OFFLINE="1", NEON_LANGUAGE="en",
               NEON_STRESS_PLAN=str(plan_file))
    title = f"NeonStress_{args.seed}"
    command = [mpv, f"--config-dir={cfg}", f"--script={ROOT / 'scripts/native_stress.lua'}",
               f"--vo={args.vo}", "--ao=null", "--hwdec=no", "--pause", "--idle=yes", "--force-window=yes",
               "--keep-open=yes", "--term-status-msg=", "--geometry=640x360", f"--title={title}", "--no-border"]
    start = time.monotonic()
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                               errors="replace", bufsize=1, env=env, start_new_session=True)
    messages = queue.Queue(maxsize=8192)

    def reader():
        for line in process.stdout:
            messages.put(line.rstrip())
        messages.put(None)

    threading.Thread(target=reader, daemon=True).start()
    log_tail = []
    unexpected_errors = []
    error_pattern = re.compile(r"Lua error|stack traceback:|panicked at|Segmentation fault|mpv subprocess create failed", re.I)
    last_sample = 0.0
    excess_since = None
    try:
        while True:
            age = time.monotonic() - start
            if age > args.timeout:
                raise RuntimeError(f"process deadline {args.timeout}s")
            if age - last_sample >= .5:
                last_sample = age
                sample = {"time": age, **resource(process.pid, workers)}
                report["samples"].append(sample)
                if len(sample["thumbnail_workers"]) > 8:
                    excess_since = age if excess_since is None else excess_since
                    if age - excess_since >= 2:
                        raise RuntimeError("sustained excess thumbnail workers (safety bound)")
                else:
                    excess_since = None
            try:
                line = messages.get(timeout=.2)
            except queue.Empty:
                continue
            if line is None:
                break
            log_tail.append(line)
            log_tail = log_tail[-120:]
            if error_pattern.search(line) and len(unexpected_errors)<100:
                unexpected_errors.append(line)
            if "NEON_STRESS=" not in line:
                continue
            data = json.loads(line.split("NEON_STRESS=", 1)[1])
            report["events"].append(data)
            if data["kind"] in ("complete", "failure", "idle-start", "idle-end"):
                report["samples"].append({"time": age, "iteration": data["iteration"], **resource(process.pid, workers)})
                print(f"seed={args.seed} {data['kind']} {data['iteration']}: {data.get('message', '')}", flush=True)
            if data["kind"] == "resize":
                resize_window(title, data["width"], data["height"], data)
        report["exit_code"] = process.wait(timeout=5)
        report["wall_seconds"] = time.monotonic() - start
        if report["exit_code"] or sum(e["kind"] == "complete" for e in report["events"]) != args.iterations:
            raise RuntimeError("native stress did not complete")
        if not any(e["kind"] == "success" for e in report["events"]):
            raise RuntimeError("native stress missing success event")
        if unexpected_errors:
            raise RuntimeError("native stress encountered script/decoder errors")
    finally:
        stop_process_group(process, not any(e["kind"] == "success" for e in report["events"]))
        report["log_tail"] = log_tail
        report["unexpected_errors"] = unexpected_errors
        end = time.monotonic() + 4
        while time.monotonic() < end:
            if not resource(process.pid, workers)["thumbnail_workers"]:
                break
            time.sleep(.1)
        report["worker_pids_recorded"] = sorted({int(v) for v in workers.read_text().splitlines() if v.isdigit()}) if workers.exists() else []
        report["leaked_workers"] = resource(process.pid, workers)["thumbnail_workers"]
        if report["leaked_workers"]:
            cleanup_workers(workers, process.pid)
            raise RuntimeError(f"thumbnail worker leak: {report['leaked_workers']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=7301)
    parser.add_argument("--iterations", type=int, default=30)
    parser.add_argument("--timeout", type=float, default=240)
    parser.add_argument("--idle-seconds", type=float, default=2)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--assets", type=Path, default=os.environ.get("NEON_STRESS_ASSETS"))
    parser.add_argument("--vo", choices=("null", "x11"), default="null")
    args = parser.parse_args()
    if not 1 <= args.iterations <= 500 or not 5 <= args.timeout <= 3600 or not 0 <= args.idle_seconds <= 60:
        parser.error("iterations must be 1..500, timeout 5..3600s, idle seconds 0..60")
    if args.assets:
        args.assets = Path(args.assets).resolve()
    report = {"seed": args.seed, "iterations": args.iterations, "vo": args.vo, "success": False}
    try:
        with tempfile.TemporaryDirectory(prefix="neon-native-stress-") as t:
            run(args, Path(t), report)
        report["success"] = True
    except Exception as exc:
        report["error"] = str(exc)
        print(f"FAILED: {exc}", flush=True)
    finally:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, indent=2))
    raise SystemExit(0 if report["success"] else 1)


if __name__ == "__main__":
    main()
