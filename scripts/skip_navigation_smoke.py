"""Verify automatic chapter skips yield to explicit playback navigation."""
import os
from pathlib import Path
import subprocess
import tempfile

from e2e_smoke import ROOT, locate_binaries

DRIVER = r"""
local mp = require "mp"
local utils = require "mp.utils"
package.path = os.getenv("NEON_TEST_UI").."/?.lua;"..package.path
local pages = require "pages"
local phase, started, generation, timer = 1, mp.get_time()
local function next_phase(n) phase=n; started=mp.get_time() end
local function pos() return mp.get_property_number("time-pos", -1) end
local function state() return utils.parse_json(mp.get_property_native("user-data/neon/state", "{}")) or {} end
local function settled() return not mp.get_property_bool("seeking") end
local function chapter(label)
    for _, row in ipairs(pages.build_page("chapters",state()).items) do
        if row.label==label then row.action();return end
    end
    error("Missing chapter "..label)
end
local function tick()
    local s = state()
    if mp.get_time()-started>7 then error("Timed out in phase "..phase.." at "..pos()) end
    if phase==1 and s.generation and s.generation>0 and settled() then
        generation=s.generation
        mp.set_property_number("speed",4)
        mp.set_property_bool("pause",false)
        next_phase(2)
    elseif phase==2 and pos()>20 and settled() then
        assert(mp.get_time()-started<4, "Natural opening was not automatically skipped")
        mp.set_property_bool("pause",true)
        next_phase(3);mp.commandv("playlist-next","force")
    elseif phase==3 and s.generation and s.generation>generation and settled() then
        generation=s.generation
        mp.set_property_number("speed",1)
        chapter("Opening")
        next_phase(4)
    elseif phase==4 and settled() and math.abs(pos()-4)<.25 then
        mp.set_property_bool("pause",false)
        next_phase(5)
    elseif phase==5 and mp.get_time()-started>1.1 then
        assert(pos()>4 and pos()<8, "Chapter navigation overridden at "..pos())
        local skip=utils.parse_json(mp.get_property_native("user-data/neon/skip","{}")) or {}
        assert(skip.active and skip.label=="Skip Opening", "Manual skip no longer available")
        mp.set_property_bool("pause",true)
        next_phase(6);mp.commandv("script-message","neon-reload-current")
    elseif phase==6 and s.generation and s.generation>generation and settled() and pos()>4 and pos()<8 then
        mp.set_property_bool("pause",false)
        next_phase(7)
    elseif phase==7 and mp.get_time()-started>1.1 then
        assert(pos()>5 and pos()<10, "Reload navigation overridden at "..pos())
        mp.commandv("seek","1","absolute+exact")
        mp.set_property_number("speed",4)
        next_phase(8)
    elseif phase==8 and pos()>20 and settled() then
        assert(mp.get_time()-started<3, "Natural entry following a seek outside the opening did not auto-skip")
        timer:kill();print("SKIP_NAVIGATION_OK");mp.commandv("quit")
    end
end
timer=mp.add_periodic_timer(.04,function()
    local ok,err=pcall(tick)
    if not ok then timer:kill();print("SKIP_NAVIGATION_FAIL",phase,err);mp.commandv("quit","1") end
end)
"""

START_DRIVER = r"""
local mp=require "mp"
mp.register_event("playback-restart",function()
    mp.add_timeout(1.2,function()
        local pos=mp.get_property_number("time-pos",-1)
        if pos<7 or pos>10 then print("START_NAVIGATION_FAIL",pos);mp.commandv("quit","1")
        else print("START_NAVIGATION_OK");mp.commandv("quit") end
    end)
end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-skip-navigation-") as tmp:
        root = Path(tmp)
        (root / "neon.toml").write_text(
            "schema_version=2\n[skip]\nenabled=true\nauto_skip=true\n", encoding="utf-8")
        chapters = root / "chapters.txt"
        chapters.write_text(
            ";FFMETADATA1\n"
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=4000\ntitle=Intro\n"
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART=4000\nEND=20000\ntitle=Opening\n"
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART=20000\nEND=45000\ntitle=Story\n", encoding="utf-8")
        clip = root / "episode.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=s=160x90:r=24:d=45",
                        "-i", str(chapters), "-map", "0:v", "-map_chapters", "1",
                        "-c:v", "mpeg4", "-threads", "1", str(clip)], check=True, timeout=20)
        for driver, marker, args in [
            (DRIVER, "SKIP_NAVIGATION_OK", ["--pause", str(clip), str(clip)]),
            (START_DRIVER, "START_NAVIGATION_OK", ["--start=7", str(clip)]),
        ]:
            script = root / "driver.lua"
            script.write_text(driver, encoding="utf-8")
            result = subprocess.run(
                ["mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={ROOT / 'ui/neon_ui'}",
                 f"--script={script}", "--vo=null", "--ao=null", "--hwdec=no", "--idle=yes", *args],
                env=dict(os.environ, NEON_TEST_UI=str(ROOT / "ui/neon_ui"), NEON_LANGUAGE="en",
                         NEON_PRIVATE="1", NEON_OFFLINE="1"),
                text=True, capture_output=True, timeout=35)
            if result.returncode or marker not in result.stdout or "Lua error" in result.stdout + result.stderr:
                raise RuntimeError((result.stdout + result.stderr)[-5000:])
        print("Natural chapter skips and explicit chapter, reload and start navigation passed")


if __name__ == "__main__":
    main()
