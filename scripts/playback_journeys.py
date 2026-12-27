"""Test the generated configuration and actual mpv controls, not just selector mocks."""
import hashlib
import json
import os
from pathlib import Path
import shutil
from struct import pack
import subprocess
import tempfile

from e2e_smoke import locate_binaries

ROOT = Path(__file__).resolve().parent.parent
COMMON = r"""
local mp=require "mp"
local utils=require "mp.utils"
local start=mp.get_time()
local step=1
local finished=false
local function state()
    if finished then return nil end
    return utils.parse_json(mp.get_property_native("user-data/neon/state","") or "")
end
local function msg(...) mp.commandv("script-message", ...) end
local function fail(what)
    if finished then return end
    finished=true
    print("FAIL",what,step,mp.get_property("sid"),mp.get_property("secondary-sid"),
        mp.get_property("aid"),mp.get_property("pause"),mp.get_property("user-data/neon/state",""))
    mp.commandv("quit","1")
end
local function next_step()
    step=step+1
    start=mp.get_time()
end
local function ok()
    if finished then return end
    finished=true
    print("JOURNEY_OK")
    mp.commandv("quit","0")
end
local function selected(a,b)
    return mp.get_property_number("sid")==a and mp.get_property_number("secondary-sid")==b
        and mp.get_property_bool("sub-visibility")== (a~=nil)
        and mp.get_property_bool("secondary-sub-visibility")== (b~=nil)
end
"""
SUBS = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("subtitles"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and selected(2,nil) then
        next_step(); mp.set_property_number("aid",2)
    elseif step==2 and selected(1,nil) and mp.get_property_number("aid")==2 then
        next_step(); mp.set_property_number("aid",1)
    elseif step==3 and selected(2,nil) and mp.get_property_number("aid")==1 then
        next_step(); msg("neon-select-sub","sid","0",tostring(s.generation))
    elseif step==4 and selected(nil,nil) and s.subtitles.scope=="file" then
        next_step(); mp.set_property_number("aid",2)
    elseif step==5 and mp.get_property_number("aid")==2 and selected(nil,nil) then
        next_step(); msg("neon-set-sub-mode","primary")
    elseif step==6 and selected(1,nil) then ok() end
end)
"""
LATE = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("late subtitle"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and selected(nil,nil) then
        next_step(); mp.commandv("sub-add",os.getenv("NEON_LATE"),"auto","English Full Dialogue","eng")
    elseif step==2 and selected(2,nil) then ok() end
end)
"""
OPTIONS = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("dialogue preferences"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and selected(3,nil) then
        next_step(); msg("neon-toggle-full-dialogue")
    elseif step==2 and selected(1,nil) then
        next_step(); msg("neon-toggle-full-dialogue")
    elseif step==3 and selected(3,nil) then ok() end
end)
"""
PGS_DIALOGUE = r"""
local function bitmap_tracks()
    local tracks=mp.get_property_native("track-list") or {}
    local count=0
    for _,track in ipairs(tracks) do
        if track.type=="sub" then
            count=count+1
            if track.codec~="hdmv_pgs_subtitle" or track.lang~="eng" then
                fail("expected English PGS tracks");return false
            end
        end
    end
    return count==2
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("default bitmap dialogue"); return end
    local s=state()
    if not s or s.generation==0 or not bitmap_tracks() then return end
    if step==1 and selected(1,nil) and s.subtitles.always_dialogue then
        next_step(); msg("neon-select-sub","sid","0",tostring(s.generation))
    elseif step==2 and selected(nil,nil) and s.subtitles.scope=="file" then
        if mp.get_time()-start<.4 then return end
        next_step(); msg("neon-set-sub-mode","primary")
    elseif step==3 and selected(1,nil) then
        next_step(); msg("neon-toggle-full-dialogue")
    elseif step==4 and selected(nil,nil) and not s.subtitles.always_dialogue then
        next_step(); msg("neon-toggle-full-dialogue")
    elseif step==5 and selected(1,nil) and s.subtitles.always_dialogue then ok() end
end)
"""
PGS_EXPECT = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("bitmap selection"); return end
    local s=state()
    if not s or s.generation==0 then return end
    local matched
    if explicit then
        matched=mp.get_property("sid")=="no" and s.track_continuity.primary=="explicit"
    else
        matched=selected(expected,nil)
    end
    if matched and s.subtitles.always_dialogue==full_dialogue and mp.get_time()-start>.4 then ok() end
end)
"""
DELEGATE = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("mpv delegation"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and mp.get_property_number("sid")==2 and s.subtitles.reason=="mpv_language_selection" then
        next_step(); msg("neon-sub-mode-cycle")
    elseif step==2 and selected(nil,nil) and s.sub_mode=="off" then
        next_step(); msg("neon-sub-mode-cycle")
    elseif step==3 and mp.get_property_number("sid")==2 and s.sub_mode=="primary"
        and mp.get_property_bool("sub-visibility") then ok() end
end)
"""
NATIVE_DELEGATE_RELOAD = r"""
local generation
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("native subtitle choice after delegated reload"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and mp.get_property_number("sid")==2 then
        generation=s.generation
        next_step(); mp.commandv("keypress","j")
    elseif step==2 and mp.get_property_number("sid")==3 and s.track_continuity.primary=="manual" then
        assert(mp.set_property_number("file-local-options/sub-delay",.35))
        next_step(); mp.commandv("seek","18","absolute+exact")
    elseif step==3 and math.abs(mp.get_property_number("time-pos",0)-18)<.1 and not mp.get_property_bool("seeking") then
        next_step(); msg("neon-reload-current")
    elseif step==4 and s.generation>generation and mp.get_property_number("sid")==3
        and math.abs(mp.get_property_number("time-pos",0)-18)<.1
        and math.abs(mp.get_property_number("sub-delay",0)-.35)<.001 then ok() end
end)
"""
RELOAD = r"""
local generation
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("local reload subtitle intent"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and selected(2,nil) then
        generation=s.generation
        next_step(); mp.set_property_number("sid",1)
    elseif step==2 and mp.get_property_number("sid")==1 and s.subtitles.scope=="file" then
        next_step(); msg("neon-select-sub","secondary-sid","3",tostring(s.generation))
    elseif step==3 and selected(1,3) then
        next_step()
        mp.set_property_bool("sub-visibility",false)
        mp.set_property_number("sub-delay",0.35)
        mp.set_property_number("secondary-sub-delay",-0.2)
        mp.set_property_number("speed",1.25)
        mp.commandv("seek","18","absolute+exact")
    elseif step==4 and math.abs(mp.get_property_number("time-pos",0)-18)<.1 and not mp.get_property_bool("seeking")
        and not mp.get_property_bool("sub-visibility") and s.subtitles.scope=="file" then
        next_step(); msg("neon-reload-current")
    elseif step==5 and s.generation>generation and math.abs(mp.get_property_number("time-pos",0)-18)<.1
        and not mp.get_property_bool("seeking") and mp.get_property_number("sid")==1
        and mp.get_property_number("secondary-sid")==3 and not mp.get_property_bool("sub-visibility")
        and mp.get_property_bool("secondary-sub-visibility")
        and math.abs(mp.get_property_number("sub-delay",0)-0.35)<.001
        and math.abs(mp.get_property_number("secondary-sub-delay",0)+0.2)<.001
        and mp.get_property_bool("pause") and math.abs(mp.get_property_number("speed",0)-1.25)<.001 then
        next_step(); generation=s.generation
        mp.commandv("loadfile",os.getenv("NEON_NEXT"),"replace")
    elseif step==6 and s.generation>generation and selected(2,nil) then ok() end
end)
"""
EXTERNAL_RELOAD = r"""
local generation, original_path
local function external_id()
    for _,track in ipairs(mp.get_property_native("track-list",{})) do
        if track.type=="sub" and track.external and track["external-filename"]==original_path then
            return track.id
        end
    end
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("external subtitle lost on reload"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and selected(2,nil) then
        generation=s.generation
        original_path=os.getenv("NEON_LATE")
        assert(mp.commandv("sub-add",original_path,"auto","Selected external dialogue","eng"))
        next_step()
    elseif step==2 and external_id() then
        msg("neon-select-sub","sid",tostring(external_id()),tostring(s.generation))
        next_step()
    elseif step==3 and external_id()==mp.get_property_number("sid") and s.subtitles.scope=="file" then
        msg("neon-track-scope","playlist",tostring(s.generation))
        assert(mp.set_property_number("file-local-options/sub-delay",.35))
        assert(mp.set_property_number("file-local-options/sub-speed",1.025))
        mp.commandv("seek","18","absolute+exact")
        next_step()
    elseif step==4 and math.abs(mp.get_property_number("time-pos",0)-18)<.1 and not mp.get_property_bool("seeking") then
        msg("neon-reload-current"); next_step()
    elseif step==5 and s.generation>generation and math.abs(mp.get_property_number("time-pos",0)-18)<.1
        and not mp.get_property_bool("seeking") and external_id() and external_id()==mp.get_property_number("sid")
        and math.abs(mp.get_property_number("sub-delay",0)-.35)<.001
        and math.abs(mp.get_property_number("sub-speed",0)-1.025)<.001
        and s.track_continuity.scope=="playlist" then
        generation=s.generation
        mp.commandv("loadfile",os.getenv("NEON_NEXT"),"replace"); next_step()
    elseif step==6 and s.generation>generation and selected(2,nil) and not external_id()
        and math.abs(mp.get_property_number("sub-delay",0))<.001 and mp.get_property_number("sub-speed")==1
        and s.track_continuity.scope=="series" and mp.get_property_number("aid")==1 then
        ok()
    end
end)
"""
EXTERNAL_CHANGED = r"""
local generation,original_bytes
local path=os.getenv("NEON_CHANGED_SUB")
local function external_id()
    for _,track in ipairs(mp.get_property_native("track-list",{})) do
        if track.type=="sub" and track.external and track["external-filename"]==path then return track.id end
    end
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("external replacement or reversion not handled"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and selected(2,nil) then
        generation=s.generation
        assert(mp.commandv("sub-add",path,"auto","External fixture","eng"))
        next_step()
    elseif step==2 and external_id() then
        msg("neon-select-sub","sid",tostring(external_id()),tostring(s.generation));next_step()
    elseif step==3 and external_id()==mp.get_property_number("sid") and s.subtitles.scope=="file" then
        local r=assert(io.open(path,"rb"));original_bytes=r:read("*a");r:close()
        local f=assert(io.open(path,"w"))
        f:write("1\n00:00:00,000 --> 00:00:03,000\nChanged caption\n");f:close()
        mp.commandv("seek","18","absolute+exact");next_step()
    elseif step==4 and math.abs(mp.get_property_number("time-pos",0)-18)<.1 and not mp.get_property_bool("seeking") then
        msg("neon-reload-current");next_step()
    elseif step==5 and s.generation>generation and math.abs(mp.get_property_number("time-pos",0)-18)<.1
        and not mp.get_property_bool("seeking") then
        if external_id() then fail("changed external subtitle was reattached");return end
        if selected(2,nil) then
            local f=assert(io.open(path,"wb"));f:write(original_bytes);f:close()
            generation=s.generation
            msg("neon-reload-current");next_step()
        end
    elseif step==6 and s.generation>generation and math.abs(mp.get_property_number("time-pos",0)-18)<.1
        and not mp.get_property_bool("seeking") and external_id()==mp.get_property_number("sid") then
        if not external_id() then fail("reverted external identity was not retained");return end
        ok()
    end
end)
"""
AUTO_EXTERNAL_TIMING = r"""
local original, generation
local reloading=false
mp.add_hook("on_preloaded",90,function()
    if reloading then assert(mp.set_property_number("file-local-options/sub-speed",1)) end
end)
local changed=os.getenv("NEON_AUTO_EXTERNAL_CHANGED")=="1"
local function selected_external()
    local sid=mp.get_property_number("sid")
    for _,track in ipairs(mp.get_property_native("track-list",{})) do
        if track.type=="sub" and track.id==sid and track.external then return track["external-filename"] end
    end
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("automatic external timing"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and selected_external() and s.track_continuity.primary=="automatic" then
        generation=s.generation; original=selected_external()
        msg("neon-adjust-timing","subtitle","0.35")
        assert(mp.set_property_number("file-local-options/sub-speed",1.025))
        if changed then
            local f=assert(io.open(original,"w"))
            f:write("1\n00:00:02,000 --> 00:00:03,000\nChanged\n"); f:close()
        end
        mp.commandv("seek","8","absolute+exact"); next_step()
    elseif step==2 and math.abs(mp.get_property_number("time-pos",0)-8)<.1 and not mp.get_property_bool("seeking")
        and math.abs(mp.get_property_number("sub-delay",0)-.35)<.001 then
        reloading=true; msg("neon-reload-current"); next_step()
    elseif step==3 and s.generation>generation and selected_external()==original
        and math.abs(mp.get_property_number("time-pos",0)-8)<.1 and not mp.get_property_bool("seeking") then
        if changed then
            if mp.get_time()-start>2.5 then
                if math.abs(mp.get_property_number("sub-delay",0))>.001
                    or math.abs(mp.get_property_number("sub-speed",1)-1)>.001 then fail("changed sidecar restored timing "..tostring(mp.get_property_number("sub-delay")).." "..tostring(mp.get_property_number("sub-speed")));return end
                ok()
            end
        elseif math.abs(mp.get_property_number("sub-delay",0)-.35)<.001
            and math.abs(mp.get_property_number("sub-speed",0)-1.025)<.001
            and s.track_continuity.primary=="automatic" then ok() end
    end
end)
"""
LOCK = r"""
local held_at
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("lock controls"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and mp.get_property_bool("pause") then
        next_step(); msg("neon-lock-controls")
    elseif step==2 and mp.get_time()-start>.25 then
        if os.getenv("NEON_EXPECT_MODERNZ")=="1" and mp.get_property_native("user-data/osc/visibility")~="never" then fail("OSC not hidden"); return end
        next_step()
        mp.commandv("keypress","SPACE")
        msg("neon-primary-click","instant")
        msg("neon-potplayer-rclick-dbl")
        mp.commandv("keypress","Ctrl+Alt+UP")
    elseif step==3 and mp.get_time()-start>.3 then
        if not mp.get_property_bool("pause") or math.abs(mp.get_property_number("audio-delay",0))>.001 then
            fail("input leaked while locked"); return
        end
        next_step(); mp.commandv("keydown","ESC"); mp.add_timeout(.2,function() mp.commandv("keyup","ESC") end)
    elseif step==4 and mp.get_time()-start>1 then
        if not mp.get_property_bool("pause") then fail("short escape"); return end
        next_step(); mp.commandv("keydown","ESC")
        mp.add_timeout(.9,function() mp.commandv("keyup","ESC") end)
    elseif step==5 and mp.get_time()-start>1.1 then
        if os.getenv("NEON_EXPECT_MODERNZ")=="1" and mp.get_property_native("user-data/osc/visibility")~="auto" then fail("OSC not restored"); return end
        next_step(); mp.commandv("keypress","SPACE")
    elseif step==6 and not mp.get_property_bool("pause") then ok() end
end)
"""
MANUAL_SKIP = r"""
local function skip()
    return utils.parse_json(mp.get_property_native("user-data/neon/skip","") or "")
end
local function at(position)
    return math.abs(mp.get_property_number("time-pos",0)-position)<.2 and not mp.get_property_bool("seeking")
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then
        print("SKIP_STATE",mp.get_property("time-pos"),mp.get_property("user-data/neon/skip"),
            utils.format_json(mp.get_property_native("chapter-list")))
        fail("chapter skip/undo"); return
    end
    local s,k=state(),skip()
    if not s or s.generation==0 then return end
    if step==1 and mp.get_property_number("duration",0)>30 then
        next_step(); mp.commandv("seek","5","absolute+exact")
    elseif step==2 and at(5) and k and k.active and k.label=="Skip Opening" then
        next_step(); mp.commandv("keypress","TAB")
    elseif step==3 and at(20) and k and not k.active then
        next_step(); mp.commandv("keypress","Ctrl+z")
    elseif step==4 and at(5) and k and k.active then
        next_step(); mp.commandv("seek","25","absolute+exact")
    elseif step==5 and at(25) and k and not k.active then
        next_step(); mp.commandv("keypress","TAB"); mp.commandv("keypress","Ctrl+z")
    elseif step==6 and mp.get_time()-start>.3 then
        if not at(25) then fail("skip or consumed undo moved outside segment"); return end
        ok()
    end
end)
"""
CUSTOM_SKIP_SHORTCUTS = r"""
package.path="scripts/neon_ui/?.lua;"..package.path
local Pages=require "pages"
local function at(position)
    return math.abs(mp.get_property_number("time-pos",0)-position)<.2 and not mp.get_property_bool("seeking")
end
local function active()
    local skip=utils.parse_json(mp.get_property_native("user-data/neon/skip","") or "")
    return skip and skip.active
end
local function key(name) mp.commandv("keypress",name) end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>8 then fail("custom skip shortcut or undo expiry");return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and active() and mp.get_property_bool("user-data/neon/skip-notice-ui-ready") then
        local bindings=mp.get_property_native("input-bindings")
        if Pages.shortcut_hint("neon-skip-accept",bindings,"Tab")~="F7"
            or Pages.shortcut_hint("neon-skip-undo",bindings,"Ctrl+z")~="F8" then fail("wrong effective skip keys");return end
        next_step();mp.commandv("seek","5","absolute+exact")
    elseif step==2 and at(5) and active() then
        next_step();key("TAB");key("Ctrl+z")
    elseif step==3 and age>.25 then
        if not at(5) then fail("overridden default skip moved playback");return end
        next_step();key("F7")
    elseif step==4 and at(20) and not active() then
        next_step();key("F8")
    elseif step==5 and at(5) and active() then
        next_step();key("F7")
    elseif step==6 and at(20) and not active() then
        next_step()
    elseif step==7 and age>5.3 then
        next_step();key("F8")
    elseif step==8 and age>.3 then
        if not at(20) then fail("undo remained after five seconds");return end
        ok()
    end
end)
"""


CHAPTER_UPDATE = r"""
local old_revision, generation, new_revision
local function skip()
    return utils.parse_json(mp.get_property_native("user-data/neon/skip","") or "")
end
local function catalog()
    return utils.parse_json(mp.get_property_native("user-data/neon/segments","") or "")
end
local function at(position)
    return math.abs(mp.get_property_number("time-pos",0)-position)<.2 and not mp.get_property_bool("seeking")
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("late chapter update and segment navigation"); return end
    local s,k,c=state(),skip(),catalog()
    if not s or s.generation==0 then return end
    if step==1 and mp.get_property_number("duration",0)>30 and c and #c.items==1 then
        old_revision,generation=c.revision,c.generation
        if c.items[1].source~="chapter" or c.items[1].label~="Skip Opening" then fail("opening provenance");return end
        next_step(); mp.commandv("seek","5","absolute+exact")
    elseif step==2 and at(5) and k and k.active then
        next_step()
        if not mp.set_property_native("chapter-list",{
            {title="Story",time=0},{title="Recap",time=10},{title="Story",time=20}
        }) then fail("chapter-list write"); return end
    elseif step==3 and mp.get_time()-start>.6 then
        if k and k.active then fail("stale opening remained active"); return end
        if not c or c.revision==old_revision or #c.items~=1 or c.items[1].label~="Skip Recap" then
            fail("chapter catalog was not rebuilt"); return
        end
        new_revision=c.revision
        next_step(); mp.commandv("keypress","TAB")
        msg("neon-segment-jump",tostring(generation),tostring(old_revision),"0","end")
    elseif step==4 and mp.get_time()-start>.4 then
        if not at(5) then fail("old segment still seekable"); return end
        next_step(); msg("neon-segment-jump",tostring(generation),tostring(new_revision),"0","start")
    elseif step==5 and at(10) and k and k.active and k.label=="Skip Recap" then
        next_step(); msg("neon-segment-jump",tostring(generation),tostring(new_revision),"0","end")
    elseif step==6 and at(20) and k and not k.active then
        next_step(); mp.commandv("keypress","Ctrl+z")
    elseif step==7 and at(10) then
        next_step(); mp.commandv("stop")
    elseif step==8 and mp.get_property_bool("idle-active") and not catalog() then ok() end
end)
"""
AUTO_SKIP = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("automatic chapter skip"); return end
    local s=state()
    if not s or s.generation==0 then return end
    local position=mp.get_property_number("time-pos",0)
    if step==1 and mp.get_time()-start>.6 then
        if position>1 or not mp.get_property_bool("pause") then fail("auto skip moved a paused viewer");return end
        next_step();mp.set_property_bool("pause",false)
    elseif step==2 and position>=20 and position<21 and not mp.get_property_bool("seeking") then
        mp.set_property_bool("pause",true)
        next_step(); mp.commandv("keypress","Ctrl+z")
    elseif step==3 and position<1 and mp.get_time()-start>.8 and not mp.get_property_bool("seeking") then
        next_step();mp.set_property_bool("pause",false)
    elseif step==4 and mp.get_time()-start>.65 then
        if position>2 then fail("undo was followed by another automatic skip");return end
        ok()
    end
end)
"""
AUTO_SKIP_RELOAD = r"""
local generation
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("automatic skip exact reload");return end
    local s=state()
    if not s or s.generation==0 then return end
    local pos=mp.get_property_number("time-pos",0)
    if step==1 and pos<1 then
        generation=s.generation
        mp.set_property_bool("pause",false);next_step()
    elseif step==2 and pos>=20 and pos<21 and not mp.get_property_bool("seeking") then
        mp.set_property_bool("pause",true);mp.commandv("keypress","Ctrl+z");next_step()
    elseif step==3 and pos<1 and not mp.get_property_bool("seeking") then
        msg("neon-reload-current");next_step()
    elseif step==4 and s.generation>generation and pos<1 and not mp.get_property_bool("seeking")
        and mp.get_property_bool("pause") then
        mp.set_property_bool("pause",false);next_step()
    elseif step==5 and mp.get_time()-start>.75 then
        if pos>2 then fail("consumed skip repeated after reload");return end
        generation=s.generation
        mp.commandv("loadfile",os.getenv("NEON_SKIP_NEXT"),"replace");next_step()
    elseif step==6 and s.generation>generation and pos<1 and not mp.get_property_bool("seeking") then
        mp.set_property_bool("pause",false); next_step()
    elseif step==7 and pos>=20 and pos<21 and not mp.get_property_bool("seeking") then ok() end
end)
"""
AUTO_SKIP_LOOP = r"""
local crossed=false
mp.add_periodic_timer(.04,function()
    if mp.get_time()-start>6 then fail("explicit A-B loop has priority over auto skip");return end
    local s=state()
    if not s or s.generation==0 then return end
    local pos=mp.get_property_number("time-pos",0)
    if step==1 and pos<1 then
        assert(mp.set_property("file-local-options/ab-loop-a","0.5"))
        assert(mp.set_property("file-local-options/ab-loop-b","1.5"))
        assert(mp.set_property("file-local-options/ab-loop-count","inf"))
        mp.commandv("seek","0.5","absolute+exact")
        next_step()
    elseif step==2 and not mp.get_property_bool("seeking") and math.abs(pos-.5)<.1 then
        mp.set_property_bool("pause",false);next_step()
    elseif step==3 then
        if pos>2 then fail("automatic chapter skip broke the requested loop");return end
        if pos>1.25 then crossed=true end
        if crossed and pos<.8 then
            assert(mp.set_property("file-local-options/ab-loop-a","no"))
            assert(mp.set_property("file-local-options/ab-loop-b","no"))
            next_step()
        end
    elseif step==4 then
        if pos>=20 then fail("ending an explicit loop unexpectedly skipped the chosen opening");return end
        if pos>2.1 and pos<5 and not mp.get_property_bool("seeking") then
            local k=utils.parse_json(mp.get_property_native("user-data/neon/skip","") or "")
            if not k or not k.active then fail("manual skip unavailable after ending loop");return end
            next_step();msg("neon-skip-accept")
        end
    elseif step==5 and pos>=20 and pos<21 and not mp.get_property_bool("seeking") then
        ok()
    end
end)
"""
DIALOGUE_NAVIGATION = r"""
local cases={
    {row=3,target=2.7,slot="sub-text",text="First"},
    {row=6,target=4.15,slot="secondary-sub-text",text="Uno"},
    {row=1,target=2.7,slot="sub-text",text="First"},
    {row=2,from=7.8,target=7.1,slot="sub-text",text="Second"},
    {row=3,target=12.6,slot="sub-text",text="Third"},
    {row=4,target=9.65,slot="secondary-sub-text",text="Dos"},
    {row=5,from=10.1,target=9.65,slot="secondary-sub-text",text="Dos"},
    {row=6},
    {row=3,target=12.6,slot="sub-text",text="Third",playing=true},
}
local case,phase,phase_since=1,"prepare",mp.get_time()
local before
local function phase_to(p) phase=p; phase_since=mp.get_time() end
local function menu_bound()
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find("neon-menu-enter",1,true) then return true end
    end
    return false
end
local function key(k) mp.commandv("keypress",k) end
local function choose(index)
    for _=2,index do key("DOWN") end
    key("ENTER")
end
local function type_time(text, done)
    local strokes={"END","Ctrl+u"}
    for i=1,#text do strokes[#strokes+1]=text:sub(i,i) end
    strokes[#strokes+1]="ENTER"
    local function send(i)
        if not mp.get_property_bool("user-data/mpv/console/open") then fail("time input closed unexpectedly"); return end
        key(strokes[i])
        if i==#strokes then done() else mp.add_timeout(.06,function() send(i+1) end) end
    end
    phase_to("typing")
    send(1)
end
local function near(pos,target,playing)
    return pos and pos>=target-.07 and pos<=target+(playing and .6 or .08)
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-phase_since>7 then
        fail("dialogue navigation "..case.." "..phase.." position="..tostring(mp.get_property_number("time-pos")))
        return
    end
    local s=state()
    if not s or s.generation==0 then return end
    local pos=mp.get_property_number("time-pos")
    local seeking=mp.get_property_bool("seeking")
    if case<=#cases then
        local item=cases[case]
        if phase=="prepare" then
            local primary=mp.get_property_native("sub-lines") or {}
            local secondary=mp.get_property_native("secondary-sub-lines") or {}
            if #primary~=3 or #secondary~=2 or not pos or seeking then return end
            if item.from then
                mp.set_property_bool("pause",true)
                mp.commandv("seek",tostring(item.from),"absolute+exact")
                phase_to("position")
                return
            end
            phase_to("open")
        elseif phase=="position" and not seeking and near(pos,item.from,false) then
            phase_to("open")
        elseif phase=="open" then
            if seeking then return end
            before=pos
            mp.set_property_bool("pause",not item.playing)
            msg("neon-menu-open-standalone","dialogue_navigation")
            phase_to("menu")
        elseif phase=="menu" and menu_bound() then
            choose(item.row)
            phase_to("verify")
        elseif phase=="verify" and not seeking and not menu_bound() then
            if item.target then
                if not near(pos,item.target,item.playing) or mp.get_property(item.slot)~=item.text then return end
            elseif mp.get_time()-phase_since<.4 then
                return
            elseif math.abs(pos-before)>.08 then
                fail("missing line changed position"); return
            end
            if mp.get_property_bool("pause")~=(not item.playing) then fail("dialogue changed pause"); return end
            print("DIALOGUE_CASE",case,pos,item.text or "no next line")
            case=case+1
            phase_to("prepare")
        end
        return
    end
    if phase=="prepare" then
        mp.set_property_bool("pause",true)
        msg("neon-menu-open-standalone","playback")
        phase_to("time_menu")
    elseif phase=="time_menu" and menu_bound() then
        choose(2)
        phase_to("invalid_input")
    elseif phase=="invalid_input" and mp.get_property_bool("user-data/mpv/console/open") then
        before=mp.get_property_number("time-pos")
        type_time("99",function() phase_to("retry_input") end)
    elseif phase=="retry_input" and mp.get_time()-phase_since>.35
        and mp.get_property_bool("user-data/mpv/console/open") then
        if not near(pos,before,false) then fail("invalid time moved playback"); return end
        type_time("5.125",function() phase_to("time_verify") end)
    elseif phase=="time_verify" and not seeking and near(pos,5.125,false) then
        if not mp.get_property_bool("pause") then fail("exact time changed pause"); return end
        ok()
    end
end)
"""
EMBEDDED_DIALOGUE = r"""
local function menu_bound()
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find("neon-menu-enter",1,true) then return true end
    end
    return false
end
local function choose(row)
    for _=2,row do mp.commandv("keypress","DOWN") end
    mp.commandv("keypress","ENTER")
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("embedded dialogue"); return end
    local s=state()
    if not s or s.generation==0 then return end
    local pos=mp.get_property_number("time-pos")
    if not pos or mp.get_property_bool("seeking") then return end
    if step==1 then
        next_step(); mp.commandv("seek","7.8","absolute+exact")
    elseif step==2 and mp.get_property("sub-text")=="Second" then
        next_step(); msg("neon-menu-open-standalone","dialogue_navigation")
    elseif step==3 and menu_bound() then
        next_step(); choose(2)
    elseif step==4 and math.abs(pos-7.1)<.08 and mp.get_property("sub-text")=="Second" then
        if not mp.get_property_bool("pause") then fail("embedded primary changed pause"); return end
        next_step(); mp.commandv("seek","10.1","absolute+exact")
    elseif step==5 and mp.get_property("secondary-sub-text")=="Dos" then
        next_step(); msg("neon-menu-open-standalone","dialogue_navigation")
    elseif step==6 and menu_bound() then
        next_step(); choose(5)
    elseif step==7 and math.abs(pos-9.65)<.08 and mp.get_property("secondary-sub-text")=="Dos" then
        if not mp.get_property_bool("pause") then fail("embedded secondary changed pause"); return end
        ok()
    end
end)
"""
TRACK_CONTINUITY = r"""
local function at(position, audio, primary, secondary)
    return mp.get_property_number("playlist-playing-pos")==position
        and mp.get_property_number("aid")==audio and selected(primary,secondary)
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("series continuity"); return end
    local s=state()
    if not s or not s.track_continuity or s.generation==0 then return end
    local t=s.track_continuity
    local g=tostring(s.generation)
    if step==1 and mp.get_property_number("playlist-playing-pos")==0
        and mp.get_property_number("aid")==1 then
        next_step(); mp.set_property_number("aid",2)
    elseif step==2 and t.audio=="manual" and mp.get_property_number("aid")==2 then
        next_step(); msg("neon-select-sub","sid","2",g)
    elseif step==3 and t.primary=="manual" then
        next_step(); msg("neon-select-sub","secondary-sid","3",g)
    elseif step==4 and at(0,2,2,3) and t.secondary=="manual" then
        next_step(); mp.commandv("playlist-play-index","3")
    elseif step==5 and at(3,1,3,1) and t.audio=="carried"
        and t.primary=="carried" and t.secondary=="carried" then
        next_step(); mp.commandv("playlist-play-index","0")
    elseif step==6 and at(0,2,2,3) and t.audio=="carried" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==7 and at(1,1,3,1) and t.audio=="carried" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==8 and mp.get_property_number("playlist-playing-pos")==2
        and mp.get_property_number("aid")==1 and t.audio=="unavailable"
        and t.primary=="unavailable" and t.secondary=="carried"
        and mp.get_property_number("secondary-sid")==2 then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==9 and at(3,1,3,1) and t.audio=="carried"
        and t.primary=="carried" and t.secondary=="carried" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==10 and mp.get_property_number("playlist-playing-pos")==4
        and mp.get_property_number("aid")==1 and t.audio=="automatic"
        and t.primary=="automatic" and t.secondary=="automatic" then ok() end
end)
"""
MULTILINGUAL_CONTINUITY = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>6 then fail("multilingual continuity"); return end
    local s=state()
    if not s or s.generation==0 then return end
    local t=s.track_continuity
    local position=mp.get_property_number("playlist-playing-pos")
    local aid=mp.get_property_number("aid")
    local g=tostring(s.generation)
    if step==1 and position==0 and aid==1 and selected(1,nil) and t.primary=="automatic" then
        next_step(); msg("neon-select-audio","2",g)
    elseif step==2 and aid==2 and t.audio=="manual" and selected(1,nil) then
        next_step(); msg("neon-select-sub","sid","3",g)
    elseif step==3 and selected(3,nil) and t.primary=="manual" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==4 and position==1 and aid==1 and selected(1,nil)
        and t.audio=="carried" and t.primary=="carried" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==5 and position==2 and aid==1 and selected(2,nil)
        and t.audio=="unavailable" and t.primary=="unavailable" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==6 and position==3 and aid==1 and selected(1,nil)
        and t.audio=="carried" and t.primary=="carried" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==7 and position==4 and aid==1 and selected(1,nil)
        and t.audio=="automatic" and t.primary=="automatic" then
        local count=0
        for _,track in ipairs(mp.get_property_native("track-list") or {}) do
            if track.type=="sub" then
                count=count+1
                if track.codec~="dvd_subtitle" or track.lang~="eng" then
                    fail("expected English DVD subtitle")
                    return
                end
            elseif track.type=="audio" and track.id==aid and track.lang~="tur" then
                fail("expected Turkish audio")
                return
            end
        end
        if count==1 then ok() end
    end
end)
"""
PLAYLIST_SCOPE = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("opt-in playlist continuity"); return end
    local s=state()
    if not s or not s.track_continuity or s.generation==0 then return end
    local t=s.track_continuity
    local g=tostring(s.generation)
    if step==1 and mp.get_property_number("aid")==1 then
        next_step(); msg("neon-track-scope","playlist",g)
    elseif step==2 and t.scope=="playlist" then
        next_step(); msg("neon-select-audio","2",g)
    elseif step==3 and t.audio=="manual" and mp.get_property_number("aid")==2 then
        next_step(); msg("neon-select-sub","sid","2",g)
    elseif step==4 and t.primary=="manual" then
        next_step(); msg("neon-select-sub","secondary-sid","0",g)
    elseif step==5 and t.secondary=="manual" and selected(2,nil) then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==6 and mp.get_property_number("playlist-playing-pos")==1 and selected(3,nil)
        and mp.get_property_number("aid")==1 and t.scope=="playlist"
        and t.audio=="carried" and t.primary=="carried" and t.secondary=="carried" then
        next_step(); msg("neon-track-defaults",g)
    elseif step==7 and t.scope=="series" and t.audio=="automatic" and t.primary=="automatic"
        and t.secondary=="automatic" and mp.get_property_number("aid")==2 then ok() end
end)
"""

FIXED_LAUNCH_TRACKS = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("explicit fixed launch tracks");return end
    local s=state()
    if not s or s.generation==0 then return end
    local t=s.track_continuity
    local g=tostring(s.generation)
    local pos=mp.get_property_number("playlist-playing-pos")
    if step==1 and pos==0 and mp.get_property_number("aid")==2 and mp.get_property_number("sid")==2
        and mp.get_property("secondary-sid")=="no" and t.audio=="explicit"
        and t.primary=="explicit" and t.secondary=="explicit" then
        next_step(); msg("neon-select-audio","1",g)
    elseif step==2 and t.audio=="manual" and mp.get_property_number("aid")==1 then
        next_step(); msg("neon-select-sub","sid","1",g)
    elseif step==3 and t.primary=="manual" and mp.get_property_number("sid")==1 then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==4 and pos==1 and mp.get_property_number("aid")==2 and mp.get_property_number("sid")==2
        and mp.get_property("secondary-sid")=="no" and t.audio=="explicit"
        and t.primary=="explicit" and t.secondary=="explicit" then ok() end
end)
"""
LOCAL_LAUNCH_TRACKS = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("explicit per-file launch tracks");return end
    local s=state()
    if not s or s.generation==0 then return end
    local t=s.track_continuity
    local pos=mp.get_property_number("playlist-playing-pos")
    if step==1 and pos==0 and mp.get_property_number("aid")==2 and mp.get_property_number("sid")==2
        and mp.get_property("secondary-sid")=="no" and t.audio=="explicit"
        and t.primary=="explicit" and t.secondary=="explicit" then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==2 and pos==1 and mp.get_property_number("aid")==2 and selected(3,nil)
        and t.audio=="automatic" and t.primary=="automatic" and t.secondary=="automatic" then ok() end
end)
"""
CAPTION_POLICY = r"""
local expected=tonumber(os.getenv("NEON_EXPECT_CAPTION"))
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("subtitle policy"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if selected(expected,nil) and s.track_continuity.primary=="automatic" then ok() end
end)
"""
NATIVE_CONTINUITY = r"""
local requested_revision
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("delegated native subtitle continuity"); return end
    local s=state()
    if not s or not s.track_continuity or s.generation==0 then return end
    local t=s.track_continuity
    local position=mp.get_property_number("playlist-playing-pos")
    local observed=s.subtitles and s.subtitles.observed_ids
    local function confirmed(id,status)
        return t.primary==status and observed and observed[1]==id
            and (status~="manual" or (requested_revision and s.revision>requested_revision))
            and mp.get_property_number("sid")==id
            and (id~=nil or (mp.get_property("sid")=="no" and s.subtitles.applied=="off"))
    end
    if step==1 and position==0 and mp.get_property_number("sid") then
        requested_revision=s.revision
        next_step()
        if mp.get_property_number("sid")==2 then
            mp.commandv("cycle","sid")
        else
            mp.set_property_number("sid",2)
        end
    elseif step==2 and position==0 and confirmed(mp.get_property_number("sid"),"manual") then
        if mp.get_property_number("sid")~=2 then
            requested_revision=s.revision
            next_step(); mp.set_property_number("sid",2)
        else
            next_step()
        end
    elseif step==3 and position==0 and confirmed(2,"manual") then
        next_step(); mp.commandv("playlist-next","force")
    elseif step==4 and position==1 and confirmed(3,"carried") then
        requested_revision=s.revision
        next_step(); mp.set_property("sid","no")
    elseif step==5 and position==1 and confirmed(nil,"manual") then
        next_step(); mp.commandv("playlist-prev","force")
    elseif step==6 and position==0 and confirmed(nil,"carried") then ok() end
end)
"""
EDITED_SEARCH = r"""
local function matched(result, expected)
    if #result.results~=1 then return false end
    local hit=result.results[1]
    return hit.snippet:find(expected,1,true)~=nil
        and type(hit.match_start_byte)=="number" and type(hit.match_end_byte)=="number"
        and hit.snippet:sub(hit.match_start_byte+1,hit.match_end_byte)==expected
end
local function query(s, text, ticket)
    local sid=tostring(mp.get_property_number("sid"))
    msg("neon-sub-search",text,"sid",tostring(s.generation),sid,tostring(ticket))
end
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("edited inline subtitle search"); return end
    local s=state()
    if not s or s.generation==0 then return end
    local result=utils.parse_json(mp.get_property_native("user-data/neon/search_results","") or "")
    if step==1 and mp.get_property_number("sid") then
        next_step(); query(s,"Alpha",1)
    elseif step==2 and result and result.request==1 and result.status=="ready" then
        if not matched(result,"Alpha") then fail("old file excerpt"); return end
        next_step()
        local file=assert(io.open(os.getenv("NEON_EDITED_SEARCH"),"wb"))
        file:write("1\n00:00:01,000 --> 00:00:02,000\n"..string.rep("Updated context. ",30).."Bravo\n")
        file:close()
        mp.commandv("sub-reload")
    elseif step==3 and mp.get_time()-start>.2 then
        next_step(); query(s,"Bravo",2)
    elseif step==4 and result and result.request==2 and result.status=="ready" then
        if not matched(result,"Bravo") then fail("stale cue cache or edited excerpt"); return end
        next_step(); query(s,"Alpha",3)
    elseif step==5 and result and result.request==3 and result.status=="ready" then
        if #result.results~=0 then fail("old cue retained"); return end
        ok()
    end
end)
"""

HISTORY = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("history"); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and mp.get_property_number("duration",0)>30 then
        next_step(); mp.commandv("seek","21","absolute+exact")
    elseif step==2 and math.abs(mp.get_property_number("time-pos",0)-21)<.1 and not mp.get_property_bool("seeking") then
        ok()
    end
end)
"""
RESUME = r"""
mp.add_periodic_timer(.05,function()
    if mp.get_time()-start>5 then fail("resume record"); return end
    local s=state()
    if not s or s.generation==0 then return end
    local resume=tonumber((mp.get_property_native("user-data/neon/resume")))
    if resume and math.abs(resume-21)<.1 then ok() end
end)
"""


def synthetic_pgs(path):
    def segment(pts, kind, data):
        return pack(">2sIIBH", b"PG", pts, pts, kind, len(data)) + data

    pcs = pack(">HHBHBBB", 160, 90, 0x10, 0, 0x80, 0, 0) + bytes([1]) + pack(">HBBHH", 0, 0, 0, 2, 2)
    wds = bytes([1]) + pack(">BHHHH", 0, 2, 2, 2, 2)
    pds = bytes([0, 0, 0, 16, 128, 128, 0, 1, 235, 128, 128, 255])
    rle = b"\x01\x01\x00\x00" * 2
    ods = pack(">HBB", 0, 0, 0xc0) + (len(rle) + 4).to_bytes(3, "big") + pack(">HH", 2, 2) + rle
    clear = pack(">HHBHBBB", 160, 90, 0x10, 1, 0, 0, 0) + bytes([0])
    path.write_bytes(b"".join(segment(9000, kind, payload) for kind, payload in
                     [(0x16, pcs), (0x17, wds), (0x14, pds), (0x15, ods), (0x80, b"")])
                     + segment(90000, 0x16, clear) + segment(90000, 0x80, b""))


def main():
    cli, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-journeys-") as tmp:
        root = Path(tmp)
        signs, dialogue, cc = [root / f"{name}.srt" for name in ("signs", "dialogue", "cc")]
        for path in (signs, dialogue, cc):
            path.write_text(f"1\n00:00:00,000 --> 00:00:03,000\n{path.stem}\n")
        clip, late_clip = root / "mixed.mkv", root / "late.mkv"
        common = [
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=s=160x90:r=24:d=40",
            "-f", "lavfi", "-i", "anullsrc=d=40", "-f", "lavfi", "-i", "anullsrc=d=40",
            "-i", signs, "-i", dialogue, "-i", cc, "-map", "0:v", "-map", "1:a",
            "-map", "2:a", "-c:v", "mpeg4", "-c:a", "aac", "-metadata:s:a:0", "language=jpn",
            "-metadata:s:a:1", "language=eng",
        ]
        subprocess.run([*common, "-map", "3:s", "-map", "4:s", "-map", "5:s", "-c:s", "srt",
                        "-metadata:s:s", "language=eng", "-metadata:s:s:0", "title=Signs & Songs",
                        "-metadata:s:s:1", "title=Full Dialogue", "-metadata:s:s:2", "title=English CC",
                        "-disposition:s:0", "0", "-disposition:s:1", "default", clip],
                       check=True, timeout=30)
        subprocess.run([*common, "-map", "3:s", "-c:s", "srt", "-metadata:s:s", "language=eng",
                        "-metadata:s:s:0", "title=Signs & Songs", late_clip], check=True, timeout=30)

        def profile(name, settings):
            cfg = root / name
            cfg.mkdir()
            text = "schema_version=2\n[hardware]\ntier='lite'\n" + settings
            (cfg / "target-settings.toml").write_text(text)
            (cfg / "neon.toml").write_text(text)
            subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
            assert (cfg / "neon.toml").read_text() == text, "Generated configuration pinned sparse defaults"
            return cfg

        def run(name, lua, cfg, media, *args, private=True, ui=False, cwd=None):
            driver = cfg / f"{name}.lua"
            driver.write_text(COMMON + lua)
            modernz = os.environ.get("NEON_MODERNZ_LUA") if ui else None
            if ui:
                (cfg / "scripts").mkdir(exist_ok=True)
                shutil.copytree(ROOT / "ui/neon_ui", cfg / "scripts/neon_ui", dirs_exist_ok=True)
                if modernz:
                    asset = next(a for a in json.loads((ROOT / "manifest.json").read_text())["assets"]
                                 if a["id"] == "modernz_lua")
                    assert hashlib.sha256(Path(modernz).read_bytes()).hexdigest() == asset["sha256"]
                    shutil.copyfile(modernz, cfg / "scripts/modernz.lua")
                    icons = os.environ.get("NEON_MODERNZ_ICONS")
                    if icons:
                        asset = next(a for a in json.loads((ROOT / "manifest.json").read_text())["assets"]
                                     if a["id"] == "modernz_icons")
                        assert hashlib.sha256(Path(icons).read_bytes()).hexdigest() == asset["sha256"]
                        (cfg / "fonts").mkdir(exist_ok=True)
                        shutil.copyfile(icons, cfg / "fonts/modernz-icons.ttf")
            result = subprocess.run(
                ["mpv", f"--config-dir={cfg}", f"--script={plugin}", f"--script={driver}",
                 "--vo=null", "--ao=null", "--hwdec=no", "--pause", "--sub-auto=no",
                 "--term-status-msg=", "--ytdl=no", *args, str(media)],
                capture_output=True, text=True, timeout=30, cwd=cwd,
                env=dict(os.environ, NEON_OFFLINE="1", NEON_PRIVATE="1" if private else "0",
                         NEON_LATE=str(dialogue), NEON_EXPECT_MODERNZ="1" if modernz else "0"),
            )
            if result.returncode or "JOURNEY_OK" not in result.stdout or "Lua error" in result.stdout or f"[{name}] FAIL" in result.stdout:
                raise SystemExit(f"{name}:\n{result.stdout}\n{result.stderr[-2000:]}")
            print(f"{name}: passed")

        chapters = root / "chapters.ffmeta"
        chapters.write_text(
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=20000\ntitle=Opening\n"
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART=20000\nEND=40000\ntitle=Story\n"
        )
        chapter_media = root / "chapters.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-i", clip, "-i", chapters, "-map", "0",
                        "-map_chapters", "1", "-c", "copy", chapter_media], check=True, timeout=30)
        run("manual_chapter_skip_and_undo", MANUAL_SKIP,
            profile("skip_manual", "[skip]\nenabled=true\naniskip=false\nauto_skip=false\n"), chapter_media)
        custom_skip = profile("skip_custom", "[skip]\nenabled=true\naniskip=false\nauto_skip=false\n")
        (custom_skip / "user-input.conf").write_text(
            "Tab ignore\nCtrl+z ignore\nF7 script-message neon-skip-accept\nF8 script-message neon-skip-undo\n"
        )
        subprocess.run([cli, "compile-bundle", custom_skip], check=True, capture_output=True, timeout=15)
        run("custom_skip_shortcuts_and_undo_expiry", CUSTOM_SKIP_SHORTCUTS, custom_skip, chapter_media,
            ui=True, cwd=custom_skip)
        run("late_chapters_replace_stale_skip", CHAPTER_UPDATE,
            profile("skip_changed", "[skip]\nenabled=true\naniskip=false\nauto_skip=false\n"), chapter_media, "--idle=yes")
        run("automatic_skip_undo_does_not_repeat", AUTO_SKIP,
            profile("skip_auto", "[skip]\nenabled=true\naniskip=false\nauto_skip=true\n"), chapter_media)
        chapter_next = root / "chapters-next.mkv"
        shutil.copyfile(chapter_media, chapter_next)
        os.environ["NEON_SKIP_NEXT"] = str(chapter_next)
        run("automatic_skip_consumption_survives_verified_reload_only", AUTO_SKIP_RELOAD,
            profile("skip_reload", "[skip]\nenabled=true\naniskip=false\nauto_skip=true\n"), chapter_media, ui=True)
        run("explicit_loop_overrides_automatic_skip", AUTO_SKIP_LOOP,
            profile("skip_loop", "[skip]\nenabled=true\naniskip=false\nauto_skip=true\n"), chapter_media)
        next_media = root / "next.mkv"
        shutil.copyfile(clip, next_media)
        os.environ["NEON_NEXT"] = str(next_media)
        run("audio_switch", SUBS, profile("switch", "[subtitles]\ndefault_mode='primary'\nalways_dialogue=false\n"), clip, "--aid=1")
        run("late_translation", LATE, profile("late", "[subtitles]\ndefault_mode='primary'\n"), late_clip, "--aid=1")
        run("same_language_dialogue", OPTIONS,
            profile("options", "[subtitles]\nalways_dialogue=true\nprefer_accessibility=true\n"), clip, "--aid=2")
        pgs = root / "dialogue.sup"
        synthetic_pgs(pgs)
        bitmap = root / "English PGS.mkv"
        bitmap_sdh = root / "English SDH only.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-i", clip, "-f", "sup", "-i", pgs,
                        "-map", "0:v", "-map", "0:a:1", "-map", "1:s", "-map", "1:s",
                        "-c", "copy", "-metadata:s:s", "language=eng",
                        "-metadata:s:s:0", "title=English", "-metadata:s:s:1", "title=English SDH",
                        "-disposition:s:0", "0", "-disposition:s:1", "default+hearing_impaired", bitmap],
                       check=True, timeout=15)
        subprocess.run(["ffmpeg", "-v", "error", "-i", bitmap, "-map", "0:v", "-map", "0:a",
                        "-map", "0:s:1", "-c", "copy", bitmap_sdh], check=True, timeout=15)
        run("default_english_bitmap_dialogue", PGS_DIALOGUE, profile("pgs_default", ""), bitmap)
        run("bitmap_accessibility_preference", "local expected=2;local full_dialogue=true;local explicit=false\n"+PGS_EXPECT,
            profile("pgs_accessible", "[subtitles]\nprefer_accessibility=true\n"), bitmap)
        run("bitmap_sdh_only_fallback", "local expected=1;local full_dialogue=true;local explicit=false\n"+PGS_EXPECT,
            profile("pgs_sdh_only", ""), bitmap_sdh)
        run("bitmap_explicit_full_dialogue_off", "local expected=nil;local full_dialogue=false;local explicit=false\n"+PGS_EXPECT,
            profile("pgs_dialogue_off", "[subtitles]\nalways_dialogue=false\n"), bitmap)
        run("bitmap_explicit_native_sid_off", "local expected=nil;local full_dialogue=true;local explicit=true\n"+PGS_EXPECT,
            profile("pgs_native_off", ""), bitmap, "--sid=no")

        run("empty_slang_delegates", DELEGATE, profile("delegate", "[subtitles]\nslang=[]\n"), clip,
            "--aid=1", "--slang=en")
        run("native_keyboard_pick_delegated_reload", NATIVE_DELEGATE_RELOAD,
            profile("native_delegate", "[subtitles]\nslang=[]\n"), clip, "--aid=1", "--slang=en", ui=True)
        run("native_keyboard_pick_disabled_scoring_reload", NATIVE_DELEGATE_RELOAD,
            profile("native_disabled", "[subtitles]\nsmart_subs=false\n"), clip, "--aid=1", "--slang=en", ui=True)
        run("reload_preserves_embedded_selection_visibility_and_timing", RELOAD,
            profile("reload", "[subtitles]\ndefault_mode='primary'\n"), clip, "--aid=1", ui=True)
        run("reload_preserves_external_selection_and_rate", EXTERNAL_RELOAD,
            profile("external_reload", "[subtitles]\ndefault_mode='primary'\n"), clip, "--aid=1", "--sid=2", ui=True)
        changed_sub=root/"changed.srt"
        shutil.copyfile(dialogue,changed_sub)
        os.environ["NEON_CHANGED_SUB"]=str(changed_sub)
        run("reload_rejects_replaced_external_subtitle", EXTERNAL_CHANGED,
            profile("external_changed", "[subtitles]\ndefault_mode='primary'\n"), clip, "--aid=1", ui=True)
        run("lock_real_input", LOCK, profile("lock", ""), clip, "--aid=1", ui=True)
        episodes = [root / f"Show.S01E{n:02d}.mkv" for n in range(1, 5)]
        movie, movie2 = root / "Movie.mkv", root / "Another Movie.mkv"

        def remux(destination, audio_order, sub_order):
            audio_titles = ["Japanese Original", "English Dub"]
            sub_titles = ["Signs & Songs", "Full Dialogue", "English Dub Captions"]
            args = ["ffmpeg", "-v", "error", "-i", clip, "-map", "0:v"]
            for index, source in enumerate(audio_order):
                args.extend(["-map", f"0:a:{source}", f"-metadata:s:a:{index}",
                             f"title={audio_titles[source]}"])
            for index, source in enumerate(sub_order):
                args.extend(["-map", f"0:s:{source}", f"-metadata:s:s:{index}",
                             f"title={sub_titles[source]}"])
            subprocess.run([*args, "-c", "copy", destination], check=True, timeout=10)

        remux(episodes[0], [0, 1], [0, 1, 2])
        remux(episodes[1], [1, 0], [2, 0, 1])
        remux(episodes[2], [0], [0, 2])
        shutil.copyfile(episodes[1], episodes[3])
        shutil.copyfile(episodes[0], movie)
        shutil.copyfile(episodes[1], movie2)
        continuity_settings = "[audio]\nalang=['ja']\n[subtitles]\ndefault_mode='dual'\n"
        run("semantic_series_continuity", TRACK_CONTINUITY,
            profile("continuity", continuity_settings), movie, *(str(p) for p in episodes))
        run("auto_launch_options_allow_semantic_continuity", TRACK_CONTINUITY,
            profile("continuity_explicit_auto", continuity_settings), movie,
            "--aid=auto", "--sid=auto", "--secondary-sid=auto", *(str(p) for p in episodes))
        run("fixed_launch_track_options_override_continuity", FIXED_LAUNCH_TRACKS,
            profile("continuity_fixed_launch", continuity_settings), episodes[1],
            "--aid=2", "--sid=2", "--secondary-sid=no", str(episodes[0]))
        run("per_file_launch_track_options_do_not_escape", LOCAL_LAUNCH_TRACKS,
            profile("continuity_local_launch", continuity_settings), episodes[1],
            "--aid=auto", "--sid=auto", "--secondary-sid=auto",
            "--{", "--aid=2", "--sid=2", "--secondary-sid=no", str(episodes[0]), "--}")
        accessible_only = root / "accessible-only.mkv"
        accessible_choice = root / "accessible-choice.mkv"
        commentary_media = root / "commentary.mkv"
        remux(accessible_only, [0], [2])
        remux(accessible_choice, [0], [1, 2])
        # Remux removes the dub wording to model generic translated CC/SDH.
        for original, destination, index in ((accessible_only, root / "only-sdh.mkv", 0),
                                              (accessible_choice, root / "choice-sdh.mkv", 1)):
            subprocess.run(["ffmpeg","-v","error","-i",original,"-map","0","-c","copy",
                            f"-metadata:s:s:{index}","title=English SDH", destination],check=True,timeout=10)
        subprocess.run(["ffmpeg","-v","error","-i",clip,"-map","0:v","-map","0:a:0",
                        "-map","0:s:1","-map","0:s:2","-c","copy",
                        "-metadata:s:a:0","title=Cast Commentary","-disposition:a:0","comment",
                        "-metadata:s:s:1","title=Cast Commentary CC","-disposition:s:1","comment",
                        commentary_media],check=True,timeout=10)
        os.environ["NEON_EXPECT_CAPTION"] = "1"
        run("foreign_audio_sole_sdh_is_usable", CAPTION_POLICY,
            profile("only_sdh", "[subtitles]\ndefault_mode='dual'\n"), root / "only-sdh.mkv")
        os.environ["NEON_EXPECT_CAPTION"] = "1"
        run("foreign_audio_prefers_dialogue_by_default", CAPTION_POLICY,
            profile("default_sdh", "[subtitles]\ndefault_mode='dual'\n"), root / "choice-sdh.mkv")
        os.environ["NEON_EXPECT_CAPTION"] = "2"
        run("foreign_audio_explicit_accessibility_preference", CAPTION_POLICY,
            profile("prefer_sdh", "[subtitles]\ndefault_mode='dual'\nprefer_accessibility=true\n"), root / "choice-sdh.mkv")
        run("commentary_audio_uses_matching_commentary_caption", CAPTION_POLICY,
            profile("commentary", "[subtitles]\ndefault_mode='dual'\n"), commentary_media)
        multilingual = [root / f"Multilingual.S01E{n:02d}.mkv" for n in range(1, 5)]
        def multilingual_remux(destination, audio_tracks, subtitle_tracks):
            args = ["ffmpeg", "-v", "error", "-i", clip, "-map", "0:v"]
            for index, (source, lang, title) in enumerate(audio_tracks):
                args.extend(["-map", f"0:a:{source}", f"-metadata:s:a:{index}", f"language={lang}",
                             f"-metadata:s:a:{index}", f"title={title}"])
            for index, (source, lang, title, disposition) in enumerate(subtitle_tracks):
                args.extend(["-map", f"0:s:{source}", f"-metadata:s:s:{index}", f"language={lang}",
                             f"-metadata:s:s:{index}", f"title={title}", f"-disposition:s:{index}", disposition])
            subprocess.run([*args, "-c", "copy", destination], check=True, timeout=10)

        hindi = (0, "hin", "Hindi Dub")
        english = (1, "eng", "English Dub")
        ordinary = (1, "English", "English", "0")
        ambiguous = (1, "und", "English / Hindi", "default")
        sdh = (2, "unknown", "English SDH", "hearing_impaired")
        forced = (0, "eng", "English Forced", "forced")
        multilingual_remux(multilingual[0], [hindi, english], [ordinary, ambiguous, sdh, forced])
        multilingual_remux(multilingual[1], [english, hindi],
                           [(2, "eng", "English SDH", "hearing_impaired"), forced, ordinary])
        multilingual_remux(multilingual[2], [hindi], [forced, ordinary, ambiguous])
        shutil.copyfile(multilingual[1], multilingual[3])
        turkish_dvd = root / "Turkish film.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-i", clip, "-i", pgs,
                        "-map", "0:v", "-map", "0:a:0", "-map", "1:s",
                        "-c:v", "copy", "-c:a", "copy", "-c:s", "dvdsub",
                        "-metadata:s:a:0", "language=tur", "-metadata:s:a:0", "title=Turkish",
                        "-metadata:s:s:0", "language=eng", "-disposition:s:0", "default+forced",
                        turkish_dvd], check=True, timeout=10)
        run("multilingual_episode_continuity_and_unrelated_dvd", MULTILINGUAL_CONTINUITY,
            profile("multilingual", "[audio]\nalang=['hi','en']\n"), turkish_dvd,
            *(str(p) for p in multilingual))
        run("explicit_movie_playlist_scope", PLAYLIST_SCOPE,
            profile("movie_scope", continuity_settings), movie2, str(movie))

        run("native_continuity_without_smart_scoring", NATIVE_CONTINUITY,
            profile("native_no_smart", "[subtitles]\nsmart_subs=false\n"), episodes[1],
            "--slang=en", str(episodes[0]))
        run("native_continuity_with_delegated_slang", NATIVE_CONTINUITY,
            profile("native_delegated", "[subtitles]\nslang=[]\n"), episodes[1],
            "--slang=en", str(episodes[0]))
        search_sub = root / "search-edit.srt"
        search_sub.write_text("1\n00:00:01,000 --> 00:00:02,000\n" + "Earlier context. " * 30 + "Alpha\n")
        os.environ["NEON_EDITED_SEARCH"] = str(search_sub)
        run("search_refreshes_after_same_file_edit", EDITED_SEARCH,
            profile("edit_search", "[subtitles]\nsmart_subs=false\n"), clip,
            f"--sub-file={search_sub}", "--sid=4")

        nav_clip = root / "dialogue navigation.mkv"
        primary, secondary = root / "primary.srt", root / "secondary.srt"
        primary.write_text(
            "1\n00:00:02,000 --> 00:00:03,000\nFirst\n\n"
            "2\n00:00:06,000 --> 00:00:08,000\nSecond\n\n"
            "3\n00:00:11,000 --> 00:00:12,000\nThird\n"
        )
        secondary.write_text(
            "1\n00:00:04,000 --> 00:00:05,000\nUno\n\n"
            "2\n00:00:09,000 --> 00:00:10,000\nDos\n"
        )
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "color=s=160x90:r=25:d=15", "-c:v", "mpeg4", nav_clip],
                       check=True, timeout=20)
        auto_external_media = root / "Automatic.mkv"
        shutil.copyfile(nav_clip, auto_external_media)
        auto_external = auto_external_media.with_suffix(".srt")
        auto_external.write_text("1\n00:00:02,000 --> 00:00:03,000\nOriginal\n")
        os.environ["NEON_AUTO_EXTERNAL_CHANGED"] = "0"
        run("automatic_sidecar_timing_survives_verified_reload", AUTO_EXTERNAL_TIMING,
            profile("auto_sidecar", "[subtitles]\nsmart_subs=false\n"),
            auto_external_media, "--sub-auto=exact", ui=True)
        auto_external.write_text("1\n00:00:02,000 --> 00:00:03,000\nOriginal\n")
        os.environ["NEON_AUTO_EXTERNAL_CHANGED"] = "1"
        run("changed_automatic_sidecar_timing_is_not_restored", AUTO_EXTERNAL_TIMING,
            profile("changed_auto_sidecar", "[subtitles]\nsmart_subs=false\n"),
            auto_external_media, "--sub-auto=exact", ui=True)
        run("dialogue_navigation_and_exact_time", DIALOGUE_NAVIGATION,
            profile("dialogue_navigation", "[subtitles]\nsmart_subs=false\n"),
            nav_clip, f"--sub-file={primary}", f"--sub-file={secondary}",
            "--sid=1", "--secondary-sid=2", "--sub-delay=.5", "--secondary-sub-delay=-.25",
            "--sub-speed=1.1", ui=True)
        embedded_nav = root / "embedded dialogue.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-i", nav_clip, "-i", primary, "-i", secondary,
                        "-map", "0:v", "-map", "1:s", "-map", "2:s", "-c:v", "copy",
                        "-c:s:0", "srt", "-c:s:1", "ass", embedded_nav], check=True, timeout=20)
        run("embedded_dialogue_replay", EMBEDDED_DIALOGUE,
            profile("embedded_dialogue", "[subtitles]\nsmart_subs=false\n"),
            embedded_nav, "--sid=1", "--secondary-sid=2", "--sub-delay=.5",
            "--secondary-sub-delay=-.25", "--sub-speed=1.1", ui=True)
        cfg = profile("history", "")
        run("first_save_portable_cwd", HISTORY, cfg, clip, private=False, cwd=cfg)
        lines = (cfg / "neon-history.jsonl").read_text().splitlines()
        assert len(lines) == 1 and abs(json.loads(lines[0])["time_pos"] - 21) < .1, lines
        run("resume_after_process_exit", RESUME, cfg, clip, private=False, cwd=cfg)
        print("Actual compiled configuration, subtitle transitions, locked input, and local history passed")


if __name__ == "__main__":
    main()
