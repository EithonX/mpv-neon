"""Exercise the ordinary loop controls and a session-scoped sleep timer against mpv."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from e2e_smoke import ROOT, locate_binaries

DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
package.path=os.getenv("NEON_TEST_UI").."/?.lua;"..package.path
local pages=require "pages"
local input=require "mp.input"
local state,gen,step,started,keep_before,timer
local function read()
    return utils.parse_json(mp.get_property_native("user-data/neon/state","{}")) or {}
end
local function row(page,label)
    for _,item in ipairs(pages.build_page(page,read()).items) do
        if item.label==label then return item end
    end
    error("Missing row "..label)
end
local function at(t)
    return not mp.get_property_bool("seeking") and math.abs(mp.get_property_number("time-pos",-10)-t)<.15
end
local function move(n) step=n;started=mp.get_time() end
local function ok() timer:kill();print("LOOP_TIMER_OK");mp.commandv("quit") end
move(1)
timer=mp.add_periodic_timer(.04,function()
    if mp.get_time()-started>6 and step~=9 then error("Timed out in loop/timer step "..step) end
    state=read()
    if step==1 and state.generation and state.generation>0 and mp.get_property_number("duration",0)>6 then
        gen=state.generation
        assert(row("playback","A-B Loop").submenu=="ab_loop")
        assert(row("ab_loop","Set end here").disabled)
        mp.commandv("script-message","neon-select-sub","sid","1",tostring(gen));move(20)
    elseif step==20 and mp.get_property_number("sid")==1 then
        mp.commandv("script-message","neon-adjust-timing","subtitle","0.25")
        mp.commandv("script-message","neon-adjust-timing","audio","0.1")
        move(21)
    elseif step==21 and math.abs(mp.get_property_number("sub-delay",0)-.25)<.001
        and math.abs(mp.get_property_number("audio-delay",0)-.1)<.001 then
        mp.commandv("script-message","neon-select-sub","sid","2",tostring(gen));move(22)
    elseif step==22 and mp.get_property_number("sid")==2 and math.abs(mp.get_property_number("sub-delay",0))<.001 then
        assert(math.abs(mp.get_property_number("audio-delay",0)-.1)<.001)
        mp.commandv("seek","0.5","absolute+exact");move(2)
    elseif step==2 and at(.5) then
        row("ab_loop","Set start here").action()
        assert(math.abs(mp.get_property_number("ab-loop-a")-.5)<.15)
        input.get=function(args) args.submit("1.5") end
        row("ab_loop","Edit end").action()
        assert(math.abs(mp.get_property_number("ab-loop-b")-1.5)<.001)
        row("loop_count","1").action()
        assert(mp.get_property("ab-loop-count")=="1")
        assert(mp.get_property_number("remaining-ab-loops")==1)
        row("ab_loop","Go to start").action()
        move(3)
    elseif step==3 and at(.5) then
        mp.set_property_bool("pause",false);move(4)
    elseif step==4 and mp.get_property_number("remaining-ab-loops")==0 then
        assert(mp.get_property_number("time-pos",10)<1.5,"loop did not return to A")
        mp.set_property_bool("pause",true)
        row("loop_count","Unlimited").action()
        keep_before=mp.get_property("keep-open")
        mp.commandv("script-message","neon-stop-after")
        move(10)
    elseif step==10 and mp.get_property("ab-loop-count")=="0" and mp.get_property("keep-open")=="always" then
        mp.set_property("file-local-options/loop-file","inf")
        move(11)
    elseif step==11 and mp.get_property("ab-loop-count")=="inf" and mp.get_property("keep-open")==keep_before then
        -- Explicitly reconfiguring playback options cancels the one-shot request without clobbering the user's changes.
        assert(mp.get_property("loop-file")=="inf")
        mp.commandv("script-message","neon-stop-after");move(12)
    elseif step==12 and mp.get_property("ab-loop-count")=="0" and mp.get_property("loop-file")=="no" then
        mp.commandv("script-message","neon-stop-after");move(13)
    elseif step==13 and mp.get_property("ab-loop-count")=="inf" and mp.get_property("loop-file")=="inf" then
        row("sleep_timer","15 min").action()
        assert(row("sleep_timer","Cancel timer"))
        move(5);mp.commandv("playlist-next","force")
    elseif step==5 and state.generation and state.generation~=gen
        and mp.get_property_number("playlist-playing-pos")==1 then
        assert(mp.get_property("ab-loop-a")=="no" and mp.get_property("ab-loop-b")=="no")
        assert(mp.get_property("ab-loop-count")=="inf","repeat count leaked")
        assert(mp.get_property("loop-file")=="no","repeat-file mode leaked")
        assert(math.abs(mp.get_property_number("audio-delay",0))<.001 and math.abs(mp.get_property_number("sub-delay",0))<.001,
            "timing correction leaked across files")
        assert(row("sleep_timer","Cancel timer"),"session timer did not survive next item")
        row("sleep_timer","Cancel timer").action()
        assert(row("playback","Sleep timer").value=="Off")
        if os.getenv("NEON_TEST_REAL_SLEEP")=="1" then
            input.get=function(args) args.submit("1") end
            row("sleep_timer","Custom time…").action()
            mp.set_property_bool("pause",false)
            -- Loop the fixture so playback is still active when the timer expires.
            mp.set_property("file-local-options/loop-file","inf")
            move(9)
        else ok() end
    elseif step==9 then
        if mp.get_property_bool("pause") then
            assert(mp.get_time()-started>=59,"timer paused early")
            assert(row("playback","Sleep timer").value=="Off")
            ok()
        elseif mp.get_time()-started>64 then error("Sleep timer failed to pause") end
    end
end)
mp.add_timeout(os.getenv("NEON_TEST_REAL_SLEEP")=="1" and 80 or 24,function()
    mp.commandv("quit","2")
end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-loop-") as directory:
        root = Path(directory)
        (root / "neon.toml").write_text("schema_version=2\n", encoding="utf-8")
        one, two = root / "First.mkv", root / "Second.mkv"
        captions=root/"captions.srt"
        captions.write_text("1\n00:00:00,000 --> 00:00:02,000\nExample\n",encoding="utf-8")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "color=s=160x90:r=24:d=8", "-f", "lavfi", "-i", "anullsrc=d=8",
                        "-i",captions,"-map","0:v","-map","1:a","-map","2:s","-map","2:s",
                        "-c:v", "mpeg4", "-threads", "1","-c:a","aac","-c:s","srt",
                        "-metadata:s:s:0","language=eng","-metadata:s:s:0","title=English Full Dialogue",
                        "-metadata:s:s:1","language=eng","-metadata:s:s:1","title=English SDH",one],
                       check=True, timeout=20)
        shutil.copyfile(one, two)
        driver = root / "driver.lua"
        driver.write_text(DRIVER, encoding="utf-8")
        real = os.environ.get("NEON_TEST_REAL_SLEEP") == "1"
        result = subprocess.run(
            ["mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={ROOT / 'ui/neon_ui'}", f"--script={driver}",
             "--vo=null", "--ao=null", "--pause", "--hwdec=no", "--idle=yes", one, two],
            env=dict(os.environ, NEON_TEST_UI=str(ROOT / "ui/neon_ui"), NEON_LANGUAGE="en",
                     NEON_PRIVATE="1", NEON_OFFLINE="1"),
            text=True, capture_output=True, timeout=85 if real else 28,
        )
        output = result.stdout + result.stderr
        if result.returncode or "LOOP_TIMER_OK" not in output or "Lua error" in output:
            raise RuntimeError(output[-5000:])
        print("Loop points, actual repetition, file-local timing restoration, and session timer passed" +
              ("; real timer expiry passed" if real else ""))


if __name__ == "__main__":
    main()
