"""Render the actual Lua widgets through mpv's assdraw and FFmpeg's libass filter."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target/neon-ui"
LUA = """
package.path="ui/neon_ui/?.lua;"..package.path
local w=require "widgets"
local r=require "renderer"
local pages=require "pages"
local entries={
    {path="/media/interstellar.mkv",title="Interstellar (2014)",time_pos=3980,duration=10144,progress=.39},
    {path="/media/episode.mkv",title="Miss Kobayashi's Dragon Maid · S01E01 · The Strongest Maid in History",time_pos=581,duration=1428,progress=.41},
    {path="/media/dabbe.mkv",title="Dabbe (2006)",time_pos=0,duration=6636,progress=0}
}
local function save(name,data)
    local out=assert(io.open(os.getenv("PREVIEW").."/"..name,"wb"))
    out:write(data)
    out:close()
end
save("hub",w.render_idle_hub(entries,2,960,540,{}))
save("compact",w.render_idle_hub(entries,1,360,320,{}))
local p=pages.build_page("playback",{})
save("menu",r.render_panel({items=p.items,title=p.title,scale=1,selected=2,
    w=320,h=#p.items*44+60,x=20,y=20,scroll=1,max_rows=10}))
require("mp").commandv("quit")
"""
HEADER = """[Script Info]
ScriptType: v4.00+
PlayResX: {width}
PlayResY: {height}
WrapStyle: 2
[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Inter,18,&HFFFFFF,&HFFFFFF,&H000000,&H000000,0,0,0,0,100,100,0,0,1,0,0,7,0,0,0,1
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
"""
OUT.mkdir(exist_ok=True, parents=True)
with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    font_dir = os.environ.get("NEON_TEXT_FONT_DIR")
    if font_dir:
        shutil.copytree(font_dir, root / "fonts")
    elif os.environ.get("CI"):
        raise RuntimeError("Pinned visual font fixture was not prepared")
    ass_filter = "ass=frame.ass:fontsdir=fonts" if font_dir else "ass=frame.ass"
    driver = root / "render.lua"
    driver.write_text(LUA, encoding="utf8")
    subprocess.run(
        ["mpv", "--no-config", "--idle=yes", "--vo=null", f"--script={driver}"],
        env=dict(os.environ, PREVIEW=td),
        cwd=ROOT,
        timeout=8,
        check=True,
    )
    for name, width, height in [
        ("hub", 960, 540),
        ("compact", 360, 320),
        ("menu", 360, 420),
    ]:
        lines = (root / name).read_text(encoding="utf8").splitlines()
        assert len(lines) > 5
        script = HEADER.format(width=width, height=height)
        script += "".join(
            f"Dialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,{line}\n"
            for line in lines
        )
        (root / "frame.ass").write_text(script, encoding="utf8")
        subprocess.run(
            [
                "ffmpeg",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                f"color=c=0x30353d:s={width}x{height}",
                "-vf",
                ass_filter,
                "-frames:v",
                "1",
                "-threads",
                "1",
                OUT / f"{name}.png",
            ],
            cwd=root,
            check=True,
        )
        pixels = subprocess.check_output(
            [
                "ffmpeg", "-loglevel", "error", "-i", OUT / f"{name}.png",
                "-f", "rawvideo", "-pix_fmt", "gray", "-threads", "1", "-",
            ],
            timeout=10,
        )
        if len(pixels) != width * height or sum(v > 160 for v in pixels) < 100:
            raise RuntimeError(f"{name} has no readable foreground")
