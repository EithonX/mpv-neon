"""Exercise the Neon picker, track selection and folder queue in mpv."""
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from e2e_smoke import BAD_OUTPUT_MARKERS, ROOT, locate_binaries

DRIVER = r"""
local mp = require "mp"
local utils = require "mp.utils"
package.path = os.getenv("NEON_TEST_UI") .. "/?.lua;" .. package.path
local input = require "mp.input"
local pages = require "pages"
local finished=false
local watchdog=mp.add_timeout(15,function()
    finished=true
    print("DISCOVERY_WATCHDOG",mp.get_property_native("user-data/neon/finder","?"))
    mp.commandv("quit","1")
end)
local function finish(marker)
    finished=true
    watchdog:kill()
    print(marker)
    mp.commandv("quit")
end
local extending,first_generation=false,nil
local function read(k)
    local value=utils.parse_json(mp.get_property_native("user-data/neon/"..k) or "{}")
    return type(value)=="table" and value or {}
end
local function row(page, label)
    for _, item in ipairs(pages.build_page(page,read("state")).items) do
        if item.label == label then return item end
    end
    error("Missing row " .. label)
end
local wait_id=0
local function wait_for(fn)
    wait_id=wait_id+1
    local id,count=wait_id,0
    local function poll()
        if finished then return end
        local ok,done=pcall(fn)
        if ok and done then return end
        count=count+1
        if not ok or count>=100 then
            finished=true
            print("DISCOVERY_FAILURE",id,done,mp.get_property_native("user-data/neon/finder","?"),
                mp.get_property_native("user-data/neon/state","?"))
            watchdog:kill()
            mp.commandv("quit","1")
            return
        end
        mp.add_timeout(.04,poll)
    end
    poll()
end
mp.register_event("file-loaded", function()
    wait_for(function()
        local data = read("catalog")
        if not data.generation or data.generation ~= read("state").generation then return end
        if extending then
            if data.generation==first_generation or mp.get_property_number("playlist-playing-pos")~=2 then return end
            local old=read("finder").request
            row("playlist","More episodes").action()
            wait_for(function()
                local result=read("finder")
                if result.generation~=data.generation or result.request==old or not result.items then return end
                assert(#result.items==1 and result.items[1]:find("Append E12",1,true),utils.format_json(result))
                assert(mp.commandv("loadfile",os.getenv("NEON_OTHER_EPISODE"),"append"))
                mp.commandv("script-message","neon-find",tostring(data.generation),"pick",
                    tostring(result.request),"1",result.ui_ticket or "")
                wait_for(function()
                    local outcome=read("finder")
                    if outcome.request~=result.request or not outcome.outcome then return end
                    assert(outcome.outcome.status=="failed" and outcome.outcome.error:find("Playlist changed",1,true))
                    assert(mp.get_property_number("playlist-count")==4)
                    assert(mp.commandv("playlist-remove","3"))
                    row("playlist","More episodes").action()
                    wait_for(function()
                        local fresh=read("finder")
                        if fresh.request==result.request or not fresh.items then return end
                        assert(fresh.generation==data.generation and #fresh.items==1 and fresh.items[1]:find("Append E12",1,true))
                        mp.commandv("script-message","neon-find",tostring(data.generation),"pick",
                            tostring(fresh.request),"1",fresh.ui_ticket or "")
                        wait_for(function()
                            local done=read("finder")
                            if done.request~=fresh.request or not done.outcome then return end
                            assert(done.outcome.status=="queued" and done.outcome.count==1,utils.format_json(done))
                            local list=mp.get_property_native("playlist")
                            assert(#list==4 and list[4].filename:find("E12",1,true),utils.format_json(list))
                            assert(mp.get_property_number("playlist-playing-pos")==2)
                            finish("DISCOVERY_OK")
                            return true
                        end)
                        return true
                    end)
                    return true
                end)
                return true
            end)
            return true
        end
        first_generation=data.generation
        local public = os.getenv("NEON_TEST_PUBLIC")
        if public=="1" or public=="2" then
            local keyed = public=="2"
            assert(data.episodes and data.online and data.stremio and data.gest and not data.keyed and data.subdl==keyed)
            local selection = {mp.get_property_number("sid",0),mp.get_property_number("secondary-sid",0)}
            local opened = false
            input.select = function(args)
                assert(#args.items == (keyed and 3 or 2) and args.items[1]:find("Stremio") and args.items[2]:find("Gestdown"))
                if keyed then assert(args.items[3]:find("SubDL")) end
                args.submit(keyed and 3 or 2)
            end
            input.get = function(args)
                assert(args.default_text == "Violet Evergarden S01E08 | en", args.default_text)
                opened=true
                args.submit("Violet Evergarden S01E08E09 | en")
            end
            row("sub_secondary","Find subtitles").action()
            assert(opened)
            wait_for(function()
                local result=read("finder")
                if not result or not result.outcome then return end
                assert(result.slot=="secondary-sid" and result.outcome.status=="failed"
                    and result.outcome.error=="Ambiguous episode · Enter one title and episode",utils.format_json(result))
                assert(pages.finder_update(result),"native error did not bind to active UI request")
                assert(row("sub_secondary",result.outcome.error).disabled)
                assert(mp.get_property_number("sid",0)==selection[1] and mp.get_property_number("secondary-sid",0)==selection[2])
                finish("PUBLIC_OK")
                return true
            end)
            return true
        end
        assert(data.episodes and not data.online)
        assert(data.tracks["1"].role == "Signs / songs", data.tracks["1"].role)
        mp.commandv("script-message","neon-select-sub","sid","1",tostring(data.generation))
        input.get = function(args) args.submit('"' .. os.getenv("CAPTIONS") .. '"') end
        row("sub_secondary","Load subtitle file").action()
        wait_for(function()
            if mp.get_property_number("secondary-sid") ~= 2 then return end
            assert(mp.get_property_number("sid")==1)
            row("sub_secondary","Delay +25 ms").action()
            assert(math.abs(mp.get_property_number("secondary-sub-delay")-0.025)<0.00001)
            assert(mp.get_property_number("sub-delay")==0)
            row("sub_secondary","Undo timing").action()
            assert(mp.get_property_number("secondary-sub-delay")==0)
            mp.commandv("script-message","neon-select-sub","secondary-sid","0",tostring(data.generation))
            wait_for(function()
                if mp.get_property_number("secondary-sid") then return end
                row("sub_secondary","Load subtitle file").action()
                wait_for(function()
                    local sid=mp.get_property_number("secondary-sid")
                    if not sid then return end
                    assert(sid==2, "Duplicate subtitle track was loaded: "..sid)
                    local list=mp.get_property_native("track-list")
                    local external=0
                    for _,track in ipairs(list) do
                        if track.type=="sub" and track.external then external=external+1 end
                    end
                    assert(external==1, "Duplicate subtitle remained in inventory")
                    local request=read("finder").request
                    row("sub_primary","Load subtitle file").action()
                    wait_for(function()
                        local result=read("finder")
                        if result.request == request or not result.outcome then return end
                        assert(result.outcome.status=="failed" and result.outcome.error=="Already selected in the other slot",
                            utils.format_json(result))
                        assert(mp.get_property_number("sid")==1 and mp.get_property_number("secondary-sid")==2)
                        local external=0
                        for _,track in ipairs(mp.get_property_native("track-list")) do
                            if track.type=="sub" and track.external then external=external+1 end
                        end
                        assert(external==1)
                        row("playlist","More episodes").action()
                        return true
                    end)
                    wait_for(function()
                        local result=read("finder")
                        if not result.items or not result.episodes or result.generation~=data.generation then return end
                        assert(result.episodes and #result.items==4 and result.items[1]=="Queue next 2 episodes",
                            utils.format_json(result))
                        local missing=os.getenv("NEXT_EPISODE")
                        assert(os.rename(missing,missing..".moved"))
                        mp.commandv("script-message","neon-find",tostring(data.generation),"pick",
                            tostring(result.request),"1",result.ui_ticket or "")
                        wait_for(function()
                            local latest=read("finder")
                            if latest.request~=result.request then return end
                            local outcome=latest.outcome
                            local count=mp.get_property_number("playlist-count")
                            if count==1 and not outcome then return end
                            assert(count==1, "Missing episode appended to playlist")
                            assert(outcome and outcome.status=="failed",utils.format_json(outcome))
                            assert(os.rename(missing..".moved",missing))
                            row("playlist","More episodes").action()
                            wait_for(function()
                                local fresh=read("finder")
                                if fresh.request==result.request or not fresh.items then return end
                                local result=fresh
                                assert(result.episodes and #result.items==4 and result.generation==data.generation)
                                for _,gen in ipairs({data.generation+1,data.generation,data.generation}) do
                                    mp.commandv("script-message","neon-find",tostring(gen),"pick",tostring(result.request),"1",result.ui_ticket or "")
                                end
                                wait_for(function()
                                    local list=mp.get_property_native("playlist")
                                    if #list<3 then return end
                                    assert(#list==3 and list[2].filename:find("E09") and list[3].filename:find("E10"))
                                    extending=true
                                    assert(mp.commandv("playlist-play-index","2"))
                                    return true
                                end)
                                return true
                            end)
                            return true
                        end)
                        return true
                    end)
                    return true
                end)
                return true
            end)
            return true
        end)
        return true
    end)
end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        driver = root / "driver.lua"
        driver.write_text(DRIVER, encoding="utf-8")
        (root / "neon.toml").write_text("schema_version=1\n", encoding="utf-8")
        captions = root / "English CC.srt"
        captions.write_text("1\n00:00:00,000 --> 00:00:02,000\nExample\n", encoding="utf-8")
        clip = root / "Violet Evergarden S01E08.mkv"
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=size=160x90:duration=3",
            "-i", captions, "-c:v", "mpeg4", "-c:s", "srt", "-metadata:s:s:0",
            "title=Signs & Songs", "-metadata:s:s:0", "language=eng", clip,
        ], check=True, timeout=15)
        for ep in ("S01E09", "S01E10", "S01E12", "S02E11"):
            shutil.copyfile(clip, root / f"Violet Evergarden {ep}.mkv")
        shutil.copyfile(clip, root / "Other S01E11.mkv")
        for public in (1, 2, 0):
            env = dict(os.environ, NEON_PRIVATE=str(int(not public)), NEON_TEST_PUBLIC=str(public),
                       NEON_TEST_UI=str(ROOT / "ui/neon_ui"), CAPTIONS=str(captions),
                       NEXT_EPISODE=str(root / "Violet Evergarden S01E10.mkv"), NEON_OTHER_EPISODE=str(root/"Other S01E11.mkv"),
                       NEON_OPENSUBTITLES_KEY="" if public else "disabled", NEON_SUBDL_KEY="fixture-only" if public != 1 else "", NEON_OFFLINE="0",
                       NEON_ONLINE_SUBS="1", NEON_GESTDOWN="1", NEON_STREMIO_SUBS="1")
            try:
                result = subprocess.run([
                    "mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={driver}",
                    "--vo=null", "--ao=null", "--pause", "--sub-auto=no", "--term-status-msg=", clip,
                ], env=env, text=True, capture_output=True, timeout=22)
            except subprocess.TimeoutExpired as error:
                output = b"".join(part.encode() if isinstance(part,str) else part or b"" for part in (error.stdout,error.stderr))
                raise RuntimeError(f"Discovery mode {public} timed out:\n{output.decode(errors='replace')[-8000:]}") from error
            out = result.stdout + result.stderr
            marker = "PUBLIC_OK" if public else "DISCOVERY_OK"
            if result.returncode or marker not in out or any(m in out for m in BAD_OUTPUT_MARKERS):
                raise RuntimeError(f"Discovery mode {public} failed:\n{out[-8000:]}")
        print("Discovery OK")


if __name__ == "__main__":
    main()
