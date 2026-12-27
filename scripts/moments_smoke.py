"""Drive saved moments through the shipped pages and plugin in real mpv."""
import json
import os
import subprocess
import tempfile
from pathlib import Path

from e2e_smoke import BAD_OUTPUT_MARKERS, ROOT, locate_binaries

DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
package.path=os.getenv("NEON_TEST_UI").."/?.lua;"..package.path
local pages=require "pages"
local input=require "mp.input"
local mode=os.getenv("TEST_MOMENTS")
local function read(name)
    return utils.parse_json(mp.get_property_native("user-data/neon/"..name,"") or "") or {}
end
local function wait_for(fn,label)
    for _=1,150 do
        local value=fn()
        if value then return value end
        coroutine.yield()
    end
    error(label..": "..utils.format_json(read("moments")))
end
local function snapshot(status)
    return wait_for(function()
        local data,state=read("moments"),read("state")
        if data.status==status and data.generation==state.generation and data.generation>0 then
            return data
        end
    end,"Expected "..status)
end
local function row(page,label)
    for _,item in ipairs(pages.build_page(page,read("state")).items) do
        if item.label==label then return item end
    end
    error("Missing "..label.." in "..page..": "..utils.format_json(read("moments"))..
    " duration="..tostring(mp.get_property_number("duration"))..
    " editions="..utils.format_json(mp.get_property_native("edition-list"))..
    " current="..tostring(mp.get_property_number("current-edition")))
end
local function seek(time)
    assert(mp.commandv("seek",tostring(time),"absolute+exact"))
    wait_for(function() return math.abs(mp.get_property_number("time-pos",-1)-time)<0.09 end,"seek")
end
local function count(n)
    return wait_for(function()
        local data=read("moments")
        if data.status=="ready" and #data.items==n then return data end
    end,"moment count "..n)
end
local function settle()
    for _=1,8 do coroutine.yield() end
end
local function run()
    if mode=="private" then
        local data=snapshot("private")
        assert(#data.items==0)
        assert(row("moments","Private session").disabled)
        mp.commandv("script-message","neon-moment",tostring(data.generation),"add","not-a-revision")
        settle()
        assert(read("moments").status=="private")
        return
    elseif mode=="corrupt" then
        local data=snapshot("unavailable")
        assert(data.error=="Invalid saved moments")
        assert(row("moments","Invalid saved moments").disabled)
        return
    end
    local initial=snapshot("ready")
    assert(row("root","Saved moments").submenu=="moments")
    if mode=="create" then
        assert(#initial.items==0)
        seek(2.4)
        row("moments","Save current moment").action()
        local first=count(1)
        local item=first.items[1]
        local page="moment:"..item.id
        assert(math.abs(item.time_ms-2400)<100 and item.label=="")
        input.get=function(args)
            assert(args.prompt=="Rename moment")
            args.submit("Opening scene")
        end
        row(page,"Rename moment").action()
        local renamed=wait_for(function()
            local data=read("moments")
            if data.items[1].label=="Opening scene" then return data end
        end,"rename")
        seek(5.2)
        row(page,"Jump to moment").action()
        wait_for(function() return math.abs(mp.get_property_number("time-pos",-1)-2.4)<0.09 end,"jump")
        seek(5.2)
        mp.commandv("script-message","neon-moment",tostring(initial.generation),"add",initial.revision)
        settle()
        assert(read("moments").revision==renamed.revision and #read("moments").items==1)
        row("moments","Save current moment").action()
        local second=count(2)
        assert(second.items[1].id==item.id and second.items[2].time_ms>5000)
        return
    elseif mode=="read" then
        assert(#initial.items==2 and initial.items[1].label=="Opening scene")
        local first=initial.items[1]
        local page="moment:"..first.id
        local confirm=row(page,"Delete moment").submenu
        assert(confirm=="moment-delete:"..first.id)
        local cancel=row(confirm,"Cancel")
        assert(cancel.back==true and cancel.action==nil and cancel.submenu==nil)
        settle()
        local unchanged=read("moments")
        assert(unchanged.revision==initial.revision and #unchanged.items==2)
        mp.commandv("script-message","neon-moment",tostring(initial.generation),"delete",initial.revision,first.id)
        settle()
        assert(#read("moments").items==2)
        row(confirm,"Delete moment").action()
        local remaining=count(1)
        assert(remaining.items[1].id==initial.items[2].id)
        return
    elseif mode=="replacement" then
        assert(#initial.items==0)
        return
    elseif mode=="edition" then
        assert(mp.get_property_number("current-edition")==0)
        seek(1.0)
        row("moments","Save current moment").action()
        local first=count(1)
        local id=first.items[1].id
        pages.build_page("editions",read("state")).items[2].action()
        local second=wait_for(function()
            local data=read("moments")
            if data.generation>first.generation and data.status=="ready" and data.edition==1 then return data end
        end,"second edition")
        assert(#second.items==0)
        mp.commandv("script-message","neon-moment",tostring(first.generation),"jump",first.revision,id)
        settle()
        assert(#read("moments").items==0)
        pages.build_page("editions",read("state")).items[1].action()
        local again=wait_for(function()
            local data=read("moments")
            if data.generation>second.generation and data.status=="ready" and data.edition==0 then return data end
        end,"first edition")
        assert(#again.items==1 and again.items[1].id==id)
        return
    end
    error("Unknown test mode")
end
local task=coroutine.create(run)
local function step()
    local ok,error_text=coroutine.resume(task)
    if not ok then
        print("MOMENTS_FAILED",error_text,debug.traceback(task))
        mp.commandv("quit","1")
    elseif coroutine.status(task)=="dead" then
        print("MOMENTS_OK",mode)
        mp.commandv("quit")
    else
        mp.add_timeout(0.04,step)
    end
end
step()
"""


def exercise(root, plugin, clip, mode, private=False):
    driver = root / "moments.lua"
    driver.write_text(DRIVER, encoding="utf8")
    result = subprocess.run([
        "mpv", f"--config-dir={root}", f"--script={driver}", f"--script={plugin}",
        "--vo=null", "--ao=null", "--pause", "--sub-auto=no", "--term-status-msg=", clip,
    ], env=dict(os.environ, NEON_TEST_UI=str(ROOT / "ui/neon_ui"), TEST_MOMENTS=mode,
                NEON_PRIVATE=str(int(private)), NEON_OFFLINE="1"),
        capture_output=True, text=True, timeout=22)
    output = result.stdout + result.stderr
    if result.returncode or "MOMENTS_OK" not in output or any(m in output for m in BAD_OUTPUT_MARKERS):
        raise RuntimeError(output[-4000:])
    print(mode, "passed", flush=True)


def movie(path, color):
    subprocess.run([
        "ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"color={color}:size=160x90:rate=25:duration=10",
        "-c:v", "mpeg4", path,
    ], check=True, timeout=15)


def element(tag, data):
    return bytes.fromhex(tag) + (0x4000 + len(data)).to_bytes(2, "big") + data


def edition(number):
    chapter = (element("73c4", bytes([number])) + element("91", b"\0")
               + element("80", element("85", f"Cut {number}".encode())))
    return element("45b9", element("45bc", bytes([number])) + element("b6", chapter))


def vint(data, offset, size):
    length = 9 - data[offset].bit_length()
    value = int.from_bytes(data[offset:offset + length], "big")
    return (value & ((1 << (7 * length)) - 1) if size else value), length


def add_editions(path):
    data = path.read_bytes()
    chapters = element("1043a770", edition(1) + edition(2))
    segment = data.index(bytes.fromhex("18538067")) + 4
    _, length = vint(data, segment, True)
    offset = segment + length
    while offset < len(data):
        tag, tag_len = vint(data, offset, False)
        size, size_len = vint(data, offset + tag_len, True)
        end = offset + tag_len + size_len + size
        padding = end - offset - len(chapters)
        if tag == 0xEC and padding >= 3:
            # Fill header padding so existing duration, seek and Cue offsets remain valid.
            filler = element("ec", bytes(padding - 3))
            path.write_bytes(data[:offset] + chapters + filler + data[end:])
            return
        offset = end
    raise RuntimeError("Matroska fixture has insufficient header padding")


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "neon.toml").write_text("schema_version=2\n", encoding="utf8")
        state_path = root / "neon-moments.json"
        clip = root / "local.mp4"
        movie(clip, "black")
        exercise(root, plugin, clip, "private", private=True)
        assert not state_path.exists() and not (root / "neon-moments.json.lock").exists()
        exercise(root, plugin, clip, "create")
        saved = state_path.read_bytes()
        exercise(root, plugin, clip, "private", private=True)
        assert state_path.read_bytes() == saved
        exercise(root, plugin, clip, "read")
        saved = state_path.read_bytes()
        assert sum(len(m["items"]) for m in json.loads(saved)["media"]) == 1
        movie(clip, "white")
        exercise(root, plugin, clip, "replacement")
        assert state_path.read_bytes() == saved
        state_path.write_text("malformed", encoding="utf8")
        exercise(root, plugin, clip, "corrupt")
        assert state_path.read_text(encoding="utf8") == "malformed"
        state_path.unlink()

        mkv = root / "editions.mkv"
        subprocess.run([
            "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=160x90:r=24:d=4",
            "-c:v", "ffv1", mkv,
        ], check=True, timeout=15)
        add_editions(mkv)
        exercise(root, plugin, mkv, "edition")


if __name__ == "__main__":
    main()
