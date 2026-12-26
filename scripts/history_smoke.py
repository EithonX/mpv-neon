"""Check visibility, privacy and history edits with independent mpv processes."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

from e2e_smoke import locate_binaries

DRIVER = """
local mp=require "mp"
local utils=require "mp.utils"
local mode=os.getenv("HISTORY_CASE")
local start=mp.get_time()
local sent=false
mp.add_periodic_timer(0.05,function()
    if mp.get_time()-start>5 then print("timeout",mode) mp.commandv("quit","1") return end
    local data=mp.get_property_native("user-data/neon/history")
    if not data then return end
    local items=utils.parse_json(data)
    if not items then return end
    if mode=="hidden" or mode=="private" or mode=="brief" then
        local resume=tonumber((mp.get_property_native("user-data/neon/resume")))
        if not resume or not mp.get_property_number("time-pos") then return end
        if #items~=0 or resume~=(mode=="private" and 0 or 18) then return end
        if mode=="hidden" then
            if not sent then
                sent=true
                mp.commandv("seek","27","absolute+exact")
                return
            end
            if math.abs(mp.get_property_number("time-pos",0)-27)>0.15 or mp.get_property_bool("seeking") then return end
            if mp.get_time()-start<1.25 then return end
        end
    elseif not sent then
        if not mp.get_property_bool("idle-active") or #items~=(mode=="remove" and 2 or 1) then return end
        sent=true
        if mode=="remove" then
            local e=items[1]
            mp.commandv("script-message","neon-history-forget",e.path,tostring(e.time_pos),tostring(e.duration))
        else
            mp.commandv("script-message","neon-history-forget","clear-confirmed")
        end
        return
    elseif #items~=(mode=="remove" and 1 or 0) then return end
    print("HISTORY_OK")
    mp.commandv("quit","0")
end)
"""

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    _, plugin = locate_binaries()
    driver = root / "history.lua"
    driver.write_text(DRIVER)
    clips = [root / f"Private sentinel {n}.mkv" for n in (1, 2)]
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                    "color=black:s=160x90:r=24:d=40", "-c:v", "ffv1", clips[0]], check=True)
    clips[1].write_bytes(clips[0].read_bytes())
    history = root / "neon-history.jsonl"
    initial = "".join(json.dumps(dict(path=str(p), time_pos=18, duration=40))+"\n" for p in clips)
    history.write_text(initial)
    for mode in ("private", "brief", "hidden", "remove", "clear"):
        show = "false" if mode in ("brief", "hidden") else "true"
        (root / "neon.toml").write_text(f"schema_version=2\n[ui]\nshow_recent={show}\n")
        media = [clips[0]] if mode in ("hidden", "private", "brief") else []
        result = subprocess.run([
            "mpv", f"--config-dir={root}", f"--script={driver}", f"--script={plugin}",
            "--idle=yes", "--vo=null", "--ao=null", "--pause", "--term-status-msg=", *media],
            capture_output=True, text=True, timeout=12,
            env=dict(os.environ, HISTORY_CASE=mode, NEON_OFFLINE="1",
                     NEON_PRIVATE="1" if mode == "private" else "0"))
        if result.returncode or "HISTORY_OK" not in result.stdout:
            raise SystemExit(result.stdout + result.stderr)
        if mode in ("private", "brief"):
            assert history.read_text() == initial
        elif mode == "hidden":
            assert abs(json.loads(history.read_text().splitlines()[-1])["time_pos"]-27) < 0.15
        elif mode == "remove":
            assert json.loads(history.read_text())["path"] == str(clips[1])
            assert all(p.exists() for p in clips)
        else:
            assert not history.exists()
    print("Private playback, hidden resume, remove and clear passed")
