"""Interrupt a local MKV response and verify playback resumes inside the same mpv process."""
import os
import re
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from e2e_smoke import BAD_OUTPUT_MARKERS, locate_binaries, seed_install

PROBE = """
local mp = require "mp"
local loaded, checkpoint, resumed = 0, 0, false
local searched = false
mp.observe_property("user-data/neon/search_results","native",function(_,raw)
    if type(raw)=="string" and raw:find("played") and raw:find("Satellite") then
        searched=true
    end
end)
mp.register_event("file-loaded",function()
    loaded = loaded + 1
    if loaded==1 then
        mp.add_timeout(0.3,function()
            local state=require("mp.utils").parse_json(mp.get_property_native("user-data/neon/state"))
            mp.commandv("script-message","neon-select-sub","sid","2",tostring(state.generation))
        end)
    end
    print("LOAD",loaded,mp.get_property("seekable"),mp.get_property("duration"))
end)
mp.add_periodic_timer(0.2,function()
    local pos=mp.get_property_number("time-pos",0)
    if loaded==1 and pos>0 then checkpoint=pos end
    if loaded==2 and pos>0 and not resumed then
        if checkpoint < 1 or math.abs(pos-checkpoint)>1 then
            print("Incorrect seek",checkpoint,pos)
            mp.commandv("quit","2")
        end
        resumed=true
    end
    if loaded==2 and resumed and pos>5 and mp.get_property_number("sid")~=2 then
        print("Manual selection lost",mp.get_property_native("user-data/neon/state"))
        mp.commandv("quit","3")
        return
    end
    if loaded==2 and resumed and pos>5 and not searched then
        mp.commandv("script-message","neon-sub-search","Satellite","sid")
    end
    if loaded==2 and resumed and pos>5 and searched then
        print("RECOVERED")
        mp.commandv("quit")
    end
end)
mp.add_timeout(18,function() mp.commandv("quit", "1") end)
"""


def main():
    cli, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-stream-") as td:
        root = Path(td)
        cfg = root / "cfg"
        seed_install(cfg, plugin)
        subprocess.run([cli, "--dir", cfg, "apply"], check=True)
        clip = root / "stream.mkv"
        captions = root / "captions.srt"
        captions.write_text("1\n00:00:04,000 --> 00:00:05,000\nSatellite\n", encoding="utf-8")
        signs = root / "signs.srt"
        signs.write_text("1\n00:00:04,000 --> 00:00:05,000\nSign\n", encoding="utf-8")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "testsrc2=size=320x180:rate=24:duration=30",
                        "-i", signs, "-i", captions, "-map", "0:v", "-map", "1:s", "-map", "2:s",
                        "-c:s", "srt", "-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=Signs",
                        "-metadata:s:s:1", "language=spa", "-metadata:s:s:1", "title=Castilian",
                        "-c:v", "libx264", "-g", "24", "-preset", "ultrafast", clip],
                       check=True, timeout=30)
        data = clip.read_bytes()
        starts = []
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                match = re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range", ""))
                start = int(match[1]) if match else 0
                if start == 0:
                    starts.append(start)
                self.send_response(206 if match else 200)
                if match:
                    self.send_header("Content-Range", f"bytes {start}-{len(data)-1}/{len(data)}")
                self.send_header("Content-Length", str(len(data) - start))
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Type", "video/x-matroska")
                self.end_headers()
                cut = len(data) // 8 if len(starts) == 1 else len(data)
                try:
                    self.wfile.write(data[start:cut])
                except (ConnectionResetError, BrokenPipeError):
                    pass

        helper = root / "probe.lua"
        helper.write_text(PROBE, encoding="utf-8")
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                run = subprocess.run(["mpv", f"--config-dir={cfg}", f"--script={helper}",
                                      "--vo=null", "--ao=null", "--hwdec=no", "--ytdl=no",
                                      "--stream-lavf-o=reconnect=0", "--cache-pause=no",
                                      f"http://127.0.0.1:{server.server_port}/stream.mkv?sig=fixture"],
                                     env={**os.environ, "NEON_PRIVATE": "1"}, timeout=25,
                                     capture_output=True, text=True)
            finally:
                server.shutdown()
        output = run.stdout + run.stderr
        if run.returncode or "RECOVERED" not in output or any(m in output for m in BAD_OUTPUT_MARKERS):
            raise RuntimeError(output[-3000:])
        if (cfg / "neon-history.jsonl").exists() or (cfg / "neon-state.json").exists():
            raise RuntimeError("Private session wrote persistent data")
        print("Single-process recovery and private history passed")


if __name__ == "__main__":
    main()
