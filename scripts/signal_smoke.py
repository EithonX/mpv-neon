"""Exercise the actual mpv output properties with generated PCM and tagged video."""
import os
import subprocess
import tempfile
from pathlib import Path

from e2e_smoke import BAD_OUTPUT_MARKERS, ROOT, locate_binaries

HELPER = """
local mp = require "mp"
package.path = os.getenv("NEON_TEST_UI") .. "/?.lua;" .. package.path
local pages = require "pages"

local function filters()
    local tags = {}
    for _,f in ipairs(mp.get_property_native("af") or {}) do
        if f.label then tags[f.label] = (tags[f.label] or 0) + 1 end
    end
    return tags
end

local function values(page)
    local rows = {}
    for _,item in ipairs(pages.build_page(page,{}).items) do rows[item.label]=item.value end
    return rows
end

local started = false
mp.register_event("playback-restart",function()
    if started then return end
    started = true
    local ready
    ready = mp.add_periodic_timer(0.05,function()
        if not mp.get_property_number("audio-out-params/samplerate") or
            not mp.get_property("video-params/gamma") or not mp.get_property("current-ao") then return end
        ready:kill()
        local v = values("video_signal")
        local a = values("audio_signal")
        assert(v["Transfer"] == os.getenv("EXPECT_TRC"), tostring(v["Transfer"]))
        assert(mp.get_property("scale")=="bilinear","Explicit scaler was replaced")
        assert(mp.get_property("cscale")=="spline36","Unexpected fallback scaler")
        assert(v["Frame budget"]=="41.67 ms", tostring(v["Frame budget"]))
        assert(a.Input:find(os.getenv("EXPECT_RATE"),1,true),a.Input)
        assert(a.Output~="–" and a.Driver=="null",a.Output)
        assert(filters().owner==1 and not filters().neon)
        local sync=pages.build_page("audio_sync",{}).items
        sync[2].action()
        assert(values("audio_signal")["Audio delay"]=="-25 ms")
        sync[4].action()
        assert(mp.get_property_number("audio-delay")==0)
        mp.commandv("script-message","neon-set-acoustics","night")
        mp.add_timeout(0.3,function()
            assert(filters().owner==1 and filters().neon==1)
            mp.commandv("script-message","neon-set-acoustics","reference")
            mp.add_timeout(0.3,function()
                assert(filters().owner==1 and not filters().neon)
                print("SIGNAL_OK")
                mp.commandv("quit")
            end)
        end)
    end)
end)
mp.add_timeout(5,function() mp.commandv("quit","1") end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-signal-") as td:
        root = Path(td)
        helper = root / "test.lua"
        helper.write_text(HELPER, encoding="utf-8")
        (root / "neon.toml").write_text("schema_version=1\n", encoding="utf-8")
        for rate, layout, transfer, expected in (
            (44100, "stereo", "bt709", "bt.1886"),
            (48000, "5.1", "smpte2084", "pq"),
            (96000, "7.1", "arib-std-b67", "hlg"),
        ):
            clip = root / f"{rate}.mkv"
            primaries = "bt709" if transfer == "bt709" else "bt2020"
            matrix = "bt709" if transfer == "bt709" else "bt2020nc"
            subprocess.run([
                "ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                "testsrc2=size=320x180:rate=24:duration=3",
                "-f", "lavfi", "-i", f"anullsrc=r={rate}:cl={layout}:d=3",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
                "-x264-params", f"colorprim={primaries}:transfer={transfer}:colormatrix={matrix}",
                "-c:a", "pcm_s24le", clip,
            ], check=True, timeout=20)
            tag = subprocess.check_output([
                "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                "stream=color_transfer", "-of", "csv=p=0", clip,
            ], text=True, timeout=10).strip()
            if tag != transfer:
                raise RuntimeError(f"Incorrect fixture transfer {tag}, expected {transfer}")
            result = subprocess.run([
                "mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={helper}",
                "--term-status-msg=", "--vo=null", "--ao=null", "--hwdec=no", "--keep-open=no",
                "--scale=bilinear", "--af-add=@owner:lavfi=[volume=0.9]", str(clip),
            ], env=dict(os.environ, NEON_PRIVATE="1", NEON_TEST_UI=str(ROOT / "ui/neon_ui"),
                        EXPECT_TRC=expected, EXPECT_RATE=f"{rate/1000:g} kHz"),
                text=True, capture_output=True, timeout=10)
            out = result.stdout + result.stderr
            if result.returncode or "SIGNAL_OK" not in out or any(m in out for m in BAD_OUTPUT_MARKERS):
                raise RuntimeError(out[-4000:])
            print("Signal OK", rate, layout, expected)


if __name__ == "__main__":
    main()
