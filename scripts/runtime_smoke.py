"""Exercise track changes across files with the built plugin and a real mpv event loop."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

from e2e_smoke import locate_binaries

DRIVER = r"""
local mp = require "mp"
local utils = require "mp.utils"
local step, start = 1, mp.get_time()
local state
local last_generation = 0
local compare_deband_ready = false
local function msg(...) mp.commandv("script-message", ...) end
local function advance()
    print("OBSERVATION=" .. utils.format_json({
        step=step, generation=state.generation, revision=state.revision,
        subtitles=state.subtitles, picture=state.picture, tier=state.tier,
        shader_count=#(mp.get_property_native("glsl-shaders") or {}),
        deband=mp.get_property_bool("deband"), position=mp.get_property_number("playlist-pos")
    }))
    step, start = step + 1, mp.get_time()
end
local function next_file()
    last_generation=state.generation
    advance()
    mp.commandv("playlist-next", "force")
end
mp.add_periodic_timer(0.05, function()
    state = utils.parse_json(mp.get_property_native("user-data/neon/state", "") or "")
    if mp.get_time() - start > 4 then
        print("PICTURE",utils.format_json(state and state.picture or {}))
        print("TIMEOUT", step, utils.format_json(state and state.subtitles or {}))
        mp.commandv("quit", "1")
        return
    end
    if not state or not state.subtitles or state.generation == 0 then return end
    local function matches(position, requested, a, b)
        local s=state.subtitles
        return mp.get_property_number("playlist-pos")==position and state.generation>last_generation
            and s.requested == requested and s.status=="applied"
            and mp.get_property_number("sid")==a and mp.get_property_number("secondary-sid")==b
            and mp.get_property_bool("sub-visibility") == (a~=nil)
            and mp.get_property_bool("secondary-sub-visibility") == (b~=nil)
    end
    if step==1 and matches(0,"dual",1,2) then
        next_file()
    elseif step==2 and matches(1,"dual",1,nil) then
        advance()
        mp.commandv("sub-add", os.getenv("NEON_LATE"), "auto", "English Dubtitles [CC]", "eng")
    elseif step==3 and matches(1,"dual",1,3) then
        advance()
        msg("neon-select-sub","secondary-sid","0", tostring(state.generation))
    elseif step==4 and matches(1,"dual",1,nil) and state.subtitles.reason=="manual" then
        advance()
        mp.commandv("sub-add", os.getenv("NEON_MORE"), "auto", "CC", "eng")
    elseif step==5 and #mp.get_property_native("track-list",{}) >= 6 and mp.get_time()-start > 0.35 then
        if not matches(1,"dual",1,nil) then return end
        next_file()
    elseif step==6 and matches(2,"dual",1,2) then
        if not compare_deband_ready then
            compare_deband_ready=true
            msg("neon-deband-toggle")
            return
        end
        if not mp.get_property_bool("deband") then return end
        advance()
        msg("neon-ab-bypass","on")
    elseif step==7 and state.ab_bypass then
        advance()
        msg("neon-deband-toggle")
    elseif step==8 and mp.get_time()-start > 0.25 then
        if mp.get_property_bool("deband") then return end
        advance()
        msg("neon-ab-bypass","off")
    elseif step==9 and not state.ab_bypass and not mp.get_property_bool("deband") then
        advance()
        msg("neon-set-shader-mode","purist")
    elseif step==10 and state.picture.applied=="purist_configured" and not mp.get_property_bool("deband") then
        advance()
        msg("neon-set-sub-mode","off")
    elseif step==11 and matches(2,"off",nil,nil) then
        next_file()
    elseif step==12 and matches(3,"off",nil,nil) then
        advance()
        print("RUNTIME_OK")
        mp.commandv("quit")
    end
end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-runtime-") as tmp:
        root = Path(tmp)
        (root / "neon.toml").write_text('schema_version=2\n[subtitles]\ndefault_mode="dual"\n')
        driver = root / "runtime.lua"
        driver.write_text(DRIVER)
        signs, dialogue, late, extra = (root / f"{name}.srt" for name in ("Signs", "Speech", "Late", "More"))
        for track in (signs, dialogue, late, extra):
            track.write_text(f"1\n00:00:00,000 --> 00:00:02,000\n{track.stem}\n")
        clips = []
        for title in ("English CC", "Full Dialogue"):
            clip = root / f"{title}.mkv"
            subprocess.run([
                "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=size=320x180:duration=3",
                "-f", "lavfi", "-i", "anullsrc=d=3", "-i", signs, "-i", dialogue,
                "-map", "0:v", "-map", "1:a", "-map", "2:s", "-map", "3:s",
                "-c:v", "mpeg4", "-c:a", "aac", "-c:s:0", "ass", "-c:s:1", "srt",
                "-metadata:s:a", "language=eng", "-metadata:s:s", "language=eng",
                "-metadata:s:s:0", "title=Signs & Songs", "-metadata:s:s:1", f"title={title}", clip,
            ], check=True, timeout=20)
            clips.append(clip)
        env = dict(os.environ, NEON_LATE=str(late), NEON_MORE=str(extra), NEON_PRIVATE="1", NEON_OFFLINE="1")
        result = subprocess.run([
            "mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={driver}", "--vo=null",
            "--ao=null", "--pause", "--sub-auto=no", "--term-status-msg=", *clips, *clips,
        ], env=env, text=True, capture_output=True, timeout=25)
        if result.returncode or "RUNTIME_OK" not in result.stdout:
            raise SystemExit(result.stdout + result.stderr)
        observations = [json.loads(line.split("OBSERVATION=",1)[1]) for line in result.stdout.splitlines()
                        if "OBSERVATION=" in line]
        if [row["step"] for row in observations] != list(range(1,13)):
            raise SystemExit("Missing runtime observations")
        if [row["position"] for row in observations] != [0,1,1,1,1,2,2,2,2,2,2,3]:
            raise SystemExit("Wrong playlist order")
        # An unmeasured Auto workload must not be presented as a usable hardware estimate.
        auto = observations[0]
        assert auto["picture"]["workload"] == {"source": "unmatched", "limit": "lite"}, auto
        assert auto["tier"] == "lite" and auto["shader_count"] == 0, auto
        # Explicit Purist is a manual choice, not a measured limit.
        manual = observations[9]
        assert manual["picture"]["workload"]["source"] == "manual", manual
        assert manual["picture"]["workload"].get("limit") is None, manual
        assert manual["shader_count"] == 0, manual
        if any(row["picture"]["applied"]!="bypassed" or row["deband"] for row in observations[6:8]):
            raise SystemExit("Compare did not preserve base picture")
        if not observations[5]["deband"] or observations[8]["deband"]:
            raise SystemExit("Compare did not retain the requested deband change after release")
        report=Path(__file__).resolve().parents[1]/"target/neon-runtime"
        report.mkdir(parents=True,exist_ok=True)
        (report/"runtime.json").write_text(json.dumps(observations,indent=2)+"\n",encoding="utf-8")
        print("Playlist, late captions, manual off, compare and Purist passed")


PICTURE_DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
local step,start=0,mp.get_time()
local function msg(...) mp.commandv("script-message",...) end
local function advance() step=step+1; start=mp.get_time() end
local function read(key)
    return utils.parse_json(mp.get_property_native("user-data/neon/"..key,"") or "")
end
local function fail(reason)
    print("FAIL",step,reason,mp.get_property("deband"),mp.get_property_native("user-data/neon/state"))
    mp.commandv("quit","1")
end
mp.add_periodic_timer(.035,function()
    if mp.get_time()-start>5 then return fail("timeout") end
    local state=read("state")
    if not state or state.generation==0 or not mp.get_property_number("time-pos") then return end
    local gen=tostring(state.generation)
    local sid=mp.get_property_number("sid")
    local deband=mp.get_property_bool("deband")
    if step==0 and sid then
        if deband or #(mp.get_property_native("glsl-shaders") or {})~=0 then return fail("unexpected optional processing") end
        advance(); msg("neon-ab-bypass","on")
    elseif step==1 and sid then
        if state.ab_bypass then return fail("no-op comparison reported active") end
        if mp.get_time()-start<.25 then return end
        if (mp.get_property_native("user-data/neon/lookup") or "")~="" or (mp.get_property_native("user-data/neon/skipdb-lookup") or "")~="" then return fail("offline lookup enabled") end
        if deband then return fail("unexpected initial deband") end
        advance(); msg("neon-deband-toggle")
    elseif step==2 and deband then
        advance(); msg("neon-ab-bypass","on")
    elseif step==3 and state.ab_bypass and not deband then
        advance(); msg("neon-ab-bypass","off")
    elseif step==4 and not state.ab_bypass and deband then
        advance(); msg("neon-ab-bypass","on")
    elseif step==5 and state.ab_bypass and not deband then
        advance(); mp.set_property_bool("deband",true)
    elseif step==6 and not state.ab_bypass and deband then
        advance()
        msg("neon-sub-search","hello","sid",tostring(state.generation+1),tostring(sid),"1")
        msg("neon-sub-search","hello","sid",gen,tostring(sid+20),"2")
    elseif step==7 and mp.get_time()-start>.25 then
        local stale=read("search_results")
        if stale and (stale.request==1 or stale.request==2) then return fail("stale search accepted") end
        advance()
        msg("neon-sub-search","hello","sid",gen,tostring(sid),"3")
        msg("neon-sub-search","world","sid",gen,tostring(sid),"4")
    elseif step==8 then
        local result=read("search_results")
        if result and result.request==4 and result.status=="ready" then
            if not result.results[1] or not result.results[1].snippet:find("world") then return fail("wrong query result") end
            advance()
            mp.set_property_number("ab-loop-a",2.5)
            mp.set_property_number("ab-loop-b",4.2)
            msg("neon-export-ab-clip",tostring(state.generation+1))
        end
    elseif step==9 and mp.get_time()-start>.25 then
        if state.clip_exporting then return fail("stale export accepted") end
        advance()
        msg("neon-export-ab-clip",gen)
        msg("neon-export-ab-clip",gen)
    elseif step==10 then
        if state.clip_exporting then advance() end
    elseif step==11 and not state.clip_exporting then
        print("PICTURE_CLIP_OK")
        mp.commandv("quit","0")
    end
end)
"""


def picture_clip_journey():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-picture-clip-") as tmp:
        root = Path(tmp)
        (root / "neon.toml").write_text(
            'schema_version=2\n[skip]\nenabled=true\naniskip=true\n'
            '[video]\ndeband_mode="off"\n')
        driver = root / "journey.lua"
        driver.write_text(PICTURE_DRIVER)
        subtitle = root / "dialogue.srt"
        subtitle.write_text("1\n00:00:00,100 --> 00:00:02,000\nhello\n\n"
                            "2\n00:00:03,000 --> 00:00:04,000\nworld\n")
        clip = root / "source clip.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "testsrc2=size=160x90:rate=24:duration=8", "-c:v", "libx264",
                        "-g", "48", "-keyint_min", "48", "-sc_threshold", "0",
                        "-pix_fmt", "yuv420p", str(clip)], check=True, timeout=20)
        result = subprocess.run(
            ["mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={driver}",
             "--vo=null", "--ao=null", "--pause", "--sub-auto=no", f"--sub-file={subtitle}",
             "--sid=1", "--term-status-msg=", str(clip)],
            env=dict(os.environ, HOME=str(root), USERPROFILE=str(root), NEON_OFFLINE="1"),
            capture_output=True, text=True, timeout=25)
        if result.returncode or "PICTURE_CLIP_OK" not in result.stdout:
            raise SystemExit(result.stdout + result.stderr)
        output = root / "Videos/neon-clips"
        exported = output / "source clip_2.5-4.2.mkv"
        assert set(output.iterdir()) == {exported}, list(output.iterdir())
        probe = json.loads(subprocess.check_output(
            ["ffprobe", "-v", "error", "-show_streams", "-show_format",
             "-of", "json", str(exported)]))
        assert probe["streams"][0]["codec_name"] == "h264"
        assert float(probe["format"]["duration"]) > 1.7
        def frame_hash(path, offset=None):
            args = ["ffmpeg", "-v", "error"]
            if offset is not None:
                args += ["-ss", str(offset)]
            output = subprocess.check_output(args + ["-i", str(path), "-frames:v", "1", "-f", "framemd5", "-"], text=True)
            return output.splitlines()[-1].split(",")[-1].strip()
        assert frame_hash(exported) == frame_hash(clip, 2)
        print("Confirmed comparison, external override, stale search rejection, offline lookup, and collision-free keyframe clip export passed")


WORKLOAD_DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
local loaded_generation=nil
local start=mp.get_time()
local manual=os.getenv("NEON_TEST_WORKLOAD_MODE")=="manual"
mp.add_periodic_timer(.05,function()
    local state=utils.parse_json(mp.get_property_native("user-data/neon/state","") or "")
    if mp.get_time()-start>5 then
        print("WORKLOAD_TIMEOUT",utils.format_json(state or {}))
        mp.commandv("quit","1")
        return
    end
    local workload=state and state.picture and state.picture.workload
    if not state then return end
    if not loaded_generation and state.generation>0 and mp.get_property_number("time-pos") then
        local expected_source=manual and "manual" or "unmatched"
        local expected_tier=manual and "high" or "lite"
        local wrong_limit=not workload or (manual and workload.limit~=nil)
            or (not manual and workload.limit~="lite")
        local shaders=mp.get_property_native("glsl-shaders") or {}
        if wrong_limit or workload.source~=expected_source or state.tier~=expected_tier
            or (not manual and #shaders~=0) then
            print("WORKLOAD_WRONG",utils.format_json(state),utils.format_json(shaders))
            mp.commandv("quit","1")
            return
        end
        loaded_generation=state.generation
        mp.commandv("stop")
    elseif loaded_generation and state.generation>loaded_generation and mp.get_property_bool("idle-active") then
        if workload or mp.get_property_native("user-data/neon/workload","")~="" then
            print("WORKLOAD_STALE",utils.format_json(state))
            mp.commandv("quit","1")
        else
            print("WORKLOAD_OK")
            mp.commandv("quit","0")
        end
    end
end)
"""


def workload_provenance_journey():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-workload-") as tmp:
        root = Path(tmp)
        record = root / "neon-calibration.json"

        def receipt(mode, names):
            # Missing shader files are fingerprinted with a zero marker. These
            # receipts have valid geometry/fingerprints but the null VO and
            # different API cannot supply matching renderer evidence.
            fingerprint = hashlib.sha256()
            for name in names:
                fingerprint.update(name.encode("ascii"))
                fingerprint.update(b"\x00")
            return {
                "mode": mode,
                "source": [1280, 720], "cinema": "high", "fast": "balanced",
                "width": 1920, "height": 1080, "api": "vulkan",
                "shaders": fingerprint.hexdigest(),
            }

        legacy = receipt("standard", ("ArtCNN_C4F16.glsl", "ArtCNN_C4F32.glsl",
                                      "CfL_Prediction_Lite.glsl", "CfL_Prediction.glsl"))
        chroma = receipt("standard-chroma", ("CfL_Prediction_Lite.glsl", "CfL_Prediction.glsl"))
        clip = root / "workload.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "color=size=160x90:duration=3", "-c:v", "mpeg4", str(clip)],
                       check=True, timeout=20)
        driver = root / "workload.lua"
        driver.write_text(WORKLOAD_DRIVER)
        for name, calibration, manual in (
            ("no receipt", None, False),
            ("hardware estimate only", "high", False),
            ("legacy receipt with unmatched renderer", legacy, False),
            ("chroma receipt with unmatched renderer", chroma, False),
            ("explicit fixed High", None, True),
        ):
            record.unlink(missing_ok=True)
            if calibration is not None:
                record.write_text(json.dumps(calibration))
            (root / "neon.toml").write_text(
                f'schema_version=2\n[hardware]\ntier="{("high" if manual else "auto")}"\n'
                'battery_guard=false\ndrop_governor=false\n')
            result = subprocess.run([
                "mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={driver}",
                "--vo=null", "--ao=null", "--gpu-api=opengl", "--pause", "--idle=yes",
                "--term-status-msg=", str(clip)
            ], env=dict(os.environ, NEON_PRIVATE="1", NEON_OFFLINE="1",
                        NEON_TEST_WORKLOAD_MODE="manual" if manual else "auto"),
                text=True, capture_output=True, timeout=15)
            if result.returncode or "WORKLOAD_OK" not in result.stdout:
                raise SystemExit(f"{name}:\n" + result.stdout + result.stderr)
            print(f"Workload provenance and stop cleanup passed: {name}")

ANISKIP_DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
local blocked=os.getenv("NEON_OFFLINE")=="1" or os.getenv("NEON_PRIVATE")=="1" or os.getenv("NEON_TEST_LOOKUPS")=="0"
local step,start=1,mp.get_time()
local function fail(reason,state)
    print("ANISKIP_FAIL",reason,utils.format_json(state or {}))
    mp.commandv("quit","1")
end
mp.add_periodic_timer(.025,function()
    local state=utils.parse_json(mp.get_property_native("user-data/neon/state","") or "")
    if mp.get_time()-start>5 then return fail("timeout",state) end
    if not state or state.generation==0 or not mp.get_property_number("time-pos") then return end
    if blocked then
        if state.aniskip_status or state.skipdb_status or mp.get_property_native("user-data/neon/skipdb-lookup","")~="" or mp.get_property_native("user-data/neon/lookup","")~=""
            or mp.get_property_native("user-data/neon/anilist","")~="" then
            return fail("private/offline request accepted",state)
        end
        if step==1 then
            mp.commandv("script-message","neon-lookup-skipdb",tostring(state.generation),"tt1234567")
            mp.commandv("script-message","neon-anilist-search",tostring(state.generation),"Fixture")
            mp.commandv("script-message","neon-lookup-episode",tostring(state.generation),"12345","2")
            step,start=2,mp.get_time()
        elseif mp.get_time()-start>.5 then
            print("ANISKIP_BLOCKED_OK")
            mp.commandv("quit","0")
        end
    elseif step==1 and state.aniskip_status=="Find title on AniList or enter MAL ID" then
        if mp.get_property_native("user-data/neon/lookup","")~=tostring(state.generation)
            or mp.get_property_native("user-data/neon/skipdb-lookup","")~=tostring(state.generation) then
            return fail("manual lookup capability missing",state)
        end
        if mp.get_property_native("user-data/neon/aniskip-episode-hint","")~=tostring(state.generation)..":3" then
            return fail("local episode hint missing",state)
        end
        if mp.get_property_native("user-data/neon/anilist","")~="" then return fail("implicit title lookup",state) end
        mp.commandv("script-message","neon-anilist-search",tostring(state.generation),"Fixture Season 2")
        step,start=2,mp.get_time()
    elseif step==2 then
        local data=utils.parse_json(mp.get_property_native("user-data/neon/anilist","") or "")
        if data and data.status=="Invalid metadata CA bundle" then
            mp.commandv("script-message","neon-lookup-episode",tostring(state.generation),"12345","2")
            step,start=3,mp.get_time()
        end
    elseif step==3 and state.aniskip_status=="Invalid metadata CA bundle" then
        mp.commandv("script-message","neon-lookup-skipdb",tostring(state.generation),"tt1234567")
        step,start=4,mp.get_time()
    elseif step==4 and state.skipdb_status=="Invalid metadata CA bundle" then
        print("ANISKIP_DIRECT_OK")
        mp.commandv("quit","0")
    end
end)
"""


def aniskip_identity_journey():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-aniskip-identity-") as tmp:
        root = Path(tmp)
        (root / "neon.toml").write_text(
            'schema_version=2\n[skip]\nenabled=true\naniskip=true\n'
            '[video]\nshader_mode="anime"\n')
        driver = root / "aniskip.lua"
        driver.write_text(ANISKIP_DRIVER)
        clip = root / "Fixture.S02E03.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "color=size=160x90:duration=3", "-c:v", "mpeg4", str(clip)],
                       check=True, timeout=20)
        for private, offline, enabled in (("0", "0", True), ("1", "0", True), ("0", "1", True), ("0", "0", False)):
            (root / "neon.toml").write_text(
                f"schema_version=2\n[skip]\nenabled=true\naniskip={str(enabled).lower()}\n"
                '[video]\nshader_mode="anime"\n')
            result = subprocess.run([
                "mpv", f"--config-dir={root}", f"--script={plugin}", f"--script={driver}",
                "--vo=null", "--ao=null", "--pause", "--term-status-msg=", str(clip)
            ], env=dict(os.environ, HOME=str(root), USERPROFILE=str(root),
                        NEON_PRIVATE=private, NEON_OFFLINE=offline, NEON_TEST_LOOKUPS="1" if enabled else "0",
                        NEON_METADATA_CA_BUNDLE=str(root / "missing-ca.pem")),
                text=True, capture_output=True, timeout=15)
            marker = "ANISKIP_DIRECT_OK" if (private, offline, enabled) == ("0", "0", True) else "ANISKIP_BLOCKED_OK"
            if result.returncode or marker not in result.stdout:
                raise SystemExit(result.stdout + result.stderr)
        print("All skip providers respect explicit consent and private/offline gates without HTTP")


if __name__ == "__main__":
    main()
    picture_clip_journey()
    workload_provenance_journey()
    aniskip_identity_journey()
