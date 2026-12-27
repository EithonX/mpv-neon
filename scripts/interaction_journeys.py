"""Run user input through generated Neon bindings, real mpv and its console."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from e2e_smoke import locate_binaries
from playback_journeys import COMMON

ROOT = Path(__file__).resolve().parent.parent
MEDIA = r"""
local function key(name) mp.commandv("keypress",name) end
local function binding(name)
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority >= 0 and b.cmd and b.cmd:find(name,1,true) then return true end
    end
    return false
end
local function wait(seconds) return mp.get_time()-start>=seconds end
mp.add_periodic_timer(.025,function()
    if wait(5) then fail("media interactions"); return end
    local s=state()
    if not s or s.generation==0 or not mp.get_property_number("time-pos") then return end
    if step==1 and mp.get_property_bool("pause") then
        next_step(); key("MBTN_LEFT")
    elseif step==2 and wait(.24) then
        if not mp.get_property_bool("pause") then fail("single action leaked before double click"); return end
        next_step(); key("MBTN_LEFT_DBL")
    elseif step==3 and wait(.4) then
        if not mp.get_property_bool("pause") then fail("double click paused"); return end
        next_step(); key("MBTN_LEFT")
    elseif step==4 and wait(.45) then
        if mp.get_property_bool("pause") then fail("single click did not resume"); return end
        mp.set_property_bool("pause",true)
        next_step(); key("MBTN_RIGHT")
    elseif step==5 and binding("neon-menu-esc") then
        next_step(); key("TAB"); key("Ctrl+RIGHT"); key("q")
    elseif step==6 and wait(.25) and not binding("neon-menu-esc") then
        if not mp.get_property_bool("pause") or mp.get_property_number("time-pos",0)>1 then
            fail("menu leaked playback shortcut or q did not dismiss"); return
        end
        next_step(); key("Ctrl+f")
    elseif step==7 and binding("neon-search-esc") then
        next_step(); key("q"); key("SPACE"); key("x"); key("LEFT")
    elseif step==8 and wait(.25) then
        local results=utils.parse_json(mp.get_property_native("user-data/neon/search_results","") or "")
        if not results or results.query~="q x" then return end
        if mp.get_property_number("time-pos",0)>1 or not mp.get_property_bool("pause") then
            fail("search typed keys leaked or wrong query"); return
        end
        next_step(); mp.commandv("keydown","ESC")
        mp.add_timeout(.9,function() mp.commandv("keyup","ESC") end)
    elseif step==9 and wait(1.1) then
        if binding("neon-search-esc") or not mp.get_property_bool("pause") then fail("held search escape"); return end
        next_step(); mp.set_property_number("volume",147.25); mp.set_property_number("speed",1.35); key("z")
    elseif step==10 and wait(.4) then
        if math.abs(mp.get_property_number("speed",0)-1)>.001 then fail("speed toggle"); return end
        next_step(); ok()
    end
end)
"""
FOCUS = r"""
local function key(name) mp.commandv("keypress",name) end
local function binding(name)
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find(name,1,true) then return true end
    end
    return false
end
local function unchanged()
    return mp.get_property_number("playlist-pos")==0 and mp.get_property_bool("pause")
        and mp.get_property_number("time-pos",999)<2
end
mp.add_periodic_timer(.025,function()
    local age=mp.get_time()-start
    if age>5 then fail("focus interaction timeout"); return end
    local s=state()
    if not s or s.generation==0 or mp.get_property_number("time-pos")==nil then return end
    if step==1 and mp.get_property_bool("pause") then
        next_step(); key("MBTN_LEFT")
    elseif step==2 and age>.1 then
        next_step(); key("SPACE")
    elseif step==3 and age>.45 then
        if mp.get_property_bool("pause") then fail("delayed click undid Space"); return end
        mp.set_property_bool("pause",true)
        next_step(); key("Shift+F10")
    elseif step==4 and binding("neon-menu-esc") then
        next_step(); key("PLAY"); key("FORWARD"); key("MBTN_FORWARD")
    elseif step==5 and age>.3 then
        if not unchanged() or not binding("neon-menu-esc") then fail("menu leaked transport"); return end
        next_step(); key("q")
    elseif step==6 and not binding("neon-menu-esc") then
        next_step(); msg("neon-sub-search-toggle")
    elseif step==7 and binding("neon-search-esc") then
        next_step(); key("PLAYPAUSE"); key("FORWARD"); key("NEXT"); key("MBTN_FORWARD")
    elseif step==8 and age>.3 then
        if not unchanged() or not binding("neon-search-esc") then fail("search leaked transport"); return end
        next_step(); key("ESC")
    elseif step==9 and not binding("neon-search-esc") then
        next_step(); msg("neon-menu-open-standalone","playback")
    elseif step==10 and binding("neon-menu-esc") then
        next_step(); key("g"); key("o"); key("ENTER")
    elseif step==11 and binding("neon-input-guard-PLAY") then
        next_step(); key("PLAYPAUSE"); key("MBTN_FORWARD")
    elseif step==12 and age>.3 then
        if not unchanged() or not binding("neon-input-guard-PLAY") then fail("native picker leaked transport"); return end
        next_step(); key("ESC")
    elseif step==13 and not binding("neon-input-guard-PLAY") then
        next_step(); key("PLAY")
    elseif step==14 and age>.2 then
        if mp.get_property_bool("pause") then fail("transport guard remained after closing"); return end
        mp.set_property_bool("pause",true)
        mp.set_property_number("speed",1.35)
        next_step(); msg("neon-menu-open-standalone","speed")
    elseif step==15 and binding("neon-menu-esc") then
        next_step(); key("DOWN"); key("ENTER")
        mp.add_timeout(.08,function() key("ENTER") end)
    elseif step==16 and age>.2 then
        if mp.get_property_number("playlist-playing-pos")~=0 or math.abs(mp.get_property_number("speed")-.25)>.001 then
            fail("second Enter leaked into next playlist item"); return
        end
        next_step()
    elseif step==17 and age>.45 then
        next_step(); key("ENTER")
    elseif step==18 and age>.3 then
        if mp.get_property_number("playlist-playing-pos")~=1 then fail("activation guard did not release"); return end
        ok()
    end
end)
"""

DUAL_SEARCH = r"""
local function key(name) mp.commandv("keypress",name) end
local function result_slot()
    local raw=mp.get_property_native("user-data/neon/search_results")
    local result=type(raw)=="string" and utils.parse_json(raw)
    return type(result)=="table" and result.slot
end
mp.add_periodic_timer(.025,function()
    local age=mp.get_time()-start
    if age>5 then fail("dual search or speed timeout"); return end
    local s=state()
    if not s or s.generation==0 or not mp.get_property_number("time-pos") then return end
    if step==1 then
        local raw=mp.get_property_native("user-data/neon/catalog")
        local catalog=type(raw)=="string" and utils.parse_json(raw)
        if not catalog or not catalog.tracks["1"] or not catalog.tracks["2"] then return end
        if catalog.tracks["1"].role~="Dialogue" or catalog.tracks["2"].role~="Signs / songs" then
            fail("fixture subtitle roles"); return
        end
        next_step(); msg("neon-sub-search-toggle")
    elseif step==2 and result_slot() then
        if result_slot()~="sid" then fail("search default chose secondary signs"); return end
        next_step(); key("TAB")
    elseif step==3 and result_slot()=="secondary-sid" then
        next_step(); key("ESC"); mp.commandv("seek","5.5","absolute+exact")
    elseif step==4 and age>.3 and not mp.get_property_bool("seeking") then
        if mp.get_property("sub-text","")~="" or mp.get_property("secondary-sub-text","")~="" then
            fail("subtitle speed not applied to both tracks"); return
        end
        next_step(); mp.commandv("seek","10.5","absolute+exact")
    elseif step==5 and age>.3 and not mp.get_property_bool("seeking") then
        if mp.get_property("sub-text")~="PRIMARY" or mp.get_property("secondary-sub-text")~="SECONDARY" then
            fail("both subtitle cues must be visible at doubled timestamps"); return
        end
        local a,b=mp.get_property_number("sub-start"),mp.get_property_number("secondary-sub-start")
        if not a or not b or math.abs(a-5)>.1 or math.abs(b-a)>.001 then
            fail("mpv subtitle start properties must remain raw timestamps"); return
        end
        ok()
    end
end)
"""

LOCK_TRANSITION = r"""
local function binding(name)
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find(name,1,true) then return true end
    end
    return false
end
local function finish_file()
    mp.commandv("seek","39.5","absolute+exact")
    mp.set_property_bool("pause",false)
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>7 then fail("playlist lock transition timeout"); return end
    local s=state()
    if step==1 and s and s.generation>0 and mp.get_property_number("duration",0)>39 then
        next_step(); msg("neon-lock-controls")
    elseif step==2 and binding("neon-release-lock") then
        next_step(); finish_file()
    elseif step==3 and mp.get_property_number("playlist-pos")==1 and mp.get_property_number("time-pos") then
        if not binding("neon-release-lock") then fail("lock released during playlist transition"); return end
        mp.set_property_bool("pause",true)
        next_step(); mp.commandv("keypress","SPACE")
    elseif step==4 and age>.25 then
        if not mp.get_property_bool("pause") or not binding("neon-release-lock") then
            fail("second file controls unlocked"); return
        end
        next_step(); finish_file()
    elseif step==5 and mp.get_property_bool("idle-active") then
        next_step()
    elseif step==6 and age>.2 then
        if binding("neon-release-lock") or not binding("neon-hub-enter") then fail("idle did not release lock"); return end
        ok()
    end
end)
"""
TRACK_IDENTITY = r"""
package.path="scripts/neon_ui/?.lua;"..package.path
local Pages=require "pages"
local original_path=os.getenv("NEON_TRACK_ORIGINAL")
local replacement_path=os.getenv("NEON_TRACK_REPLACEMENT")
local saved_id
local selected_command
local old_row
local function track(path)
    for _,t in ipairs(mp.get_property_native("track-list") or {}) do
        if t.type=="sub" and t["external-filename"]==path then return t end
    end
end
local function row_for(title)
    for _,row in ipairs(Pages.build_page("sub_primary",state()).items) do
        if row.label and row.label:find(title,1,true) then return row end
    end
end
local function capture(row)
    local original=mp.commandv
    local captured
    mp.commandv=function(...)
        local args={...}
        if args[1]=="script-message" and args[2]=="neon-select-sub" then captured=args; return true end
        return original(...)
    end
    row.action()
    mp.commandv=original
    return captured
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>5 then fail("track identity timeout"); return end
    local s=state()
    if not s or s.generation==0 or not mp.get_property_number("time-pos") then return end
    if step==1 then
        next_step(); msg("neon-select-sub","sid","1",tostring(s.generation))
        mp.commandv("sub-add",original_path,"auto","External Original","eng")
    elseif step==2 and age>.3 and track(original_path) then
        saved_id=track(original_path).id
        old_row=row_for("External Original")
        if not old_row then fail("original row unavailable"); return end
        selected_command=capture(old_row)
        if not selected_command or not selected_command[6] then fail("expected identity missing"); return end
        next_step()
        mp.commandv("sub-remove",tostring(saved_id))
        mp.commandv("sub-add",replacement_path,"auto","External Replacement","rus")
    elseif step==3 and age>.3 and track(replacement_path) then
        if track(replacement_path).id~=saved_id then fail("fixture did not reproduce id reuse"); return end
        if capture(old_row) then fail("stale row dispatched replacement"); return end
        if mp.get_property_number("sid")~=1 then fail("fixture must preserve original selection"); return end
        next_step(); mp.commandv(selected_command[1],selected_command[2],selected_command[3],selected_command[4],selected_command[5],selected_command[6])
    elseif step==4 and age>.3 then
        if mp.get_property_number("sid")~=1 then fail("native accepted stale identity"); return end
        local row=row_for("External Replacement")
        if not row then fail("replacement row unavailable"); return end
        next_step(); row.action()
    elseif step==5 and mp.get_property_number("sid")==saved_id then
        ok()
    end
end)
"""
PREFS = r"""
mp.add_periodic_timer(.025,function()
    if mp.get_time()-start>5 then fail("preferences not restored"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 then
        if mp.get_property_number("volume")~=147.25 then fail("volume not restored"); return end
        next_step(); mp.commandv("keypress","z")
    elseif mp.get_property_number("speed",0)>1.34 and mp.get_property_number("speed",0)<1.36 then ok() end
end)
"""
CAPPED_PREFS = r"""
mp.add_periodic_timer(.025,function()
    if mp.get_time()-start>5 then fail("volume cap restore"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if mp.get_property_number("volume") ~= 100 then fail("explicit volume cap ignored"); return end
    ok()
end)
"""
IDLE = r"""
local function key(name) mp.commandv("keypress",name) end
local function binding(name)
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority >= 0 and b.cmd and b.cmd:find(name,1,true) then return true end
    end
    return false
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>10 then fail("idle path picker"); return end
    if step==1 and binding("neon-hub-enter") then
        next_step(); key("ENTER")
    elseif step==2 and mp.get_time()-start>.25 then
        if binding("neon-hub-enter") then fail("hub captured native picker"); return end
        next_step()
        local path=os.getenv("NEON_OPEN_FIXTURE")
        local index=1
        local function type_next()
            if index>#path then key("ENTER"); return end
            local char=path:sub(index,index)
            key(char==" " and "SPACE" or char)
            index=index+1
            mp.add_timeout(.05,type_next)
        end
        type_next()
    elseif step==3 and mp.get_property("path")==os.getenv("NEON_OPEN_FIXTURE")
        and not mp.get_property_bool("idle-active") then ok() end
end)
"""

POTPLAYER = r"""
local function key(name) mp.commandv("keypress",name) end
local function menu()
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find("neon-menu-esc",1,true) then return true end
    end
    return false
end
mp.add_periodic_timer(.025,function()
    local age=mp.get_time()-start
    if age>5 then fail("potplayer preset"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 then next_step(); key("MBTN_RIGHT")
    elseif step==2 and age>.24 then
        if menu() then fail("right single preempted double"); return end
        next_step(); key("MBTN_RIGHT_DBL")
    elseif step==3 and age>.45 then
        if menu() then fail("double opened context menu"); return end
        next_step(); key("MBTN_RIGHT")
    elseif step==4 and age>.45 and menu() then
        next_step(); key("q")
    elseif step==5 and age>.15 then
        if menu() then fail("q did not dismiss"); return end
        next_step(); key("a")
    elseif step==6 and menu() then
        next_step(); key("q")
    elseif step==7 and age>.15 then next_step(); key("l")
    elseif step==8 and menu() then
        next_step(); key("q")
    elseif step==9 and age>.15 then next_step(); key("h")
    elseif step==10 and menu() then
        next_step(); key("q")
    elseif step==11 and age>.2 and not menu() then next_step(); key("MBTN_LEFT")
    elseif step==12 then
        if not mp.get_property_bool("pause") then next_step(); ok()
        elseif age>.25 then fail("potplayer instant click") end
    end
end)
"""
AUDIO = r"""
local function has_filter(label)
    for _,f in ipairs(mp.get_property_native("af") or {}) do
        if f.label==label and f.enabled then return true end
    end
    return false
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>5 then fail("acoustics"); return end
    local s=state()
    if not s or s.generation==0 or not mp.get_property_number("aid") then return end
    if step==1 then
        if not mp.commandv("af","add","@user:lavfi=[volume=0.8]") then fail("user filter"); return end
        next_step(); msg("neon-set-acoustics","night")
    elseif step==2 and s.acoustics_applied=="night" then
        if not has_filter("neon") or not has_filter("user") then fail("night replaced user filter"); return end
        next_step(); msg("neon-set-acoustics","headphones")
    elseif step==3 and (s.acoustics_applied=="headphones" or age>1) then
        if not has_filter("neon") or not has_filter("user") or
            (s.acoustics_applied~="headphones" and s.acoustics_applied~="night") then
            fail("profile failure lost previous filter"); return
        end
        next_step(); msg("neon-set-acoustics","night")
    elseif step==4 and s.acoustics_applied=="night" then
        next_step(); mp.commandv("af","remove","@neon")
    elseif step==5 and s.acoustics_applied=="reference" then
        if s.acoustics~="night" or not has_filter("user") then fail("external removal state"); return end
        next_step(); msg("neon-set-acoustics","night")
    elseif step==6 and s.acoustics_applied=="night" then
        next_step(); msg("neon-set-acoustics","reference")
    elseif step==7 and s.acoustics_applied=="reference" then
        if has_filter("neon") or not has_filter("user") then fail("reference failed restore"); return end
        next_step(); ok()
    end
end)
"""


PASSTHROUGH_AUDIO = r"""
local function has_filter(label)
    for _,f in ipairs(mp.get_property_native("af") or {}) do
        if f.label==label then return true end
    end
    return false
end
local function spdif() return (mp.get_property("audio-out-params/format","") or ""):match("^spdif")~=nil end
local function initialized()
    return type(mp.get_property_native("af-metadata/neon"))=="table"
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>7 then fail("passthrough transition"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and spdif() and s.acoustics_status=="suspended" then
        if s.acoustics~="night" or s.acoustics_applied~="reference" or has_filter("neon")
            or s.smooth_pans_configured or not s.smooth_pans_passthrough then
            fail("startup bitstream guard"); return
        end
        next_step(); mp.set_property_number("aid",1)
    elseif step==2 and not spdif() and s.acoustics_status=="initialized" then
        if s.acoustics_applied~="night" or not initialized() or not s.smooth_pans_configured then
            fail("PCM did not initialize requested profile"); return
        end
        if not mp.commandv("af","add","@user:!lavfi=[volume=0.9]") then fail("user filter setup"); return end
        next_step(); mp.set_property_number("aid",2)
    elseif step==3 and spdif() and s.acoustics_status=="suspended" then
        if has_filter("neon") or not has_filter("user") or s.smooth_pans_configured
            or not s.smooth_pans_passthrough then fail("transition did not suspend only Neon"); return end
        next_step(); mp.set_property_number("aid",1)
    elseif step==4 and not spdif() and s.acoustics_status=="initialized" then
        if not initialized() or not has_filter("user") or not s.smooth_pans_configured
            or s.smooth_pans_passthrough then fail("PCM resume lost owned preferences or user filter"); return end
        ok()
    end
end)
"""

IDLE_PROFILE = r"""
local confirmed_at, mismatch_at
local function has_neon()
    for _,f in ipairs(mp.get_property_native("af") or {}) do
        if f.label=="neon" then return true end
    end
    return false
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>7 then fail("idle profile"); return end
    local s=state()
    if not s then return end
    if step==1 and mp.get_property_bool("idle-active") then
        next_step(); msg("neon-set-acoustics","night")
    elseif step==2 and s.acoustics=="night" then
        if s.acoustics_status~="waiting" or has_neon() or s.acoustics_applied~="reference" then
            fail("idle request incorrectly installed filter"); return
        end
        next_step(); mp.commandv("loadfile",os.getenv("NEON_OPEN_FIXTURE"))
    elseif step==3 and s.generation>0 then
        local actual = has_neon() and type(mp.get_property_native("af-metadata/neon"))=="table"
        local reported = s.acoustics_status=="initialized" and s.acoustics_applied=="night"
        if reported and not actual then
            mismatch_at=mismatch_at or mp.get_time()
            if mp.get_time()-mismatch_at>.5 then fail("PCM initialization reported without a live filter"); return end
        else mismatch_at=nil end
        if reported and actual then
            confirmed_at=confirmed_at or mp.get_time()
            if mp.get_time()-confirmed_at>.15 then ok() end
        else confirmed_at=nil end
    end
end)
"""

FAILED_IDLE_FILTER = r"""
local function has_neon()
    for _,f in ipairs(mp.get_property_native("af") or {}) do
        if f.label=="neon" then return true end
    end
    return false
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>7 then fail("failed idle filter"); return end
    local s=state()
    if not s then return end
    if step==1 and mp.get_property_bool("idle-active") then
        if not mp.commandv("af","add","@neon:lavfi=[nonexistent_filter_xyz=1]") then fail("idle invalid af fixture"); return end
        next_step(); msg("neon-set-acoustics","night")
    elseif step==2 and s.acoustics_status=="custom" then
        if not has_neon() or s.acoustics_applied~=nil then fail("idle foreign af reported applied"); return end
        next_step(); mp.commandv("loadfile",os.getenv("NEON_OPEN_FIXTURE"))
    elseif step==3 and s.generation>0 and age>.5 then
        if s.acoustics_applied~=nil or s.acoustics_status~="custom" or not has_neon()
            or mp.get_property_native("af-metadata/neon")~=nil then fail("failed filter reported initialized"); return end
        ok()
    end
end)
"""


def main():
    cli, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-interactions-") as tmp:
        root = Path(tmp)
        cfg = root / "portable config"
        cfg.mkdir()
        fixture = root / "Film With Spaces.mkv"
        srt = root / "dialogue.srt"
        srt.write_text("1\n00:00:00,000 --> 00:00:05,000\nq x\n")
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=s=160x90:r=24:d=40",
            "-f", "lavfi", "-i", "anullsrc=d=40", "-i", srt,
            "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "mpeg4", "-c:a", "aac",
            "-c:s", "srt", "-metadata:s:a:0", "language=jpn", "-metadata:s:s:0", "language=eng",
            "-metadata:s:s:0", "title=English Full Dialogue", fixture,
        ], check=True, timeout=30)
        original, replacement = root / "original.srt", root / "replacement.srt"
        original.write_text("1\n00:00:00,000 --> 00:00:05,000\nOriginal\n")
        replacement.write_text("1\n00:00:00,000 --> 00:00:05,000\nReplacement\n")
        text = "schema_version=2\n[hardware]\ntier='lite'\n"
        (cfg / "target-settings.toml").write_text(text)
        (cfg / "neon.toml").write_text(text)
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
        shutil.copytree(ROOT / "ui/neon_ui", cfg / "scripts/neon_ui", dirs_exist_ok=True)

        def run(name, script, *paths, private=False, extra_args=()):
            driver = root / f"{name}.lua"
            driver.write_text(COMMON + script)
            result = subprocess.run([
                "mpv", f"--config-dir={cfg}", f"--script={plugin}", f"--script={driver}",
                "--vo=null", "--ao=null", "--hwdec=no", "--pause", "--sub-auto=no", "--idle=yes",
                "--input-doubleclick-time=300", "--term-status-msg=", "--ytdl=no", *extra_args, *map(str, paths)
            ], cwd=cfg, capture_output=True, text=True, timeout=20,
                env=dict(os.environ, NEON_OFFLINE="1", NEON_PRIVATE=str(int(private)),
                         NEON_OPEN_FIXTURE=str(fixture), NEON_LANGUAGE="en",
                         NEON_TRACK_ORIGINAL=str(original), NEON_TRACK_REPLACEMENT=str(replacement)))
            out = result.stdout + result.stderr
            if result.returncode or "JOURNEY_OK" not in out or "Lua error" in out or f"[{name}] FAIL" in out:
                raise RuntimeError(f"{name}:\n{out[-6000:]}")
            print(f"{name}: passed")

        run("controls_and_preferences", MEDIA, fixture)
        prefs = json.loads((cfg / "neon-state.json").read_text())
        assert prefs["volume"] == 147.25 and abs(prefs["saved_speed"]-1.35) < .001, prefs
        run("portable_preferences_restore", PREFS, fixture)
        run("preferences_with_explicit_volume_cap", CAPPED_PREFS, fixture, extra_args=("--volume-max=100",))
        assert json.loads((cfg / "neon-state.json").read_text())["volume"] == 147.25
        run("idle_path_with_spaces", IDLE, private=True)
        second = root / "Second episode.mkv"
        shutil.copy2(fixture, second)
        run("modal_transport_and_contested_click", FOCUS, fixture, second, private=True)
        dual = root / "Dual subtitle fixture.mkv"
        primary, signs = root / "primary.srt", root / "signs.srt"
        primary.write_text("1\n00:00:05,000 --> 00:00:07,000\nPRIMARY\n")
        signs.write_text("1\n00:00:05,000 --> 00:00:07,000\nSECONDARY\n")
        subprocess.run([
            "ffmpeg", "-v", "error", "-i", fixture, "-i", primary, "-i", signs,
            "-map", "0:v", "-map", "0:a", "-map", "1:s", "-map", "2:s", "-c:v", "copy",
            "-c:a", "copy", "-c:s", "srt", "-metadata:s:s:0", "language=eng",
            "-metadata:s:s:0", "title=English Full Dialogue", "-metadata:s:s:1", "language=eng",
            "-metadata:s:s:1", "title=English Signs & Songs", dual
        ], check=True, timeout=30)
        run("dual_dialogue_role_and_shared_timestamps", DUAL_SEARCH, dual, private=True,
            extra_args=("--sid=1", "--secondary-sid=2", "--sub-speed=2"))
        run("stale_external_subtitle_identity", TRACK_IDENTITY, fixture, private=True)
        run("playlist_lock_transition_and_idle", LOCK_TRANSITION, fixture, second, private=True, extra_args=("--keep-open=no",))
        run("audio_profiles_and_external_filter_change", AUDIO, fixture, private=True)
        run("idle_profile_waits_for_pcm",IDLE_PROFILE,private=True)
        run("failed_idle_filter_is_not_applied", FAILED_IDLE_FILTER, private=True)
        bitstream = root / "Bitstream fixture.mkv"
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=s=160x90:r=24:d=8",
            "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000:duration=8",
            "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=8",
            "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "mpeg4",
            "-c:a:0", "aac", "-c:a:1", "ac3", bitstream,
        ], check=True, timeout=30)
        acoustic_text=text+"[audio]\nacoustics='night'\n[video]\nsmooth_pans=true\n"
        (cfg / "target-settings.toml").write_text(acoustic_text)
        (cfg / "neon.toml").write_text(acoustic_text)
        subprocess.run([cli,"compile-bundle",cfg],check=True,capture_output=True,timeout=15)
        run("acoustics_bitstream_to_pcm",PASSTHROUGH_AUDIO,bitstream,private=True,
            extra_args=("--audio-spdif=ac3","--aid=2"))
        text += "[input]\npreset='potplayer'\n"
        (cfg / "target-settings.toml").write_text(text)
        (cfg / "neon.toml").write_text(text)
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
        run("potplayer_mouse_and_keyboard", POTPLAYER, fixture, private=True)


if __name__ == "__main__":
    main()
