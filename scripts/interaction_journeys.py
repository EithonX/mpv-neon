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

CUSTOM_MODAL = r"""
local function key(name) mp.commandv("keypress",name) end
local function binding(name)
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find(name,1,true) then return true end
    end
    return false
end
local function unchanged()
    return mp.get_property_bool("pause") and mp.get_property_number("playlist-pos")==0
end
mp.add_periodic_timer(.025,function()
    local age=mp.get_time()-start
    if age>6 then fail("custom modal ownership");return end
    local s=state()
    if not s or s.generation==0 or not mp.get_property_number("time-pos") then return end
    if step==1 then
        next_step();key("F9")
    elseif step==2 and age>.25 then
        if mp.get_property_bool("pause") then fail("custom binding did not work outside modal");return end
        mp.set_property_bool("pause",true)
        next_step();key("Shift+F10")
    elseif step==3 and binding("neon-menu-esc") then
        next_step();key("F9");key("Ctrl+k")
    elseif step==4 and age>.3 then
        if not unchanged() or not binding("neon-menu-esc") then fail("custom key escaped menu");return end
        next_step();key("ESC")
    elseif step==5 and not binding("neon-menu-esc") then
        next_step();key("Ctrl+f")
    elseif step==6 and binding("neon-search-esc") then
        next_step();key("F9");key("Ctrl+k");key("q");key("SPACE");key("x")
    elseif step==7 and age>.3 then
        local results=utils.parse_json(mp.get_property_native("user-data/neon/search_results","") or "")
        if not results or results.query~="q x" then return end
        if not unchanged() or not binding("neon-search-esc") then fail("custom key escaped search");return end
        next_step();key("ESC")
    elseif step==8 and not binding("neon-search-esc") then
        next_step();msg("neon-menu-open-standalone","playback")
    elseif step==9 and binding("neon-menu-esc") then
        next_step();key("g");key("o");key("ENTER")
    elseif step==10 and binding("neon-input-guard-PLAY") and mp.get_property_bool("user-data/mpv/console/open") then
        next_step();key("F9")
    elseif step==11 and age>.3 then
        if not unchanged() then fail("custom key escaped native input");return end
        next_step();key("HOME");key("Ctrl+k");key("7");key("ENTER")
    elseif step==12 and not binding("neon-input-guard-PLAY") and age>.3 then
        if not unchanged() or math.abs(mp.get_property_number("time-pos",0)-7)>.2 then
            fail("native input editing or submit failed");return
        end
        next_step();key("F9")
    elseif step==13 and age>.3 then
        if mp.get_property_bool("pause") then fail("custom pause remained blocked");return end
        mp.set_property_bool("pause",true);next_step();key("Ctrl+k")
    elseif step==14 and mp.get_property_number("playlist-pos")==1 then ok()
    end
end)
"""


SHORTCUTS = r"""
package.path="scripts/neon_ui/?.lua;"..package.path
local Pages=require "pages"
local function key(name) mp.commandv("keypress",name) end
local function binding(name)
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find(name,1,true) then return true end
    end
    return false
end
local function accurate()
    local actions=utils.parse_json(mp.get_property_native("user-data/neon/actions") or "")
    if not actions then return false end
    local labels=table.concat(Pages.shortcuts(actions,mp.get_property_native("input-bindings")),"\n")
    for _,expected in ipairs({
        "Lock Controls    Ctrl+Shift+L","Retry Stream    Ctrl+Shift+R","Undo Skip    Ctrl+Z",
        "Primary Click    Left click","Toggle Fullscreen    Double left-click",
        "Toggle Picture HUD    F9   ·   Ctrl+I overridden by input.conf",
        "Skip Segment    Unassigned   ·   Tab overridden by input.conf","Cycle Subtitle Mode    Ctrl+L",
        "Search Subtitles    Ctrl+F","Export A-B Clip    Ctrl+Shift+C",
    }) do
        if not labels:find(expected,1,true) then fail("missing shortcut: "..expected);return false end
    end
    if labels:find("overridden by neon_ui",1,true) then fail("modal guard advertised as user override");return false end
    return true
end
mp.add_periodic_timer(.025,function()
    local age=mp.get_time()-start
    if age>5 then fail("shortcut picker");return end
    local s=state()
    if not s or s.generation==0 or not mp.get_property_number("time-pos") then return end
    if step==1 then
        next_step();msg("neon-menu-open-standalone","tools")
    elseif step==2 and binding("neon-menu-esc") then
        if not accurate() then return end
        next_step();key("k");key("e");key("y");key("b");key("ENTER")
    elseif step==3 and mp.get_property_bool("user-data/mpv/console/open") then
        if not accurate() then return end
        next_step();key("F9");key("Ctrl+u");key("h");key("u");key("d")
    elseif step==4 and age>.1 then
        if s.hud_visible then fail("shortcut picker leaked F9");return end
        if binding("neon-activation-swallow") then fail("completed Enter press still owns native input");return end
        next_step();key("ENTER")
    elseif step==5 and not mp.get_property_bool("user-data/mpv/console/open") then
        next_step();key("F9")
    elseif step==6 and s.hud_visible then
        next_step();key("Ctrl+i")
    elseif step==7 and age>.2 then
        if not mp.get_property_bool("mute") then fail("custom override was not restored");return end
        next_step();msg("neon-menu-open-standalone","tools")
    elseif step==8 and binding("neon-menu-esc") then
        next_step();key("k");key("e");key("y");key("b");mp.commandv("keydown","ENTER")
    elseif step==9 and mp.get_property_bool("user-data/mpv/console/open") then
        next_step()
    elseif step==10 and age>.9 then
        if not mp.get_property_bool("user-data/mpv/console/open") then fail("held Enter submitted newly opened input");return end
        next_step();mp.commandv("keyup","ENTER")
    elseif step==11 and age>.1 then
        if not mp.get_property_bool("user-data/mpv/console/open") then fail("release submitted native input");return end
        next_step();key("Ctrl+u");key("h");key("u");key("d");key("ENTER")
    elseif step==12 and not mp.get_property_bool("user-data/mpv/console/open") then
        next_step();msg("neon-menu-open-standalone","playback")
    elseif step==13 and binding("neon-menu-esc") then
        next_step();key("g");key("o");mp.commandv("keydown","ENTER")
    elseif step==14 and mp.get_property_bool("user-data/mpv/console/open") then
        next_step()
    elseif step==15 and age>.85 then
        if not mp.get_property_bool("user-data/mpv/console/open") then fail("held Enter submitted time input");return end
        next_step();mp.commandv("keyup","ENTER")
    elseif step==16 and age>.1 then
        if not mp.get_property_bool("user-data/mpv/console/open") then fail("release submitted time input");return end
        next_step();key("HOME");key("Ctrl+k");key("1");key("7");mp.commandv("keydown","ENTER")
    elseif step==17 and age>.55 then
        if mp.get_property_bool("user-data/mpv/console/open") then fail("fresh Enter down did not submit time input");return end
        if mp.get_property_number("playlist-pos")~=0 or math.abs(mp.get_property_number("time-pos",0)-17)>.2 then
            fail("held fresh activation leaked transport or incorrect time");return
        end
        next_step();mp.commandv("keyup","ENTER")
    elseif step==18 and age>.15 then
        if mp.get_property_number("playlist-pos")~=0 then fail("fresh release leaked transport");return end
        ok()
    end
end)
"""


MEDIA_KINDS = r"""
package.path="scripts/neon_ui/?.lua;"..package.path
local Pages=require "pages"
local Widgets=require "widgets"
local function row(page,label,s)
    for _,r in ipairs(Pages.build_page(page,s).items) do
        if r.label==label then return r end
    end
end
local function hud(s)
    local old=s.hud_visible
    s.hud_visible=true
    local text=Widgets.render_hud(s,640,360)
    s.hud_visible=old
    return text
end
local function no_motion(s)
    return not s.effective_bpp and not s.drops and not s.picture.workload
        and s.picture.pressure=="" and s.content_kind=="unknown"
end
local function no_picture(s)
    return no_motion(s) and s.picture.media=="none" and s.picture.applied=="inactive"
        and hud(s)=="" and not row("session","Video signal",s)
        and row("video_signal","Status",s).value=="Unavailable"
        and row("tools","Render HUD",s).disabled
end
local function static_picture(s)
    local text=hud(s)
    return no_motion(s) and row("video_signal","Source size",s).value=="240×180"
        and not row("video_signal","Frame budget",s) and not row("video_signal","Output drops",s)
        and not text:find("BPP",1,true) and not text:find("Output drops",1,true) and text:find("240×180",1,true)
end
local function next_file()
    next_step();mp.commandv("playlist-next","force")
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>7 then fail("media-kind transition timeout");return end
    local s=state()
    if not s or not s.picture then return end
    local idx=mp.get_property_number("playlist-pos",-1)
    local pos=mp.get_property_number("time-pos")
    if step==1 and idx==0 and pos and s.generation>0 and s.picture.media=="none" then
        if not no_picture(s) or not row("root","Audio",s) or row("playback","Go to time…",s).disabled
            or row("playback","Speed",s).disabled then fail("audio only claims picture or loses audio controls");return end
        next_step();mp.commandv("seek","5","absolute+exact");mp.commandv("keypress","c")
    elseif step==2 and age>.3 and pos and math.abs(pos-5)<.2 then
        if math.abs(mp.get_property_number("speed")-1.1)>.001 then fail("audio speed unavailable");return end
        mp.set_property_number("speed",1);next_file()
    elseif step==3 and idx==1 and s.picture.media=="artwork" then
        if not mp.get_property_bool("current-tracks/video/albumart") or not static_picture(s)
            or row("playback","Go to time…",s).disabled then fail("artwork fabricated motion diagnostics");return end
        next_file()
    elseif step==4 and idx==2 and s.picture.media=="still" then
        if not static_picture(s) or not row("video","Smooth pans",s).disabled
            or not row("playback","Go to time…",s).disabled or row("video","Rotate 90 deg",s).disabled then
            fail("still picture controls and diagnostics");return
        end
        next_step();row("video","Rotate 90 deg",s).action()
    elseif step==5 and age>.2 and mp.get_property_number("video-rotate")==90 then
        mp.set_property_number("video-rotate",0);next_file()
    elseif step==6 and idx==3 and s.picture.media=="moving" then
        local budget=row("video_signal","Frame budget",s)
        if not budget or budget.value=="–" or not s.effective_bpp or not hud(s):find("Output drops",1,true) then
            fail("moving video lost actual metrics");return
        end
        next_step();mp.set_property("vid","no")
    elseif step==7 and s.picture.media=="none" then
        if not no_picture(s) or mp.get_property_number("aid",0)<=0 then fail("video disable stale picture or audio lost");return end
        next_step();mp.set_property_number("vid",1)
    elseif step==8 and s.picture.media=="moving" and age>.15 then
        if not row("video_signal","Frame budget",s) then fail("video metrics not restored");return end
        next_step();mp.commandv("stop")
    elseif step==9 and mp.get_property_bool("idle-active") and s.picture.media=="none" then
        if not no_picture(s) then fail("idle retained picture diagnostics");return end
        ok()
    end
end)
"""


DUAL_SEARCH = r"""
local function key(name) mp.commandv("keypress",name) end
local function effective_tab()
    local best
    for _,binding in ipairs(mp.get_property_native("input-bindings") or {}) do
        if type(binding.key)=="string" and binding.key:upper()=="TAB"
            and type(binding.priority)=="number" and binding.priority>=0
            and (not best or binding.priority>best.priority) then best=binding end
    end
    return best and best.cmd or ""
end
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
        if not effective_tab():find("neon-search-slot",1,true) then
            fail("primary result published before real TAB ownership"); return
        end
        next_step(); key("TAB")
    elseif step==3 and s.action_id=="playback.skip_accept" then
        fail("search TAB leaked into playback"); return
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
    elseif step==3 and not mp.get_property_bool("idle-active") and mp.get_property_number("time-pos") then
        if mp.get_property("path")~=os.getenv("NEON_OPEN_FIXTURE") then fail("idle picker opened wrong local path");return end
        ok()
    end
end)
"""

POTPLAYER = r"""
package.path="scripts/neon_ui/?.lua;"..package.path
local Pages=require "pages"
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
    if step==1 then
        local actions=utils.parse_json(mp.get_property_native("user-data/neon/actions") or "")
        local labels=actions and table.concat(Pages.shortcuts(actions,mp.get_property_native("input-bindings")),"\n") or ""
        if not labels:find("Toggle Fullscreen    Double right-click",1,true)
            or labels:find("Double left-click overridden",1,true) then fail("PotPlayer misreports fullscreen binding");return end
        next_step(); key("MBTN_RIGHT")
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
        if not mp.get_property_bool("pause") then
            mp.set_property_bool("pause",true)
            mp.set_property_bool("fullscreen",false)
            next_step();key("Shift+F10")
        elseif age>.25 then fail("potplayer instant click") end
    elseif step==13 and menu() then
        next_step()
        mp.commandv("keydown","MBTN_RIGHT")
        mp.add_timeout(.02,function() mp.commandv("keyup","MBTN_RIGHT") end)
    elseif step==14 and not menu() and age>.025 then
        next_step()
        mp.commandv("keydown","MBTN_RIGHT")
        mp.add_timeout(.02,function() mp.commandv("keyup","MBTN_RIGHT") end)
    elseif step==15 and age>.45 then
        if menu() or mp.get_property_bool("fullscreen") then fail("modal dismissal became fullscreen");return end
        next_step();key("MBTN_RIGHT_DBL")
    elseif step==16 and age>.15 then
        if not mp.get_property_bool("fullscreen") or menu() then fail("ordinary fullscreen double did not recover");return end
        next_step();ok()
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

PASSTHROUGH_SPEED = r"""
local held_speed,held_base
local held_steps,late_steps,released=0,0,false
mp.register_script_message("neon-speed-step",function(delta)
    if not held_base then return end
    if tonumber(delta)~=0.1 then fail("unexpected held speed step");return end
    if released then late_steps=late_steps+1 else held_steps=held_steps+1 end
end)
mp.register_script_message("neon-test-speed-release-barrier",function() released=true end)
local function key(name) mp.commandv("keypress",name) end
local function speed(value) return math.abs(mp.get_property_number("speed",0)-value)<.001 end
local function bitstream() return (mp.get_property("audio-out-params/format","") or ""):match("^spdif")~=nil end
local function menu_open()
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find("neon-menu-esc",1,true) then return true end
    end
    return false
end
mp.add_periodic_timer(.05,function()
    local age=mp.get_time()-start
    if age>7 then fail("speed bitstream transition at "..step); return end
    local s=state()
    if not s or s.generation==0 then return end
    if step==1 and bitstream() and s.audio_path=="passthrough" then
        next_step();key("c")
    elseif step==2 and age>.25 then
        if not speed(1) or not bitstream() then fail("speed increase changed bitstream playback");return end
        next_step();key("x")
    elseif step==3 and age>.25 then
        if not speed(1) or not bitstream() then fail("speed decrease changed bitstream playback");return end
        next_step();key("z")
    elseif step==4 and age>.25 then
        if not speed(1) or not bitstream() then fail("remembered speed changed bitstream playback");return end
        next_step();msg("neon-menu-open-standalone","speed")
    elseif step==5 and menu_open() then
        next_step();key("HOME");key("ENTER")
    elseif step==6 and age>.25 then
        if not speed(1) or not bitstream() then fail("speed menu changed bitstream playback");return end
        if menu_open() then key("ESC");start=mp.get_time();return end
        next_step();mp.set_property_bool("pause",false);key("c")
    elseif step==7 and age>.35 then
        if not speed(1) or not bitstream() or mp.get_property_bool("pause") then fail("playing speed change bypassed bitstream guard");return end
        mp.set_property_bool("pause",true)
        -- Explicit native mpv changes remain possible, and neutral reset remains reachable.
        mp.set_property_number("speed",1.25);next_step()
    elseif step==8 and age>.25 then
        if not speed(1.25) then fail("explicit mpv speed override was intercepted");return end
        next_step();key("BS")
    elseif step==9 and age>.25 then
        if not speed(1) then fail("neutral speed reset blocked on bitstream");return end
        next_step();mp.set_property_number("aid",1)
    elseif step==10 and not bitstream() and s.audio_path=="pcm" then
        next_step();key("c")
    elseif step==11 and age>.25 then
        if not speed(1.1) then fail("PCM speed increase did not recover");return end
        next_step();key("z")
    elseif step==12 and age>.25 then
        if not speed(1) then fail("remembered PCM reset failed");return end
        next_step();key("z")
    elseif step==13 and age>.25 then
        if not speed(1.1) then fail("remembered PCM speed restore failed");return end
        held_base=mp.get_property_number("speed",0)
        next_step();mp.commandv("keydown","c")
    elseif step==14 and age>.8 then
        mp.commandv("keyup","c")
        -- The probe receives the same dispatched commands as the native
        -- plugin. A self-message after keyup marks their ordered delivery
        -- boundary; native property application may still be queued.
        mp.commandv("script-message-to",mp.get_script_name(),"neon-test-speed-release-barrier")
        next_step()
    elseif step==15 then
        if late_steps>0 then fail("PCM repeat dispatched after key release");return end
        if not released then
            if age>.65 then fail("PCM key release barrier not delivered") end
            return
        end
        local expected=math.min(100,held_base+held_steps*0.1)
        local current=mp.get_property_number("speed",0)
        if expected<=1.35 then fail("PCM held speed key lost repeat behavior");return end
        if current<held_base-.001 or current>expected+.001 then
            fail("PCM speed exceeded dispatched steps");return
        end
        if speed(expected) and age>.12 then held_speed=expected;next_step()
        elseif age>.65 then fail("PCM dispatched speed steps did not settle") end
    elseif step==16 then
        if late_steps>0 or not speed(held_speed) then fail("PCM speed continued after key release");return end
        if age>.4 then ok() end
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


SLOW_PRELOAD = r"""
package.path="scripts/neon_ui/?.lua;"..package.path
local Pages=require "pages"
local first=os.getenv("NEON_OPEN_FIXTURE")
local second=mp.get_property_native("playlist/1/filename")
local function prop(name) return mp.get_property_native(name) end
local function catalog()
    return utils.parse_json(prop("user-data/neon/catalog") or "") or {}
end
local function menu()
    for _,binding in ipairs(prop("input-bindings") or {}) do
        if binding.priority>=0 and binding.cmd and binding.cmd:find("neon-menu-esc",1,true) then return true end
    end
    return false
end
local function row(page,label)
    for _,item in ipairs(Pages.build_page(page,state()).items) do
        if item.label==label then return item end
    end
end
local function check(value,reason)
    if not value then error(reason) end
end
local function sleep(seconds)
    local until_time=mp.get_time()+seconds
    repeat coroutine.yield() until mp.get_time()>=until_time
end
local function await(predicate,reason)
    local until_time=mp.get_time()+4
    repeat
        if predicate() then return end
        coroutine.yield()
    until mp.get_time()>=until_time
    error(reason)
end
local function keys(...)
    for _,key in ipairs({...}) do
        mp.commandv("keypress",key)
        sleep(.04)
    end
end
local function open_page(...)
    keys("Shift+F10")
    await(menu,"root menu did not open")
    keys(...)
    keys("ENTER")
    check(menu(),"submenu did not open")
end
local function close_page()
    keys("ESC")
    check(menu(),"submenu Back did not return to root")
    keys("ESC")
    await(function() return not menu() end,"root menu did not close")
end
local function disabled(page,label)
    local item=row(page,label)
    check(item and item.disabled==true,page..": actionable while loading: "..label)
end
local function ready(path)
    local live=state()
    return live and live.generation>0 and catalog().generation==live.generation
        and prop("path")==path and type(prop("time-pos"))=="number" and not prop("seeking")
end
local hold,hold_timer,arm
local function release()
    if hold_timer then hold_timer:kill();hold_timer=nil end
    if hold then local hook=hold;hold=nil;hook:cont() end
end
mp.add_hook("on_preloaded",100,function(hook)
    if arm and prop("path")==second then
        arm=false;hold=hook;hook:defer()
        hold_timer=mp.add_timeout(7,function()
            release();fail("delayed preload exceeded deadline")
        end)
    end
end)
local defaults={}
mp.register_script_message("neon-track-defaults",function(generation)
    defaults[#defaults+1]=generation
end)
local function run()
    await(function() return ready(first) end,"first media not ready")
    check(state().sub_mode=="off" and not prop("sub-visibility"),"configured Off did not apply")
    msg("neon-set-sub-mode","primary")
    await(function() return state().sub_mode=="primary" and prop("sub-visibility") end,"primary setup failed")
    local first_generation=state().generation
    next_step();arm=true;mp.commandv("loadfile",second,"replace")
    await(function() return hold~=nil end,"native preload was not held")
    check(not prop("idle-active") and type(prop("time-pos"))~="number"
        and catalog().generation~=state().generation,"fixture is not waiting for current media")
    open_page("a","u","d")
    disabled("audio","Track continuity")
    disabled("track_continuity","Unavailable")
    close_page()
    open_page("s","u","b")
    disabled("subtitles","Track continuity")
    close_page()
    open_page("p","l","a","y","b")
    for _,label in ipairs({"Go to time…","A-B loop","Loop file","Reload current"}) do
        disabled("playback",label)
    end
    close_page()
    check(#defaults==0 and hold~=nil,"loading menu dispatched defaults or preload ended early")
    release()
    next_step()
    await(function() return ready(second) and state().generation~=first_generation end,"replacement did not load")
    local current=state().generation
    local continuity=row("subtitles","Track continuity")
    check(continuity and not continuity.disabled,"loaded continuity unavailable")
    open_page("s","u","b")
    keys("t","r","a","c","k","ENTER","END","ENTER")
    await(function()
        return #defaults==1 and state().sub_mode=="off" and not prop("sub-visibility")
    end,"loaded keyboard Use defaults did not apply")
    check(defaults[1]==tostring(current),"defaults addressed stale generation")
    await(function() return not menu() end,"defaults menu did not close")
    next_step()
    open_page("p","l","a","y","b")
    keys("g","o","ENTER")
    await(function() return prop("user-data/mpv/console/open")==true end,"loaded Go to time unavailable")
    keys("Ctrl+u","5","ENTER")
    await(function()
        return not prop("user-data/mpv/console/open") and not prop("seeking")
            and math.abs((prop("time-pos") or -100)-5)<.2
    end,"loaded Go to time did not seek")
    check(state().generation==current and prop("path")==second and prop("pause"),"time entry leaked transport")
    next_step();mp.commandv("stop")
    await(function() return prop("idle-active")==true end,"idle did not converge")
    check(not row("root","Audio") and not row("root","Subtitles"),"idle exposes media track menus")
    disabled("track_continuity","Unavailable")
    for _,label in ipairs({"Go to time…","A-B loop","Loop file","Reload current"}) do
        disabled("playback",label)
    end
    keys("Shift+F10")
    await(menu,"idle root menu unavailable")
    keys("ESC")
    await(function() return not menu() end,"idle root did not close")
    ok()
end
local journey=coroutine.create(run)
mp.add_periodic_timer(.025,function()
    if finished or coroutine.status(journey)=="dead" then return end
    local good,reason=coroutine.resume(journey)
    if not good then release();fail(reason) end
end)
"""


TRANSITION_OWNERSHIP = r"""
local generation, count = 0, 0
local expected_deband, expected_visibility
local second = mp.get_property_native("playlist/1/filename")
local first = os.getenv("NEON_OPEN_FIXTURE")
local function load(path, options)
    return mp.commandv("loadfile", path, "replace", "-1", options or "")
end
local function loaded(path, s)
    return s and s.generation and s.generation>generation
        and s.picture and s.picture.media=="moving"
        and mp.get_property("path")==path and not mp.get_property_bool("seeking",true)
end
local timer
timer=mp.add_periodic_timer(.015,function()
    if finished then timer:kill();return end
    if mp.get_time()-start>5 then fail("transition ownership timeout");return end
    local s=state()
    if step==1 and loaded(first,s) then
        generation=s.generation
        if mp.get_property_bool("deband") or mp.get_property_bool("sub-visibility") then
            fail("A initial deband or subtitle visibility"); return
        end
        next_step();msg("neon-deband-toggle")
    elseif step==2 and mp.get_property_bool("deband") then
        expected_deband=count%2==0
        expected_visibility=count%2~=0
        local options="deband="..(expected_deband and "yes" or "no")
            ..",sub-visibility="..(expected_visibility and "yes" or "no")..",scale=bilinear"
        next_step()
        if not load(second,options) then fail("explicit B load");return end
    elseif step==3 and loaded(second,s) and mp.get_time()-start>.12 then
        generation=s.generation
        if not mp.get_property_bool("option-info/deband/set-locally")
            or mp.get_property_bool("deband")~=expected_deband
            or mp.get_property_bool("sub-visibility")~=expected_visibility
            or mp.get_property("scale")~="bilinear" then
            fail("old file restoration changed new file-local options");return
        end
        count=count+1
        if count==20 then
            next_step();mp.commandv("stop")
        else
            step=1;start=mp.get_time()
            if not load(first) then fail("A reopen");return end
        end
    elseif step==4 and mp.get_property_bool("idle-active") and mp.get_time()-start>.2 then
        if mp.get_property_bool("deband") then fail("idle deband leaked");return end
        generation=s.generation
        next_step();load(first)
    elseif step==5 and loaded(first,s) then
        generation=s.generation
        next_step();msg("neon-deband-toggle")
    elseif step==6 and mp.get_property_bool("deband") then
        if not mp.set_property_bool("file-local-options/deband",true) then
            fail("mid-file local override fixture");return
        end
        next_step(); load(first..".missing")
    elseif step==7 and mp.get_property_bool("idle-active") and mp.get_time()-start>.2 then
        if mp.get_property_bool("deband") then fail("failed load retained deband");return end
        next_step();load(first)
    elseif step==8 and loaded(first,s) then
        if mp.get_property_bool("deband") then fail("reopen retained deband");return end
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

        def run(name, script, *paths, private=False, extra_args=(), open_fixture=None):
            driver = root / f"{name}.lua"
            driver.write_text(COMMON + script)
            result = subprocess.run([
                "mpv", f"--config-dir={cfg}", f"--script={plugin}", f"--script={driver}",
                "--vo=null", "--ao=null", "--hwdec=no", "--pause", "--sub-auto=no", "--idle=yes",
                "--input-doubleclick-time=300", "--term-status-msg=", "--ytdl=no", *extra_args, *map(str, paths)
            ], cwd=cfg, capture_output=True, text=True, timeout=20,
                env=dict(os.environ, NEON_OFFLINE="1", NEON_PRIVATE=str(int(private)),
                         NEON_OPEN_FIXTURE=str(open_fixture or fixture), NEON_LANGUAGE="en",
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
        if os.name == "posix":
            trailing = fixture.with_name(fixture.name + " ")
            try:
                with fixture.open("rb") as original_media, trailing.open("xb") as trailing_media:
                    shutil.copyfileobj(original_media, trailing_media)
            except FileExistsError:
                pass  # Filesystem does not distinguish a trailing space from the existing sibling.
            else:
                assert not trailing.samefile(fixture)
                run("idle_exact_trailing_space_path", IDLE, private=True, open_fixture=trailing)
        audio_only, cover, art = root / "Audio.mp3", root / "Cover.png", root / "Album.mp3"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=220:duration=15",
                        "-c:a", "libmp3lame", audio_only], check=True, timeout=15)
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=blue:s=240x180",
                        "-frames:v", "1", "-threads", "1", cover], check=True, timeout=15)
        subprocess.run(["ffmpeg", "-v", "error", "-i", audio_only, "-i", cover, "-map", "0:a", "-map", "1:v",
                        "-c:a", "copy", "-c:v", "png", "-disposition:v", "attached_pic", art],
                       check=True, timeout=15)
        run("media_kind_diagnostics", MEDIA_KINDS, audio_only, art, cover, fixture, private=True,
            extra_args=("--force-window=yes","--cover-art-auto=no"))
        second = root / "Second episode.mkv"
        shutil.copy2(fixture, second)
        run("modal_transport_and_contested_click", FOCUS, fixture, second, private=True)
        (cfg / "user-input.conf").write_text("F9 cycle pause\nCtrl+k playlist-next\n", encoding="utf8")
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
        run("custom_bindings_modal_ownership", CUSTOM_MODAL, fixture, second, private=True)
        (cfg / "user-input.conf").write_text("F9 script-message neon-hud-toggle\nCtrl+i cycle mute\nTab ignore\n", encoding="utf8")
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
        run("effective_shortcut_picker", SHORTCUTS, fixture, second, private=True)
        (cfg / "user-input.conf").unlink()
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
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
        run("speed_controls_preserve_bitstream",PASSTHROUGH_SPEED,bitstream,private=True,
            extra_args=("--audio-spdif=ac3","--aid=2","--input-ar-delay=200","--input-ar-rate=40"))
        text += "[input]\npreset='potplayer'\n"
        (cfg / "target-settings.toml").write_text(text)
        (cfg / "neon.toml").write_text(text)
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
        run("potplayer_mouse_and_keyboard", POTPLAYER, fixture, private=True)
        transition_text = text + "[video]\ndeband_mode='off'\n[subtitles]\ndefault_mode='off'\n"
        (cfg / "target-settings.toml").write_text(transition_text)
        (cfg / "neon.toml").write_text(transition_text)
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
        run("file_local_options_survive_rapid_replacement", TRANSITION_OWNERSHIP, fixture, second, private=True)
        run("slow_preload_menu_readiness", SLOW_PRELOAD, fixture, second, private=True)


if __name__ == "__main__":
    main()
