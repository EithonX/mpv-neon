"""Run only in an isolated Linux mpv 0.42 process with disposable synthetic media."""
import os
import re
import secrets
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
DRIVER = """
local mp = require "mp"
local mode = os.getenv("PROBE_MODE")
local target = "neonprobe://" .. os.getenv("PROBE_TOKEN")
local loaded = 0
mp.register_event("file-loaded", function()
    loaded = loaded+1
    print("LOADED",loaded,mp.get_property("seekable"),mp.get_property("file-size"))
    if mode == "play" then
        mp.commandv("seek","6","absolute+exact")
    elseif mode == "repeat" then
        mp.commandv("playlist-play-index","0")
    end
end)
mp.register_event("end-file",function(ev)
    if mode == "repeat" and ev.reason == "stop" then return end
    print("FINISHED",ev.reason)
    mp.commandv("quit")
end)
mp.add_periodic_timer(0.05,function()
    if mode=="play" and mp.get_property_number("time-pos",0)>6.1 then
        print("SOUGHT")
        mp.commandv("quit")
    end
end)
mp.add_timeout(0.15,function()
    if mode=="foreign" then target=target.."x" end
    mp.commandv("loadfile",target)
end)
if mode=="block" then mp.add_timeout(0.6,function() mp.commandv("quit") end) end
mp.add_timeout(5,function() mp.commandv("quit","1") end)
"""


def exercise(root, media, mode):
    env = dict(os.environ, PROBE_TOKEN=secrets.token_hex(16), PROBE_MODE=mode,
               PROBE_PATH=str(media), PROBE_DISK=str(root / "scratch"))
    if mode == "block":
        env["PROBE_BLOCK"] = "yes"
    result = subprocess.run(["mpv", "--no-config", "--idle=yes", "--ytdl=no",
                             "--vo=null", "--ao=null",
                             "--no-input-terminal", "--osc=no",
                             f"--script={root / 'probe.so'}", f"--script={root / 'driver.lua'}"],
                            capture_output=True, text=True, env=env, timeout=8)
    out = result.stdout + result.stderr
    if result.returncode or "Lua error" in out or (root / "scratch").exists():
        raise RuntimeError(out[-1200:])
    metrics = re.findall(r"PROBE_CLOSE bytes=(\d+) hits=(\d+) fills=(\d+) limit=(\d+)", out)
    if mode == "foreign":
        if metrics or "LOADED" in out or "FINISHED error" not in out:
            raise RuntimeError(out)
    else:
        if len(metrics) != 1:
            raise RuntimeError(out)
        size, hits, fills, cap = map(int, metrics[0])
        if size > cap or cap != 262144:
            raise RuntimeError(out)
        if mode == "play" and ("SOUGHT" not in out or not hits or fills <= 4):
            raise RuntimeError(out)
        if mode == "repeat" and (out.count("LOADED") != 1 or "FINISHED error" not in out):
            raise RuntimeError(out)
        if mode == "block" and ("LOADED" in out or fills):
            raise RuntimeError(out)
    print(media.suffix, mode, "passed", metrics)


def main():
    with tempfile.TemporaryDirectory(prefix="neon-reader-") as td:
        root = Path(td)
        subprocess.run(["rustc", "--edition=2024", "--test", HERE / "reader.rs",
                        "-o", root / "unit"], check=True)
        subprocess.run([root / "unit"], check=True)
        subprocess.run(["rustc", "--edition=2024", "--crate-type=cdylib", "-Dwarnings",
                        HERE / "probe.rs", "-o", root / "probe.so"], check=True)
        (root / "driver.lua").write_text(DRIVER, encoding="utf-8")
        media = root / "test.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "testsrc2=size=640x360:rate=24:duration=10", "-c:v", "libx264",
                        "-preset", "ultrafast", "-g", "24", media], check=True, timeout=30)
        for mode in ("play", "foreign", "repeat", "block"):
            exercise(root, media, mode)
        mp4 = media.with_suffix(".mp4")
        subprocess.run(["ffmpeg", "-v", "error", "-i", media, "-c", "copy", mp4], check=True)
        exercise(root, mp4, "play")


if __name__ == "__main__":
    main()
