"""Verify real mpv config/profile ownership, not just option-info flags."""

import json
import os
from pathlib import Path
import subprocess
import tempfile

from e2e_smoke import locate_binaries

DRIVER = r"""
local mp = require "mp"
local u = require "mp.utils"
local start = mp.get_time()
local expected = u.parse_json(os.getenv("NEON_EXPECTED"))
local finished = false
mp.add_periodic_timer(.05, function()
    if finished then return end
    local state = u.parse_json(mp.get_property_native("user-data/neon/state","") or "")
    if not state or state.generation < 1 or mp.get_time() - start < .6 then return end
    local function fail(label, actual)
        finished = true
        print("OWNERSHIP_FAIL",label,u.format_json(actual),u.format_json(state))
        mp.commandv("quit","1")
    end
    local reserved = {}
    for _,key in ipairs(state.user_config_overrides or {}) do reserved[key]=true end
    for key,val in pairs(expected.properties) do
        local actual = mp.get_property_native(key)
        if actual ~= val then return fail(key,actual) end
    end
    for key,val in pairs(expected.reserved) do
        if (reserved[key] or false) ~= val then return fail("reserved:"..key,reserved[key]) end
    end
    if state.user_config_uncertain ~= expected.uncertain then return fail("certainty",state.user_config_uncertain) end
    if expected.visibility_status and state.subtitles.status ~= expected.visibility_status then
        return fail("subtitle status",state.subtitles)
    end
    if expected.manual and not mp.get_property_bool("sub-visibility") then
        mp.commandv("script-message","neon-select-sub","sid","1",tostring(state.generation))
        expected.manual = false
        expected.properties["sub-visibility"] = true
        expected.visibility_status = nil
        start = mp.get_time()
        return
    end
    finished = true
    print("OWNERSHIP_OK")
    mp.commandv("quit","0")
end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-ownership-") as tmp:
        root = Path(tmp)
        movie = root / "source.mkv"
        subtitle = root / "english.srt"
        subtitle.write_text("1\n00:00:00,000 --> 00:00:02,000\nFixture dialogue\n")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "color=size=160x90:duration=3", "-f", "lavfi", "-i",
                        "anullsrc=d=3", "-i", str(subtitle), "-map", "0:v", "-map", "1:a",
                        "-map", "2:s", "-c:v", "mpeg4", "-c:a", "aac", "-c:s", "srt",
                        "-metadata:s:a", "language=jpn", "-metadata:s:s", "language=eng",
                        str(movie)], check=True, timeout=20)
        driver = root / "ownership.lua"
        driver.write_text(DRIVER)
        conf = ('schema_version=2\n[video]\nshader_mode="purist"\nsmooth_pans=true\n'
                '[subtitles]\nsmart_subs=true\nslang=["en"]\n')
        base = ("scale=ewa_lanczossharp\ncscale=ewa_lanczossharp\ndscale=box\n"
                "deband=no\nlinear-downscaling=yes\ninclude=~~/user.conf\n")
        cases = [
            ("plain", "", {}, {"scale":"spline36", "deband":False, "dscale":"hermite",
                                "video-sync":"display-resample", "interpolation":True},
             {"scale":False,"deband":False,"dscale":False}, None, False, False, []),
            ("custom", "--scale=bicubic # explicit\nno-linear-downscaling\n"
                       'include="~~/extra#options.conf" # literal hash\n'
                       "profile=custom\nno-sub-visibility\n"
                       "[custom]\nprofile=rendering\n"
                       "[rendering]\ndeband=yes\n"
                       "[unused]\ndscale=box\n"
                       "[auto-custom]\nprofile-cond=true\ncscale=bilinear\n",
             {"extra#options.conf":"video-sync=audio\nglsl-shaders-clr\n"},
             {"scale":"bicubic", "cscale":"bilinear", "dscale":"hermite", "deband":True,
              "linear-downscaling":False, "video-sync":"audio", "interpolation":False,
              "sub-visibility":False},
             {"scale":True,"cscale":True,"dscale":False,"deband":True,
              "glsl-shaders":True,"linear-downscaling":True,"video-sync":True,
              "interpolation":False,"sub-visibility":True}, "custom_visibility", True, False, []),
            ("same-as-default", "scale=ewa_lanczossharp\n", {},
             {"scale":"ewa_lanczossharp","dscale":"hermite","deband":False},
             {"scale":True,"dscale":False}, None, False, False, []),
            ("command-line", "scale=bicubic\n", {},
             {"scale":"bilinear","dscale":"hermite"},
             {"scale":True,"dscale":False}, None, False, False, ["--scale=bilinear"]),
            ("ambiguous-include", "include=%999%bad.conf\n", {},
             {"scale":"ewa_lanczossharp","dscale":"box","video-sync":"audio","sid":1},
             {"scale":True,"dscale":True,"video-sync":True}, None, False, True, []),
        ]
        for name, user, extra, properties, reserved, visibility_status, manual, uncertain, options in cases:
            cfg = root / name
            cfg.mkdir()
            (cfg / "mpv.conf").write_text(base)
            (cfg / "neon.toml").write_text(conf)
            (cfg / "user.conf").write_text(user)
            for path, content in extra.items():
                (cfg / path).write_text(content)
            expected = dict(properties=properties, reserved=reserved, uncertain=uncertain,
                            visibility_status=visibility_status, manual=manual)
            result = subprocess.run([
                "mpv", f"--config-dir={cfg}", f"--script={plugin}", f"--script={driver}",
                "--vo=null", "--ao=null", "--pause", "--term-status-msg=", *options, str(movie)
            ], env=dict(os.environ, NEON_PRIVATE="1", NEON_OFFLINE="1",
                        NEON_EXPECTED=json.dumps(expected)),
                capture_output=True, text=True, timeout=15)
            if result.returncode or result.stdout.count("OWNERSHIP_OK") != 1 or "OWNERSHIP_FAIL" in result.stdout:
                raise SystemExit(name + "\n" + result.stdout + result.stderr)
        print("Real mpv user configuration, includes, profiles, aliases, manual visibility, and unrelated automation passed")


if __name__ == "__main__":
    main()
