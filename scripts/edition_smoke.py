"""Generate a Matroska file with two chapter editions and switch cuts via the menu."""
from pathlib import Path
import os
import subprocess
import tempfile

from e2e_smoke import locate_binaries


def element(tag, data):
    return bytes.fromhex(tag) + (0x4000 + len(data)).to_bytes(2, "big") + data


def edition(number):
    chapter = (element("73c4", bytes([number])) + element("91", b"\0")
               + element("80", element("85", f"Cut {number}".encode())))
    return element("45b9", element("45bc", bytes([number])) + element("b6", chapter))


DRIVER = """
local mp=require "mp"
local utils=require "mp.utils"
package.path="ui/neon_ui/?.lua;"..package.path
local pages=require "pages"
local previous
local start=mp.get_time()
mp.add_periodic_timer(0.05,function()
    local current=mp.get_property_number("current-edition")
    local title=mp.get_property("chapter-list/0/title")
    local state=utils.parse_json(mp.get_property_native("user-data/neon/state","") or "")
    if mp.get_time()-start>5 then
        print("timeout",current,title,mp.get_property("editions"),previous)
        mp.commandv("quit","1") return
    end
    if not state or state.generation==0 or not mp.get_property_number("time-pos") then return end
    local page=pages.build_page("editions",state)
    if #page.items~=2 then return end
    if not previous and current==0 and title=="Cut 1" then
        previous=state.generation
        page.items[2].action()
    elseif previous and current==1 and title=="Cut 2" and state.generation>previous then
        print("EDITION_OK")
        mp.commandv("quit","0")
    end
end)
"""

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    (root / "neon.toml").write_text("schema_version=2\n")
    _, plugin = locate_binaries()
    driver = root / "edition.lua"
    driver.write_text(DRIVER)
    clip = root / "editions.mkv"
    data = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                                    "color=black:s=160x90:r=24:d=4", "-c:v", "ffv1",
                                    "-f", "matroska", "-live", "1", "pipe:1"])
    cluster = data.index(bytes.fromhex("1f43b675"))
    clip.write_bytes(data[:cluster] + element("1043a770", edition(1)+edition(2)) + data[cluster:])
    result = subprocess.run([
        "mpv", f"--config-dir={root}", f"--script={driver}", f"--script={plugin}",
        "--vo=null", "--ao=null", "--pause", "--term-status-msg=", clip],
        capture_output=True, text=True, timeout=12, env=dict(os.environ, NEON_OFFLINE="1"))
    if result.returncode or "EDITION_OK" not in result.stdout:
        raise SystemExit(result.stdout + result.stderr)
    assert not (root / "neon-history.jsonl").exists()
    print("Edition switch and generation change passed")
