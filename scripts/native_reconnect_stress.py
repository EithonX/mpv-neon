"""Repeat real loopback reconnect journeys with seeded interruption offsets."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import random
import re
import signal
import subprocess
import tempfile
import threading
import time

from e2e_smoke import ROOT, locate_binaries
from reconnect_intent_smoke import PROBE


def run(args, root, report):
    _, plugin = locate_binaries()
    (root / "neon.toml").write_text("schema_version=2\n[cache]\ndisk_buffer=false\n")
    clip = root / "stream.mkv"
    subprocess.run([
        "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24:duration=45",
        "-c:v", "libx264", "-g", "24", "-preset", "ultrafast", "-threads", "1", str(clip),
    ], check=True, timeout=30)
    data = clip.read_bytes()
    driver = root / "probe.lua"
    driver.write_text(PROBE)
    rng = random.Random(args.seed)
    plan = [{"case": i, "held": bool(i % 2), "cut_fraction": round(rng.uniform(.16, .28), 4)}
            for i in range(args.cases)]
    report["plan"] = plan
    report["results"] = []
    lock = threading.Lock()
    starts = {i: 0 for i in range(args.cases)}
    requests = {i: [] for i in range(args.cases)}

    class Origin(BaseHTTPRequestHandler):
        def log_message(self, *values):
            pass

        def do_GET(self):
            match_case = re.fullmatch(r"/case-(\d+)\.mkv", self.path)
            if not match_case or int(match_case[1]) not in starts:
                self.send_error(404)
                return
            case = int(match_case[1])
            match = re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range", ""))
            start = int(match[1]) if match else 0
            if start >= len(data):
                self.send_error(416)
                return
            with lock:
                if start == 0:
                    starts[case] += 1
                num = starts[case]
                stop = int(len(data) * plan[case]["cut_fraction"]) if num == 1 else len(data)
                requests[case].append({"start": start, "stop": stop, "media_start": num})
            self.send_response(206 if match else 200)
            if match:
                self.send_header("Content-Range", f"bytes {start}-{len(data)-1}/{len(data)}")
            self.send_header("Content-Length", str(len(data)-start))
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Content-Type", "video/x-matroska")
            self.end_headers()
            try:
                self.wfile.write(data[start:stop])
            except (ConnectionResetError, BrokenPipeError):
                pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in plan:
                i, held = case["case"], case["held"]
                url = f"http://127.0.0.1:{server.server_port}/case-{i}.mkv"
                start = time.monotonic()
                process = subprocess.Popen([
                    "mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={ROOT / 'ui/neon_ui'}",
                    f"--script={driver}", "--vo=null", "--ao=null", "--pause", "--idle=yes", "--cache=yes",
                    "--cache-pause=no", "--hwdec=no", "--ytdl=no", "--stream-lavf-o=reconnect=0",
                    "--keep-open=yes" if held else "--keep-open=no", "--keep-open-pause=yes",
                    "--term-status-msg=", url,
                ], env=dict(os.environ, NEON_TEST_HELD=str(int(held)), NEON_LANGUAGE="en",
                            NEON_PRIVATE="1", NEON_OFFLINE="1"), stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT, text=True, start_new_session=True)
                try:
                    output, _ = process.communicate(timeout=40)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGTERM)
                    try:
                        output, _ = process.communicate(timeout=4)
                    except subprocess.TimeoutExpired:
                        os.killpg(process.pid, signal.SIGKILL)
                        output, _ = process.communicate()
                return_code = process.returncode
                marker = "RECONNECT_CACHE_OK" if held else "RECONNECT_INTENT_OK"
                ok = return_code == 0 and marker in output and "Lua error" not in output and starts[i] == 2
                detail = {**case, "duration_seconds": time.monotonic()-start, "return_code": return_code,
                          "media_starts": starts[i], "requests": requests[i], "success": ok, "log_tail": output[-4000:]}
                report["results"].append(detail)
                print(f"seed={args.seed} case={i} held={held} truncation={case['cut_fraction']} "
                      f"starts={starts[i]} duration={detail['duration_seconds']:.2f}s ok={ok}", flush=True)
                if not ok:
                    raise RuntimeError(f"reconnect case {i} failed")
        finally:
            server.shutdown()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=8841)
    parser.add_argument("--cases", type=int, default=6)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    if not 1 <= args.cases <= 40:
        parser.error("cases must be 1..40")
    report = {"seed": args.seed, "cases": args.cases, "success": False}
    try:
        with tempfile.TemporaryDirectory(prefix="neon-native-reconnect-stress-") as t:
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
