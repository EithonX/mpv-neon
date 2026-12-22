"""Linux CPU/playback comparison. Local HTTP replay or private HTTPS list."""

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import tempfile
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote, urlsplit

from e2e_smoke import ROOT, seed_install

PROBE = """
local mp=require "mp"
local utils=require "mp.utils"
local first
if os.getenv("NEON_SIMULATE_MEMORY")=="1" then
    mp.add_hook("on_preloaded",20,function()
        mp.set_property("user-data/neon/low-memory-decode","yes")
    end)
end
mp.register_event("playback-restart",function()
    if not first then first=true print("FIRST_FRAME") end
end)
mp.add_periodic_timer(0.1,function()
    if not first then return end
    print("OBS="..utils.format_json({
        plugin=(mp.get_property_native("user-data/neon/state","") or "")~="",
        threads=mp.get_property_number("vd-lavc-threads"), pos=mp.get_property_number("time-pos"),drops=mp.get_property_number("frame-drop-count"),
        decoder=mp.get_property_number("decoder-frame-drop-count"),aid=mp.get_property_number("aid"),
        sid=mp.get_property_number("sid"),cache=mp.get_property_number("demuxer-cache-duration"),
        paused=mp.get_property_bool("paused-for-cache")
    }))
end)
"""


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        src = getattr(self.server, "media", None)
        if not isinstance(src, Path):
            return self.send_error(404)
        if self.path != "/" + quote(src.name):
            return self.send_error(404)
        size = src.stat().st_size
        header = self.headers.get("Range")
        match = re.fullmatch(r"bytes=(\d+)-(\d*)", header or "")
        start = int(match[1]) if match else 0
        end = min(size - 1, int(match[2])) if match and match[2] else size - 1
        if start > end:
            return self.send_error(416)
        self.send_response(206 if match else 200)
        if match:
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", "video/x-matroska")
        self.send_header("Content-Length", str(end - start + 1))
        self.end_headers()
        with src.open("rb") as f:
            f.seek(start)
            try:
                while start <= end:
                    chunk = f.read(min(end - start + 1, 131072))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    start += len(chunk)
            except (BrokenPipeError, ConnectionResetError):
                pass


def run(root, server, neon, seconds, env, threads):
    flags = [f"--config-dir={root / 'cfg'}"] if neon else ["--no-config"]
    if neon and threads:
        flags.append(f"--vd-lavc-threads={threads}")
    if isinstance(server.media, str):
        playlist = root / "stream.m3u"
        playlist.write_text(server.media + "\n", encoding="utf-8")
        flags.extend(["--demuxer-max-bytes=8MiB", "--demuxer-max-back-bytes=2MiB",
                      "--network-timeout=8"])
        url = f"--playlist={playlist}"
    else:
        url = f"http://127.0.0.1:{server.server_port}/" + quote(server.media.name)
    start = time.monotonic()
    p = subprocess.Popen(
        [
            "mpv",
            *flags,
            "--vo=null",
            "--ao=null",
            "--hwdec=no",
            "--keep-open=no",
            "--idle=no",
            "--term-status-msg=",
            f"--end={seconds}",
            f"--script={root / 'probe.lua'}",
            url,
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        env=env,
    )

    def stop():
        try:
            os.kill(p.pid, 9)
        except ProcessLookupError:
            pass

    timer = threading.Timer(seconds + (60 if isinstance(server.media, str) else 20), stop)
    timer.start()
    first = None
    rows = []
    try:
        for line in p.stdout:
            if b"FIRST_FRAME" in line and first is None:
                first = time.monotonic() - start
            if b"OBS=" in line:
                rows.append(line)
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = os.waitstatus_to_exitcode(status)
    finally:
        timer.cancel()
        p.stdout.close()
    log = b"".join(rows).decode(errors="replace")
    observations = [json.loads(x) for x in re.findall(r"OBS=(\{.*\})", log)]
    observations = [o for o in observations if isinstance(o.get("pos"), (float, int))]
    if (
        p.returncode
        or not first
        or not observations
        or not any(o.get("plugin") is neon for o in observations)
        or (observations[-1].get("pos") or 0) < seconds - 0.5
    ):
        raise RuntimeError(
            f"Incomplete sample (neon={neon}, status={p.returncode}, observations={len(observations)}, last={observations[-1:]})."
        )
    last = observations[-1]
    return dict(
        thread_setting=last.get("threads", 0),
        first_ms=first * 1000,
        drops=last.get("drops", 0),
        decoder=last.get("decoder", 0),
        stalls=sum(o.get("paused", False) for o in observations),
        sid=last.get("sid", 0),
        cpu_s=usage.ru_utime + usage.ru_stime,
        rss_mib=usage.ru_maxrss / 1024,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="*", type=Path)
    parser.add_argument("--https-stdin", action="store_true",
                        help="Read one private HTTPS URL per line. Uses the CDN for every trial.")
    parser.add_argument("--seconds", type=int, default=4)
    parser.add_argument("--pairs", type=int, default=3)
    parser.add_argument(
        "--low-memory", action="store_true", help="simulate the low-memory decoder hint"
    )
    parser.add_argument(
        "--threads",
        type=int,
        default=0,
        help="test a software decoder thread limit in Neon only",
    )
    args = parser.parse_args()
    if args.https_stdin == bool(args.files):
        parser.error("Choose local files or --https-stdin")
    if args.https_stdin:
        args.files = [line.strip() for line in sys.stdin if line.strip()]
        if not args.files:
            parser.error("No URLs")
        for url in args.files:
            try:
                parsed = urlsplit(url)
                if not (url.startswith("https://") and parsed.hostname and not parsed.username
                        and not re.search(r"[\x00-\x20\x7f]", url)):
                    raise ValueError
            except ValueError:
                parser.error("Invalid HTTPS URL")
    if args.seconds < 2 or args.pairs < 1 or args.threads < 0:
        parser.error("Use at least two seconds and one pair")
    env = dict(os.environ, NEON_PRIVATE="1", NEON_OFFLINE="1", no_proxy="127.0.0.1")
    env["NEON_SIMULATE_MEMORY"] = "1" if args.low_memory else "0"
    with (
        tempfile.TemporaryDirectory() as td,
        ThreadingHTTPServer(("127.0.0.1", 0), Handler) as srv,
    ):
        root = Path(td)
        cfg = root / "cfg"
        release = ROOT / "target/release"
        seed_install(cfg, release / "libneon.so")
        (cfg / "neon.toml").write_text(
            "schema_version=2\n[cache]\nram_override_mib=8192\n"
        )
        subprocess.run(
            [release / "neon", "--dir", cfg, "apply"],
            capture_output=True,
            check=True,
            env=env,
        )
        shutil.rmtree(cfg / "fonts", ignore_errors=True)
        (root / "probe.lua").write_text(PROBE)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        for i, media in enumerate(args.files, 1):
            srv.media = media if args.https_stdin else media.resolve(strict=True)
            records = {False: [], True: []}
            for n in range(args.pairs):
                for mode in (True, False) if n % 2 else (False, True):
                    records[mode].append(
                        run(root, srv, mode, args.seconds, env, args.threads)
                    )
            for mode, rows in records.items():
                print(
                    json.dumps(
                        dict(
                            sample=i,
                            transport="https" if args.https_stdin else "loopback",
                            player="neon" if mode else "mpv",
                            threads=args.threads if mode else 0,
                            medians={
                                k: round(statistics.median(r[k] for r in rows), 3)
                                for k in rows[0]
                            },
                            trials=rows,
                        )
                    ),
                    flush=True,
                )
        srv.shutdown()


if __name__ == "__main__":
    main()
