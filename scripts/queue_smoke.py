"""Exercise playback controls through mpv with duplicate queue entries."""
import os
import shutil
from pathlib import Path
import subprocess
import tempfile

from e2e_smoke import locate_binaries

DRIVER = """
local mp = require "mp"
package.path="ui/neon_ui/?.lua;"..package.path
local pages=require "pages"
local utils=require "mp.utils"
local step, ids, start = 0, {}, mp.get_time()
local loads = 0
local timer
mp.register_event("file-loaded", function() loads=loads+1 end)
local function message(name) mp.commandv("script-message",name) end
local function queue()
    local list=mp.get_property_native("playlist")
    assert(#list==8)
    for i,e in ipairs(list) do
        ids[i]=ids[i] or e.id
        assert(e.id==ids[i])
    end
end
local function check()
    local pos=mp.get_property_number("time-pos")
    local index=mp.get_property_number("playlist-pos")
    if mp.get_time()-start>9 then error("timeout "..step.." index "..tostring(index).." pos "..tostring(pos)) end
    if not pos or mp.get_property_bool("seeking") then return end
    queue()
    if step==0 and loads==1 then
        local raw=mp.get_property_native("user-data/neon/actions")
        if not raw then return end
        local labels=pages.shortcuts(utils.parse_json(raw),mp.get_property_native("input-bindings"))
        local count=0
        for _,label in ipairs(labels) do
            if label:find("Toggle Picture HUD",1,true) then
                assert(label=="Toggle Picture HUD    F8   ·   Ctrl+I overridden by input.conf",label)
                count=count+1
            end
        end
        assert(count==1)
        assert(index==2)
        mp.set_property_number("speed",1.25)
        mp.commandv("seek","18","absolute+exact")
        step=1
    elseif step==1 and math.abs(pos-18)<0.2 then
        message("neon-reload-current")
        step=2
    elseif step==2 and loads==2 and math.abs(pos-18)<0.2 then
        assert(index==2 and mp.get_property_bool("pause") and mp.get_property_number("speed")==1.25)
        message("neon-stop-after")
        step=3
    elseif step==3 and mp.get_property("keep-open")=="always"
        and mp.get_property("loop-file")=="no" then
        mp.commandv("seek","19.5","absolute+exact")
        mp.set_property_bool("pause",false)
        step=4
    elseif step==4 and mp.get_property_bool("eof-reached") and mp.get_property_bool("pause") then
        assert(index==2 and loads==2)
        mp.commandv("seek","17","absolute+exact")
        step=40
    elseif step==40 and math.abs(pos-17)<0.2 then
        assert(mp.get_property("keep-open")=="always" and mp.get_property("loop-file")=="no",
            "Seeking back cancelled the one-shot stop")
        mp.commandv("seek","19.5","absolute+exact")
        mp.set_property_bool("pause",false)
        step=41
    elseif step==41 and mp.get_property_bool("eof-reached") and mp.get_property_bool("pause") then
        assert(index==2 and loads==2, "Seeking back lost the one-shot stop")
        mp.commandv("playlist-next","force")
        step=5
    elseif step==5 and loads==3 then
        assert(index==3 and mp.get_property("loop-playlist")=="inf")
        assert(mp.get_property("loop-file")=="inf" and mp.get_property("keep-open")=="yes")
        local function click(label, id)
            pages.queue_item=id
            for _,row in ipairs(pages.build_page("queue_item",{}).items) do
                if row.label==label then
                    if row.snapshot then
                        pages.confirm_clear(row.snapshot)
                        pages.build_page("clear_upcoming",{}).items[2].action()
                    else row.action() end
                    return
                end
            end
            error("Missing action "..label)
        end
        local function item(i) return mp.get_property_number("playlist/"..(i-1).."/id") end
        pages.queue_item=ids[6]
        local stale
        for _,row in ipairs(pages.build_page("queue_item",{}).items) do
            if row.label=="Remove from playlist" then stale=row.action end
        end
        assert(stale,"missing original remove action")
        pages.queue_item=ids[4]
        local old_clear
        for _,row in ipairs(pages.build_page("queue_item",{}).items) do
            if row.label=="Clear upcoming" then old_clear=row.snapshot end
        end
        assert(old_clear,"missing original clear snapshot")
        -- Writing playlist-current-pos does not change the playing file.
        assert(mp.set_property_number("playlist-current-pos",1))
        assert(mp.get_property_number("playlist-pos")==1 and mp.get_property_number("playlist-playing-pos")==3)
        local page=pages.build_page("playlist",{})
        assert(page.items[4].pill=="NOW" and page.items[2].pill~="NOW","queue cursor is not the playing file")
        pages.queue_item=ids[4]
        for _,row in ipairs(pages.build_page("queue_item",{}).items) do
            assert(row.label~="Remove from playlist" and row.label~="Clear upcoming","playing entry must be protected")
        end
        stale()
        pages.confirm_clear(old_clear)
        pages.build_page("clear_upcoming",{}).items[2].action()
        queue()
        assert(mp.get_property_number("playlist-playing-pos")==3,"stale edit changed playback")
        assert(mp.set_property_number("playlist-current-pos",3))
        click("Play next",ids[8])
        assert(item(5)==ids[8] and item(4)==ids[4])
        pages.undo_queue()
        queue()
        click("Move to end",ids[2])
        assert(item(8)==ids[2])
        pages.undo_queue()
        queue()
        click("Remove from playlist",ids[6])
        assert(item(6)==ids[7] and not item(8))
        pages.undo_queue()
        assert(item(6)~=ids[6] and item(7)==ids[7] and item(8)==ids[8])
        click("Clear upcoming",ids[4])
        assert(not item(5) and item(4)==ids[4])
        pages.undo_queue()
        assert(item(8) and item(4)==ids[4] and mp.get_property_number("playlist-pos")==3)
        local orphan=os.getenv("NEON_TEST_ORPHAN")
        assert(mp.commandv("loadfile",orphan,"append"))
        local orphan_id=item(9)
        click("Remove from playlist",orphan_id)
        assert(not item(9))
        assert(os.rename(orphan,orphan..".moved"))
        pages.undo_queue()
        assert(not item(9), "Undo restored a missing local file")
        assert(os.rename(orphan..".moved",orphan))
        pages.undo_queue()
        assert(item(9) and mp.get_property("playlist/8/filename")==orphan,
            "Undo was lost when the missing file returned")
        timer:kill()
        print("QUEUE_OK")
        mp.commandv("quit","0")
    end
end
timer=mp.add_periodic_timer(0.05,function()
    local ok,err=pcall(check)
    if not ok then timer:kill(); print(err) mp.commandv("quit","1") end
end)
"""

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    (root / "neon.toml").write_text("schema_version=2\n")
    _, plugin = locate_binaries()
    clip = root / "Episode 02.mkv"
    driver = root / "queue.lua"
    driver.write_text(DRIVER)
    (root / "input.conf").write_text("Ctrl+i ignore\nF8 script-message neon-hud-toggle\n")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                    "color=black:s=160x90:r=24:d=20", "-c:v", "ffv1", clip], check=True)
    orphan = root / "Removed episode.mkv"
    shutil.copyfile(clip, orphan)
    result = subprocess.run([
        "mpv", f"--config-dir={root}", "--script=ui/neon_ui", f"--script={plugin}",
        f"--script={driver}", "--vo=null", "--ao=null", "--pause", "--playlist-start=2",
        "--keep-open=yes", "--loop-file=inf", "--loop-playlist=inf", "--term-status-msg=",
        *([clip] * 8)], capture_output=True, text=True, timeout=15,
        env=dict(os.environ, NEON_OFFLINE="1", NEON_PRIVATE="1", NEON_LANGUAGE="en",
                 NEON_TEST_ORPHAN=str(orphan)))
    if result.returncode or "QUEUE_OK" not in result.stdout:
        raise SystemExit(result.stdout + result.stderr)
    print("Queue reload, pause, stop and repeat passed")
