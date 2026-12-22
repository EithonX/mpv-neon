"""Exercise track changes across files with the built plugin and a real mpv event loop."""

import json
import os
from pathlib import Path
import subprocess
import tempfile

from e2e_smoke import locate_binaries

DRIVER = r"""
local mp = require "mp"
local utils = require "mp.utils"
local step, start = 1, mp.get_time()
local state
local last_generation = 0
local function msg(...) mp.commandv("script-message", ...) end
local function advance()
    print("OBSERVATION=" .. utils.format_json({
        step=step, generation=state.generation, revision=state.revision,
        subtitles=state.subtitles, picture=state.picture,
        deband=mp.get_property_bool("deband"), position=mp.get_property_number("playlist-pos")
    }))
    step, start = step + 1, mp.get_time()
end
local function next_file()
    last_generation=state.generation
    advance()
    mp.commandv("playlist-next", "force")
end
mp.add_periodic_timer(0.05, function()
    state = utils.parse_json(mp.get_property_native("user-data/neon/state", "") or "")
    if mp.get_time() - start > 4 then
        print("PICTURE",utils.format_json(state and state.picture or {}))
        print("TIMEOUT", step, utils.format_json(state and state.subtitles or {}))
        mp.commandv("quit", "1")
        return
    end
    if not state or not state.subtitles or state.generation == 0 then return end
    local function matches(position, requested, a, b)
        local s=state.subtitles
        return mp.get_property_number("playlist-pos")==position and state.generation>last_generation
            and s.requested == requested and s.status=="applied"
            and mp.get_property_number("sid")==a and mp.get_property_number("secondary-sid")==b
            and mp.get_property_bool("sub-visibility") == (a~=nil)
            and mp.get_property_bool("secondary-sub-visibility") == (b~=nil)
    end
    if step==1 and matches(0,"dual",1,2) then
        next_file()
    elseif step==2 and matches(1,"dual",1,nil) then
        advance()
        mp.commandv("sub-add", os.getenv("NEON_LATE"), "auto", "English Dubtitles [CC]", "eng")
    elseif step==3 and matches(1,"dual",1,3) then
        advance()
        msg("neon-select-sub","secondary-sid","0", tostring(state.generation))
    elseif step==4 and matches(1,"dual",1,nil) and state.subtitles.reason=="manual" then
        advance()
        mp.commandv("sub-add", os.getenv("NEON_MORE"), "auto", "CC", "eng")
    elseif step==5 and #mp.get_property_native("track-list",{}) >= 6 and mp.get_time()-start > 0.35 then
        if not matches(1,"dual",1,nil) then return end
        next_file()
    elseif step==6 and matches(2,"dual",1,2) then
        advance()
        msg("neon-ab-bypass","on")
    elseif step==7 and state.ab_bypass then
        advance()
        msg("neon-deband-toggle")
    elseif step==8 and mp.get_time()-start > 0.25 then
        if mp.get_property_bool("deband") then return end
        advance()
        msg("neon-ab-bypass","off")
    elseif step==9 and not state.ab_bypass and mp.get_property_bool("deband") then
        advance()
        msg("neon-set-shader-mode","purist")
    elseif step==10 and state.picture.applied=="purist_configured" and not mp.get_property_bool("deband") then
        advance()
        msg("neon-set-sub-mode","off")
    elseif step==11 and matches(2,"off",nil,nil) then
        next_file()
    elseif step==12 and matches(3,"off",nil,nil) then
        advance()
        print("RUNTIME_OK")
        mp.commandv("quit")
    end
end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-runtime-") as tmp:
        root = Path(tmp)
        (root / "neon.toml").write_text('schema_version=2\n[subtitles]\ndefault_mode="dual"\n')
        driver = root / "runtime.lua"
        driver.write_text(DRIVER)
        signs, dialogue, late, extra = (root / f"{name}.srt" for name in ("Signs", "Speech", "Late", "More"))
        for track in (signs, dialogue, late, extra):
            track.write_text(f"1\n00:00:00,000 --> 00:00:02,000\n{track.stem}\n")
        clips = []
        for title in ("English CC", "Full Dialogue"):
            clip = root / f"{title}.mkv"
            subprocess.run([
                "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=size=320x180:duration=3",
                "-f", "lavfi", "-i", "anullsrc=d=3", "-i", signs, "-i", dialogue,
                "-map", "0:v", "-map", "1:a", "-map", "2:s", "-map", "3:s",
                "-c:v", "mpeg4", "-c:a", "aac", "-c:s:0", "ass", "-c:s:1", "srt",
                "-metadata:s:a", "language=eng", "-metadata:s:s", "language=eng",
                "-metadata:s:s:0", "title=Signs & Songs", "-metadata:s:s:1", f"title={title}", clip,
            ], check=True, timeout=20)
            clips.append(clip)
        env = dict(os.environ, NEON_LATE=str(late), NEON_MORE=str(extra), NEON_PRIVATE="1", NEON_OFFLINE="1")
        result = subprocess.run([
            "mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={driver}", "--vo=null",
            "--ao=null", "--pause", "--sub-auto=no", "--term-status-msg=", *clips, *clips,
        ], env=env, text=True, capture_output=True, timeout=25)
        if result.returncode or "RUNTIME_OK" not in result.stdout:
            raise SystemExit(result.stdout + result.stderr)
        observations = [json.loads(line.split("OBSERVATION=",1)[1]) for line in result.stdout.splitlines()
                        if "OBSERVATION=" in line]
        if [row["step"] for row in observations] != list(range(1,13)):
            raise SystemExit("Missing runtime observations")
        if [row["position"] for row in observations] != [0,1,1,1,1,2,2,2,2,2,2,3]:
            raise SystemExit("Wrong playlist order")
        if any(row["picture"]["applied"]!="bypassed" or row["deband"] for row in observations[6:8]):
            raise SystemExit("Compare did not preserve base picture")
        report=Path(__file__).resolve().parents[1]/"target/neon-runtime"
        report.mkdir(parents=True,exist_ok=True)
        (report/"runtime.json").write_text(json.dumps(observations,indent=2)+"\n",encoding="utf-8")
        print("Playlist, late captions, manual off, compare and Purist passed")


if __name__ == "__main__":
    main()
