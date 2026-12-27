#!/usr/bin/env python3
"""Headless end-to-end smoke test: generates synthetic clips and verifies Neon plugin telemetry + UI."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BAD_OUTPUT_MARKERS = (
    "Lua error",
    "stack traceback",
    "plugin panicked",
    "Could not load cplugin",
    "Error parsing option",
    "unknown key",
    "Error parsing commandline option",
)

LUA_ASSERT_HELPER = """\
local mp = require "mp"

local function dump_state(tag)
    local raw = mp.get_property_native("user-data/neon/state")
    if raw and raw ~= "" then
        print("NEON_TELEMETRY:" .. tag .. ":" .. raw)
    end
end

mp.observe_property("user-data/neon/state", "native", function(_, val)
    if val and val ~= "" then
        print("NEON_TELEMETRY:obs:" .. val)
    end
end)

mp.register_event("file-loaded", function()
    mp.add_timeout(0.15, function() dump_state("loaded") end)
    mp.add_timeout(0.25, function()
        mp.commandv("script-message", "neon-lock-controls")
        mp.commandv("script-message", "neon-lock-controls")
        mp.commandv("script-message", "neon-set-sub-mode", "dual")
        mp.commandv("script-message", "neon-deband-toggle")
        mp.commandv("script-message", "neon-set-acoustics", "night")
        mp.add_timeout(0.10, function() dump_state("after_msg") end)
    end)
end)

mp.register_event("end-file", function()
    dump_state("end")
end)
"""

def run(cmd: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd or ROOT, timeout=90, text=True, capture_output=True)


def locate_binaries() -> tuple[Path, Path]:
    cli_name = "neon.exe" if sys.platform == "win32" else "neon"
    if sys.platform == "win32":
        plugin_name = "neon.dll"
    elif sys.platform == "darwin":
        plugin_name = "libneon.dylib"
    else:
        plugin_name = "libneon.so"

    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    for profile in ("debug", "release"):
        cli = target / profile / cli_name
        plugin = target / profile / plugin_name
        if cli.is_file() and plugin.is_file():
            return cli, plugin
    raise FileNotFoundError("Build the workspace first (cargo build --workspace).")


def config_root(install_dir: Path) -> Path:
    return install_dir / "portable_config" if sys.platform == "win32" else install_dir


def seed_install(cfg_dir: Path, plugin_bin: Path) -> None:
    cfg_dir = config_root(cfg_dir)
    scripts_dir = cfg_dir / "scripts"
    scripts_dir.mkdir(parents=True, exist_ok=True)
    (cfg_dir / "neon.toml").write_text(
        'schema_version = 1\n\n[hardware]\ntier = "lite"\ncalibrated_tier = "lite"\n',
        encoding="utf-8",
    )
    (cfg_dir / "mpv.conf").write_text("vo=null\n", encoding="utf-8")
    (cfg_dir / "input.conf").write_text("q quit\n", encoding="utf-8")
    (cfg_dir / "installed-versions.json").write_text('{"files": {}}\n', encoding="utf-8")
    shutil.copy2(plugin_bin, scripts_dir / plugin_bin.name)
    shutil.copytree(ROOT / "ui" / "neon_ui", scripts_dir / "neon_ui")
    config_files = [
        "input.conf",
        "installed-versions.json",
        "mpv.conf",
        f"scripts/{plugin_bin.name}",
    ]
    config_files += [
        path.relative_to(cfg_dir).as_posix()
        for path in sorted((scripts_dir / "neon_ui").rglob("*"))
        if path.is_file()
    ]
    manifest = json.loads((ROOT / "manifest.json").read_text(encoding="utf-8"))
    for asset in manifest.get("assets", []):
        if "lite" not in asset.get("tiers", []):
            continue
        dest = cfg_dir / asset["dest"]
        dest.parent.mkdir(parents=True, exist_ok=True)
        if asset.get("kind") == "script":
            dest.write_text("return {}\n", encoding="utf-8")
        elif asset.get("kind") == "font":
            dest.write_bytes(b"placeholder-font")
        else:
            dest.write_bytes(b"placeholder\n")
        if asset["dest"].split("/", 1)[0] in ("scripts", "fonts", "shaders"):
            config_files.append(asset["dest"])
    receipt = {
        "schema_version": 1,
        "config_files": sorted(config_files),
        "runtime_files": [],
    }
    (cfg_dir / ".neon-ownership.json").write_text(
        json.dumps(receipt, indent=2) + "\n", encoding="utf-8"
    )


def generate_synthetic_clips(work_dir: Path) -> list[tuple[Path, str]]:
    clips: list[tuple[Path, str]] = []

    clip_720 = work_dir / "sdr_720p.mkv"
    res = run([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=24:duration=1",
        "-c:v", "libx264", "-preset", "ultrafast", str(clip_720),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg 720p failed: {res.stderr}")
    clips.append((clip_720, "sdr_720p"))

    clip_1080 = work_dir / "low_bpp_1080p.mkv"
    res = run([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=24:duration=2",
        "-c:v", "libx264", "-b:v", "800k", "-preset", "ultrafast", str(clip_1080),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg 1080p failed: {res.stderr}")
    clips.append((clip_1080, "low_bpp_1080p"))

    signs_srt = work_dir / "signs.srt"
    signs_srt.write_text("1\n00:00:00,100 --> 00:00:00,900\nSign: Tokyo Station\n", encoding="utf-8")
    dlg_srt = work_dir / "dialogue.srt"
    dlg_srt.write_text("1\n00:00:00,100 --> 00:00:00,900\nWelcome to Neon.\n", encoding="utf-8")
    meta = work_dir / "chapters.txt"
    meta.write_text(
        ";FFMETADATA1\n"
        "[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=OP\n"
        "[CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=Part A\n",
        encoding="utf-8",
    )
    clip_dual = work_dir / "dual_sub_anime.mkv"
    res = run([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=24:duration=1",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=1",
        "-i", str(signs_srt),
        "-i", str(dlg_srt),
        "-i", str(meta),
        "-map", "0:v", "-map", "1:a", "-map", "2:s", "-map", "3:s",
        "-map_metadata", "4",
        "-metadata:s:a:0", "language=eng",
        "-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=Signs & Songs",
        "-metadata:s:s:1", "language=eng", "-metadata:s:s:1", "title=English Dubtitles [CC]",
        "-c:v", "libx264", "-preset", "ultrafast",
        "-c:a", "aac", "-c:s:0", "ass", "-c:s:1", "srt",
        str(clip_dual),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg dual-sub MKV failed: {res.stderr}")
    clips.append((clip_dual, "dual_sub_anime"))

    clip_dual_audio = work_dir / "dual_audio_anime.mkv"
    res = run([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=24:duration=1",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=1",
        "-f", "lavfi", "-i", "sine=frequency=550:duration=1",
        "-i", str(meta),
        "-map", "0:v", "-map", "1:a", "-map", "2:a",
        "-map_metadata", "3",
        "-disposition:a:0", "default",
        "-disposition:a:1", "0",
        "-metadata:s:a:0", "language=eng",
        "-metadata:s:a:1", "language=jpn",
        "-c:v", "libx264", "-preset", "ultrafast",
        "-c:a", "aac",
        str(clip_dual_audio),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg dual-audio MKV failed: {res.stderr}")
    clips.append((clip_dual_audio, "dual_audio_anime"))

    return clips


def parse_telemetry_snapshots(output: str) -> list[dict]:
    snapshots: list[dict] = []
    for line in output.splitlines():
        match = re.search(r"(?:^|\] )NEON_TELEMETRY:(?:obs|loaded|after_msg|end):(.+)$", line)
        if match:
            parsed = json.loads(match[1])
            if not isinstance(parsed, dict):
                raise ValueError("Expected a JSON object from the native property")
            snapshots.append(parsed)
    return snapshots


def exercise_tools(root, cfg, clip):
    helper = root / "tools.lua"
    helper.write_text("""
local mp = require "mp"
local utils = require "mp.utils"
local swapping = false
local function verify(ok, stage)
    if not ok then
        print(stage, mp.get_property("sid"),mp.get_property("secondary-sid"),mp.get_property_native("user-data/neon/state"))
        mp.commandv("quit", "1")
    end
end
local searched = false
mp.observe_property("user-data/neon/search_results", "native", function(_, raw)
    if type(raw) ~= "string" or raw == "" then return end
    local result = utils.parse_json(raw)
    if result and result.slot == "secondary-sid" and result.status == "ready"
        and result.results[1] and result.results[1].snippet:find("Welcome") then
        searched = true
    end
end)
mp.register_event("file-loaded", function()
    mp.add_timeout(0.15, function()
        mp.commandv("script-message","neon-set-sub-mode","dual")
        mp.set_property_number("ab-loop-a", 0.05)
        mp.set_property_number("ab-loop-b", 0.85)
    end)
    mp.add_timeout(0.35, function()
        mp.commandv("script-message", "neon-sub-search", "Welcome", "secondary-sid")
        mp.commandv("script-message", "neon-export-ab-clip")
    end)
end)
mp.add_periodic_timer(0.1, function()
    if searched and utils.file_info(os.getenv("NEON_EXPECT_CLIP")) then
        if swapping then return end
        swapping = true
        local function select(id, generation)
            mp.commandv("script-message", "neon-select-sub", "secondary-sid", tostring(id), tostring(generation))
        end
        local generation = utils.parse_json(mp.get_property_native("user-data/neon/state")).generation
        select(1,generation)
        mp.add_timeout(0.25,function()
            verify(mp.get_property_number("sid")==2 and mp.get_property_number("secondary-sid")==1, "swap")
            select(0,generation)
            select(1,generation+1)
            mp.add_timeout(0.25,function()
                verify(not mp.get_property_number("secondary-sid"), "off")
                local state=utils.parse_json(mp.get_property_native("user-data/neon/state"))
                verify(state.subtitles.scope=="file" and state.subtitles.reason=="manual", "manual")
                mp.commandv("script-message","neon-set-sub-mode","dual")
                mp.add_timeout(0.25,function()
                    verify(mp.get_property_number("sid")==1 and mp.get_property_number("secondary-sid")==2, "auto")
                    print("TOOLS_OK")
                    mp.commandv("quit")
                end)
            end)
        end)
    end
end)
mp.add_timeout(12,function() mp.commandv("quit","1") end)
""", encoding="utf-8")
    output = root / "Videos/neon-clips"
    output.mkdir(parents=True)
    original = output / "dual_sub_anime_0.05-0.85.mkv"
    original.write_bytes(b"original")
    expected = output / "dual_sub_anime_0.05-0.85_2.mkv"
    result = subprocess.run(["mpv", f"--config-dir={cfg}", f"--script={helper}",
                             "--pause=yes", "--vo=null", "--ao=null", "--hwdec=no", clip],
                            env={**os.environ, "HOME": str(root), "USERPROFILE": str(root),
                                 "NEON_EXPECT_CLIP": str(expected)},
                            capture_output=True, text=True, timeout=20)
    if result.returncode or "TOOLS_OK" not in result.stdout or original.read_bytes() != b"original":
        raise RuntimeError((result.stdout + result.stderr)[-2800:])
    if set(output.iterdir()) != {original, expected}:
        raise RuntimeError("Unfinished clip file left behind")
    probe = run(["ffprobe", "-v", "error", "-show_streams", "-of", "json", str(expected)])
    streams = json.loads(probe.stdout)["streams"]
    if [s["codec_name"] for s in streams] != ["h264", "aac", "ass", "subrip"]:
        raise RuntimeError("Unexpected stream selection")
    print("Secondary search and collision-safe clip export passed")


def exercise_lookup_menu(tmp: Path, plugin: Path, clip: Path) -> None:
    cfg = tmp / "lookup"
    cfg.mkdir()
    (cfg / "neon.toml").write_text(
        "schema_version = 1\n[skip]\nenabled = true\naniskip = true\n", encoding="utf-8"
    )
    helper = tmp / "lookup_menu.lua"
    helper.write_text("""
local mp = require "mp"
package.path = os.getenv("NEON_TEST_UI") .. "/?.lua;" .. package.path
local pages = require "pages"
mp.register_event("file-loaded", function()
    mp.add_timeout(0.4, function()
        local state = require("mp.utils").parse_json(mp.get_property_native("user-data/neon/state", "")) or {}
        local page = pages.build_page("segments", state)
        local ani, imdb = false, false
        for _, item in ipairs(page.items) do
            if item.label == "Find on AniSkip" and type(item.action) == "function" then ani = true end
            if item.label == "Find on SkipDB" and type(item.action) == "function" then imdb = true end
        end
        assert(ani == imdb, "inconsistent metadata policy")
        local enabled = ani
        print("LOOKUP_MENU=" .. tostring(enabled))
        mp.commandv("quit")
    end)
end)
mp.add_timeout(4, function() mp.commandv("quit", "1") end)
""", encoding="utf-8")
    for private, expected in (("0", "true"), ("1", "false")):
        result = subprocess.run(
            ["mpv", "--pause", "--vo=null", "--ao=null", "--hwdec=no",
             f"--config-dir={cfg}", f"--script={plugin}", f"--script={helper}", str(clip)],
            env=dict(os.environ, NEON_PRIVATE=private, NEON_TEST_UI=str(ROOT / "ui/neon_ui")),
            text=True, capture_output=True, timeout=12,
        )
        if result.returncode or f"LOOKUP_MENU={expected}" not in result.stdout:
            raise RuntimeError(f"Lookup menu failed, private={private}: {result.stdout[-2000:]} {result.stderr[-1000:]}")


def inspect_media(cli_bin: Path, install_dir: Path, clip: Path, tmp: Path) -> None:
    """Both local metadata readers feed the same production subtitle and picture planner."""
    cmd = [str(cli_bin), "--dir", str(install_dir), "inspect", str(clip), "--display", "1920x1080", "--json"]
    result = subprocess.run([*cmd, "--metadata-source", "ffprobe"], capture_output=True, text=True, check=True, timeout=30)
    ffprobe = json.loads(result.stdout)
    assert ffprobe["metadata_source"] == "ffprobe", ffprobe
    assert ffprobe["width"] == 1280 and ffprobe["height"] == 720, ffprobe
    assert ffprobe["primary"] is not None, ffprobe
    if sys.platform != "win32":
        intended = tmp / "inspect #100% বাংলা.mkv"
        shutil.copyfile(clip, intended)
        uri = intended.as_uri()
        uri_cwd = tmp / "inspect-uri-cwd"
        uri_cwd.mkdir()
        decoy_media = tmp / "low_bpp_1080p.mkv"
        for local_uri in (uri, "file://localhost" + uri[7:], "file:" + uri[7:]):
            decoy = uri_cwd / local_uri
            decoy.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(decoy_media, decoy)
            result = subprocess.run([
                str(cli_bin), "--dir", str(install_dir), "inspect", local_uri,
                "--metadata-source", "ffprobe", "--json"
            ], cwd=uri_cwd, capture_output=True, text=True, check=True, timeout=30)
            inspected = json.loads(result.stdout)
            assert inspected["file"] == intended.name, (local_uri, inspected)
            for key in ("width", "height", "duration"):
                assert inspected[key] == ffprobe[key], (local_uri, key, inspected)
        relative_uri = "file:relative.mkv"
        shutil.copyfile(decoy_media, uri_cwd / relative_uri)
        for request, should_succeed in ((relative_uri, False), ("./" + relative_uri, True)):
            result = subprocess.run([
                str(cli_bin), "--dir", str(install_dir), "inspect", request,
                "--metadata-source", "ffprobe", "--json"
            ], cwd=uri_cwd, capture_output=True, text=True, timeout=30)
            inspected = json.loads(result.stdout)
            if should_succeed:
                assert result.returncode == 0 and inspected["file"] == relative_uri, inspected
                assert inspected["width"] == 1920 and inspected["height"] == 1080, inspected
            else:
                assert result.returncode != 0 and inspected["status"] == "error", inspected

        tools = tmp / "inspect-tools"
        tools.mkdir()
        mpv = shutil.which("mpv")
        assert mpv is not None
        (tools / "mpv").symlink_to(Path(mpv).resolve())
        env = os.environ.copy()
        env["PATH"] = str(tools)
        missing = subprocess.run([*cmd, "--metadata-source", "ffprobe"], env=env, capture_output=True, text=True, timeout=30)
        assert missing.returncode != 0 and "FFprobe not found" in json.loads(missing.stdout)["error"], missing
        result = subprocess.run([*cmd, "--metadata-source", "mpv"], env=env, capture_output=True, text=True, check=True, timeout=30)
        local = json.loads(result.stdout)
        assert local["metadata_source"] == "mpv", local
        for key in ("width", "height", "predicted_audio"):
            assert local[key] == ffprobe[key], (key, local, ffprobe)
        assert local["primary"]["stream"] == ffprobe["primary"]["stream"], (local, ffprobe)
        assert local["primary"]["language"] == ffprobe["primary"]["language"], (local, ffprobe)
        for label, primaries, transfer, matrix, expected in [
            ("sdr", 1, 1, 1, "geometric_candidate"),
            ("pq", 9, 16, 9, "excluded_source"),
            ("hlg", 9, 18, 9, "excluded_source"),
        ]:
            tagged = tmp / f"inspect-{label}.mkv"
            subprocess.run([
                "ffmpeg", "-v", "error", "-i", str(clip), "-map", "0:v:0",
                "-c", "copy", "-bsf:v",
                f"h264_metadata=colour_primaries={primaries}:transfer_characteristics={transfer}:matrix_coefficients={matrix}",
                str(tagged)
            ], check=True, timeout=20)
            for reader in ("ffprobe", "mpv"):
                result = subprocess.run([
                    str(cli_bin), "--dir", str(install_dir), "inspect", str(tagged),
                    "--display", "1920x1080", "--metadata-source", reader, "--json"
                ], capture_output=True, text=True, check=True, timeout=30)
                signal = json.loads(result.stdout)
                assert signal["shader_preflight"] == expected, (reader, label, signal)
                assert signal["source_transfer"] and signal["source_primaries"], signal
                if expected == "excluded_source":
                    assert signal["candidate_shaders"] == [], signal


def exercise_invalid_configuration(tmp: Path, plugin: Path, clip: Path) -> None:
    cfg = tmp / "invalid-config"
    cfg.mkdir()
    probe = tmp / "invalid-config.lua"
    probe.write_text("""local mp = require("mp")
local utils = require("mp.utils")
mp.add_timeout(2, function()
    local raw = mp.get_property_native("user-data/neon/state")
    local state = type(raw) == "string" and utils.parse_json(raw) or raw
    if type(state) == "table" and type(state.config_error) == "string" and state.tier == nil then
        print("CONFIG_REJECTED")
        mp.commandv("quit", "0")
    else
        print("Unexpected plugin state: " .. tostring(raw))
        mp.commandv("quit", "1")
    end
end)
""")
    for invalid in (None, "invalid = ["):
        source = cfg / "neon.toml"
        if invalid is not None:
            source.write_text(invalid)
        result = subprocess.run([
            "mpv", f"--config-dir={cfg}", f"--script={plugin}", f"--script={probe}",
            "--pause", "--vo=null", "--ao=null", "--no-resume-playback", str(clip),
        ], capture_output=True, text=True, timeout=10)
        assert result.returncode == 0 and "CONFIG_REJECTED" in result.stdout, result
        assert not (cfg / "neon-history.jsonl").exists()
        if invalid is not None:
            assert source.read_text() == invalid


def exercise_uninstall_active(cli_bin: Path, plugin_bin: Path, tmp: Path) -> None:
    if os.name != "posix":
        return
    install = tmp / "active-uninstall"
    seed_install(install, plugin_bin)
    ready, stop = tmp / "active.ready", tmp / "active.stop"
    driver = tmp / "active.lua"
    driver.write_text(r"""
local mp = require "mp"
local utils = require "mp.utils"
local ready, stop = os.getenv("NEON_ACTIVE_READY"), os.getenv("NEON_ACTIVE_STOP")
mp.add_periodic_timer(.05, function()
    local state = mp.get_property_native("user-data/neon/state")
    if state and state ~= "" and not utils.file_info(ready) then
        local out = assert(io.open(ready, "w")); out:close()
    end
    if utils.file_info(stop) then mp.commandv("quit", "0") end
end)
""", encoding="utf-8")
    history = install / "neon-history.jsonl"
    history.write_text("temporary fixture\n", encoding="utf-8")
    moments = install / "neon-moments.json"
    moments.write_text('{"version":1,"media":[]}', encoding="utf-8")
    cmd = [str(cli_bin), "--dir", str(install)]
    update = [*cmd, "update", "--offline"]
    rollback = [*cmd, "rollback", "--yes"]
    initial = run(update)
    assert initial.returncode == 0, initial.stdout + initial.stderr
    snapshots_before = sorted((install / "snapshots").iterdir())
    assert snapshots_before
    protected = [install / "neon.toml", install / "scripts" / plugin_bin.name,
                 install / ".neon-ownership.json", install / "mpv.conf",
                 install / "input.conf", install / "installed-versions.json", history, moments]
    before = [p.read_bytes() for p in protected]
    command = [*cmd, "uninstall", "--purge-user", "--yes"]
    clear_commands = [[*cmd, data, "clear", "--yes"] for data in ("history", "moments")]
    with subprocess.Popen([
        "mpv", f"--config-dir={install}", f"--script={driver}", "--vo=null", "--ao=null",
        "--idle=yes", "--term-status-msg="
    ], env=dict(os.environ, NEON_PRIVATE="1", NEON_OFFLINE="1",
                NEON_ACTIVE_READY=str(ready), NEON_ACTIVE_STOP=str(stop)),
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) as player:
        try:
            deadline = time.monotonic() + 12
            while not ready.exists() and player.poll() is None and time.monotonic() < deadline:
                time.sleep(.05)
            assert ready.exists(), "active player did not initialize"
            for mutation in (update, rollback, command):
                rejected = run(mutation)
                assert rejected.returncode != 0 and "Close all Neon player windows" in rejected.stdout + rejected.stderr, rejected
            assert sorted((install / "snapshots").iterdir()) == snapshots_before
            for clear in clear_commands:
                result = run(clear)
                assert result.returncode != 0 and "Close all Neon player windows" in result.stdout + result.stderr, result
            assert [p.read_bytes() for p in protected] == before
            assert player.poll() is None
            stop.touch()
            output, _ = player.communicate(timeout=12)
            assert player.returncode == 0, output
        finally:
            if player.poll() is None:
                player.kill()
                player.communicate(timeout=5)
    for mutation in (update, rollback, *clear_commands):
        result = run(mutation)
        assert result.returncode == 0, result.stdout + result.stderr
    assert not history.exists() and not moments.exists()
    result = run(command)
    assert result.returncode == 0, result.stdout + result.stderr
    assert not any(p.exists() for p in protected)
    print("Active private mpv session blocks update, rollback, uninstall and data clearing; closed player releases it")


def main() -> int:
    before = set(ROOT.iterdir())
    status = smoke()
    extra = set(ROOT.iterdir()) - before
    if extra:
        print("Unexpected root entries:", *sorted(extra), file=sys.stderr)
        return 1
    return status


def smoke() -> int:
    for tool in ("mpv", "ffmpeg", "ffprobe"):
        if shutil.which(tool) is None:
            print(f"error: required tool '{tool}' not found on PATH", file=sys.stderr)
            return 1

    cli_bin, plugin_bin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-e2e-") as td:
        tmp = Path(td)
        install_dir = tmp / "cfg"
        cfg_dir = config_root(install_dir)
        seed_install(install_dir, plugin_bin)
        exercise_uninstall_active(cli_bin, plugin_bin, tmp)

        res = run([str(cli_bin), "--dir", str(install_dir), "apply"])
        if res.returncode != 0:
            print(f"neon apply failed:\n{res.stdout}\n{res.stderr}", file=sys.stderr)
            return 1

        helper_lua = tmp / "neon_assert_helper.lua"
        helper_lua.write_text(LUA_ASSERT_HELPER, encoding="utf-8")

        clips = generate_synthetic_clips(tmp)
        if sys.platform != "win32":
            inspect_media(cli_bin, install_dir, next(path for path, label in clips if label == "dual_sub_anime"), tmp)

        exercise_lookup_menu(tmp, plugin_bin, clips[0][0])
        exercise_invalid_configuration(tmp, plugin_bin, clips[0][0])
        for clip, label in clips:
            mpv_res = run([
                "mpv",
                "--keep-open=no",
                "--autocreate-playlist=no",
                "--hwdec=no",
                "--save-position-on-quit=no",
                f"--config-dir={cfg_dir}",
                f"--script={helper_lua}",
                "--msg-level=cplayer=v",
                "--vo=null",
                "--ao=null",
                "--frames=20",
                "--idle=no",
                str(clip),
            ])
            combined = mpv_res.stdout + "\n" + mpv_res.stderr
            if mpv_res.returncode != 0:
                print(f"mpv failed on {clip.name} (rc={mpv_res.returncode}):\n{combined}", file=sys.stderr)
                return 1
            for bad in BAD_OUTPUT_MARKERS:
                if bad in combined:
                    print(f"Runtime error '{bad}' detected on {clip.name}:\n{combined}", file=sys.stderr)
                    return 1

            snaps = parse_telemetry_snapshots(combined)
            if not snaps:
                print(f"error: no user-data/neon/state JSON published for {clip.name}\n{combined}", file=sys.stderr)
                return 1

            # Pick the richest snapshot (after file-loaded / effective_bpp computed)
            loaded = [s for s in snaps if s.get("effective_bpp") is not None]
            state = loaded[-1] if loaded else snaps[-1]
            initial_state = loaded[0] if loaded else snaps[0]
            for req_key in ("tier", "content_kind", "deband", "dual_available", "idle_hub"):
                if req_key not in state:
                    print(f"error: missing '{req_key}' in telemetry for {clip.name}: {state}", file=sys.stderr)
                    return 1

            if label == "dual_sub_anime":
                if state.get("content_kind") != "anime":
                    print(f"error: expected content_kind='anime' on {clip.name}, got {state}", file=sys.stderr)
                    return 1
                if not any(s["subtitles"]["observed_ids"] == [1, 2] and
                           s["subtitles"]["visible"] == [True, True] and
                           s["subtitles"]["status"] == "applied" for s in loaded):
                    print(f"Dual track selection failed: {state['subtitles']}", file=sys.stderr)
                    return 1
                if state.get("dual_available") is not True:
                    print(f"error: expected dual_available=True on {clip.name}, got {state}", file=sys.stderr)
                    return 1
            if label == "dual_audio_anime":
                if state.get("content_kind") != "anime":
                    print(f"error: expected content_kind='anime' on {clip.name}, got {state}", file=sys.stderr)
                    return 1
            if label == "low_bpp_1080p":
                bpp = initial_state.get("effective_bpp")
                if bpp is None or bpp <= 0.0:
                    print(f"error: expected positive effective_bpp on {clip.name}, got {initial_state}", file=sys.stderr)
                    return 1
                if initial_state.get("deband") is not False:
                    print(f"error: expected deband=False on {clip.name}, got {initial_state}", file=sys.stderr)
                    return 1
                after_msgs = [s for s in loaded if s["generation"] == initial_state["generation"] and s.get("acoustics") == "night"]
                if not after_msgs or after_msgs[-1].get("deband") is not True:
                    print(f"error: expected neon-deband-toggle and neon-set-acoustics night to update telemetry on {clip.name}, got {snaps}", file=sys.stderr)
                    return 1

            print(
                f"E2E clip OK: {clip.name} -> content={state['content_kind']} "
                f"deband={state['deband']} bpp={state.get('effective_bpp')}"
            )

        launch = tmp / "launch.lua"
        launch.write_text("""
local mp = require "mp"
mp.register_event("file-loaded",function()
    local utils = require("mp.utils")
    local ticks = 0
    local timer
    timer = mp.add_periodic_timer(0.05,function()
        ticks = ticks + 1
        local state = utils.parse_json(mp.get_property_native("user-data/neon/state") or "{}")
        if not state.generation or state.generation == 0 or not state.subtitles then
            if ticks >= 60 then timer:kill(); mp.commandv("quit","2") end
            return
        end
        if state.subtitles.scope~="file" or mp.get_property_number("sid") then
            print("Unexpected launch selection",state.subtitles.scope,mp.get_property("sid"))
            timer:kill()
            return mp.commandv("quit","3")
        end
        if ticks >= 6 then
            timer:kill()
            print("OFF_OK")
            mp.commandv("quit")
        end
    end)
end)
""",encoding="utf-8")
        result=run(["mpv", "--sid=no", "--pause=yes", "--vo=null", "--ao=null","--hwdec=no",
                    f"--config-dir={cfg_dir}", f"--script={launch}", str(tmp / "dual_sub_anime.mkv")])
        if result.returncode or "OFF_OK" not in result.stdout:
            raise RuntimeError("Manual launch selection was lost: " + result.stdout[-400:])
        exercise_tools(tmp, cfg_dir, tmp / "dual_sub_anime.mkv")

        # Verify save-watch-history=no in user.conf prevents neon-history.jsonl creation.
        no_hist_root = tmp / "cfg_no_hist"
        no_hist_dir = config_root(no_hist_root)
        seed_install(no_hist_root, plugin_bin)
        res_nh = run([str(cli_bin), "--dir", str(no_hist_root), "apply"])
        if res_nh.returncode != 0:
            print(f"neon apply (no_hist) failed:\n{res_nh.stdout}\n{res_nh.stderr}", file=sys.stderr)
            return 1
        (no_hist_dir / "user.conf").write_text("save-watch-history=no\n", encoding="utf-8")
        nh_res = run([
            "mpv",
            "--keep-open=no",
            "--autocreate-playlist=no",
            "--hwdec=no",
            "--save-position-on-quit=no",
            f"--config-dir={no_hist_dir}",
            "--vo=null",
            "--ao=null",
            "--frames=15",
            "--idle=no",
            str(clips[0][0]),
        ])
        nh_combined = nh_res.stdout + "\n" + nh_res.stderr
        if nh_res.returncode != 0:
            print(f"mpv failed in save-watch-history=no check:\n{nh_combined}", file=sys.stderr)
            return 1
        for bad in BAD_OUTPUT_MARKERS:
            if bad in nh_combined:
                print(f"Runtime error '{bad}' detected in save-watch-history=no check:\n{nh_combined}", file=sys.stderr)
                return 1
        if (no_hist_dir / "neon-history.jsonl").exists():
            print("error: neon-history.jsonl was created despite save-watch-history=no", file=sys.stderr)
            return 1

        manifest = json.loads((ROOT / "manifest.json").read_text(encoding="utf-8"))
        lite_assets = [
            asset for asset in manifest.get("assets", []) if "lite" in asset.get("tiers", [])
        ]
        for kind, body in (("font", b"placeholder-font"), ("script", b"return {}\n")):
            asset = next((a for a in lite_assets if a.get("kind") == kind), None)
            if asset is None:
                print(f"error: no lite {kind} asset in manifest", file=sys.stderr)
                return 1
            dest = cfg_dir / asset["dest"]
            dest.unlink()
            missing_doc = run([str(cli_bin), "--dir", str(install_dir), "doctor", "--json"])
            checks = {c["component"]: c for c in json.loads(missing_doc.stdout)["checks"]}
            component = "fonts" if kind == "font" else "scripts"
            assert missing_doc.returncode != 0 and checks[component]["status"] == "FAIL", checks
            assert asset["dest"] in checks[component]["detail"], checks[component]
            dest.write_bytes(body)

        if sys.platform == "win32" and not (install_dir / "mpv.exe").is_file():
            mpv_src = shutil.which("mpv")
            if mpv_src:
                shutil.copy2(mpv_src, install_dir / "mpv.exe")

        doc_res = run([str(cli_bin), "--dir", str(install_dir), "doctor", "--json"])
        checks = {c["component"]: c for c in json.loads(doc_res.stdout)["checks"]}
        assert doc_res.returncode != 0, "Synthetic fixture must not claim release integrity"
        failures = {name for name, check in checks.items() if check["status"] == "FAIL"}
        assert failures == {"integrity"}, checks
        assert "missing integrity records" in checks["integrity"]["detail"], checks
        print("Structural checks passed; synthetic installation correctly rejected as unverified.")

    stray_state = ROOT / "neon-state.json"
    if stray_state.exists():
        print(f"error: stray {stray_state} was created in repo root during E2E test", file=sys.stderr)
        return 1

    print("E2E smoke passed: playback telemetry and diagnostic failure contracts verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
