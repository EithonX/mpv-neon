"""Check visibility, privacy and history edits with independent mpv processes."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from e2e_smoke import locate_binaries

DRIVER = r"""
local mp=require "mp"
local utils=require "mp.utils"
local mode=os.getenv("HISTORY_CASE")
local start=mp.get_time()
local sent=false
local sent_at
mp.add_periodic_timer(0.05,function()
    if mp.get_time()-start>5 then print("timeout",mode) mp.commandv("quit","1") return end
    local data=mp.get_property_native("user-data/neon/history")
    if not data then return end
    local items=utils.parse_json(data)
    if not items then return end
    if mode=="launch_resume" or mode=="normal_open" or mode=="private_launch" or mode=="checkpoint_resume" then
        local pos=mp.get_property_number("time-pos")
        if not pos or mp.get_property_bool("seeking") or mp.get_time()-start<0.6 then return end
        local target=mode=="checkpoint_resume" and tonumber(os.getenv("HISTORY_CHECKPOINT")) or (mode=="launch_resume" and 18 or 0)
        if math.abs(pos-target)>0.2 then
            print("Wrong launch position",mode,pos,target)
            mp.commandv("quit","1")
            return
        end
    elseif mode=="manual_saved" or mode=="manual_stale" then
        local pos=mp.get_property_number("time-pos")
        if not pos or mp.get_property_bool("seeking") then return end
        if not sent then
            local state=utils.parse_json(mp.get_property_native("user-data/neon/state","") or "")
            if not state or not state.generation or state.generation==0
                or tonumber(mp.get_property_native("user-data/neon/resume"))~=18 then return end
            package.path="ui/neon_ui/?.lua;"..package.path
            local pages=require "pages"
            if mode=="manual_stale" then
                local f=assert(io.open(os.getenv("HISTORY_FILE"),"w"))
                f:write(utils.format_json({path=mp.get_property("path"),time_pos=20,duration=40}).."\n")
                f:close()
            end
            for _,row in ipairs(pages.build_page("playback",state).items) do
                if row.label=="Saved position" then row.action(); sent,sent_at=true,mp.get_time(); break end
            end
            return
        end
        if mp.get_time()-sent_at<0.6 then return end
        local target=mode=="manual_saved" and 18 or 0
        if math.abs(pos-target)>0.2 then
            print("Wrong manual resume position",mode,pos,target)
            mp.commandv("quit","1")
            return
        end
        if mode=="manual_stale" and tonumber(mp.get_property_native("user-data/neon/resume"))~=20 then
            print("Stale manual resume row was not refreshed")
            mp.commandv("quit","1")
            return
        end
    elseif mode=="ui_resume" or mode=="ui_changed" or mode=="ui_stale" then
        if not sent then
            if not mp.get_property_bool("idle-active") or #items~=1 then return end
            package.path="ui/neon_ui/?.lua;"..package.path
            local widgets=require "widgets"
            local _,hits=widgets.render_idle_hub(items,1,1280,720,{})
            if mode=="ui_stale" then
                local f=assert(io.open(os.getenv("HISTORY_FILE"),"w"))
                f:write(utils.format_json({path=items[1].path,time_pos=20,duration=items[1].duration}).."\n")
                f:close()
            end
            hits[1].action()
            sent,sent_at=true,mp.get_time()
            return
        end
        if mp.get_time()-sent_at<0.6 then return end
        if mode=="ui_stale" then
            if not mp.get_property_bool("idle-active") then
                print("Stale history selection opened media")
                mp.commandv("quit","1")
                return
            end
        else
            local pos=mp.get_property_number("time-pos")
            if not pos or mp.get_property_bool("seeking") then return end
            local target=mode=="ui_resume" and 18 or 0
            if math.abs(pos-target)>0.2 then
                print("Wrong hub position",mode,pos,target)
                mp.commandv("quit","1")
                return
            end
        end
    elseif mode=="hidden" or mode=="private" or mode=="brief" then
        local resume=tonumber((mp.get_property_native("user-data/neon/resume")))
        if not resume or not mp.get_property_number("time-pos") then return end
        if #items~=0 or resume~=(mode=="private" and 0 or 18) then return end
        if mode=="hidden" then
            if not sent then
                sent=true
                mp.commandv("seek","27","absolute+exact")
                return
            end
            if math.abs(mp.get_property_number("time-pos",0)-27)>0.15 or mp.get_property_bool("seeking") then return end
            if mp.get_time()-start<1.25 then return end
        end
    elseif not sent then
        if not mp.get_property_bool("idle-active") or #items~=(mode=="remove" and 2 or 1) then return end
        sent=true
        if mode=="remove" then
            local e=items[1]
            mp.commandv("script-message","neon-history-forget",e.path,tostring(e.time_pos),tostring(e.duration))
        else
            mp.commandv("script-message","neon-history-forget","clear-confirmed")
        end
        return
    elseif #items~=(mode=="remove" and 1 or 0) then return end
    print("HISTORY_OK")
    mp.commandv("quit","0")
end)
"""

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    _, plugin = locate_binaries()
    driver = root / "history.lua"
    driver.write_text(DRIVER)
    clips = [root / f"Private sentinel {n}.mkv" for n in (1, 2)]
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                    "color=black:s=160x90:r=24:d=40", "-c:v", "ffv1", clips[0]], check=True)
    clips[1].write_bytes(clips[0].read_bytes())
    history = root / "neon-history.jsonl"
    initial = "".join(json.dumps(dict(path=str(p), time_pos=18, duration=40))+"\n" for p in clips)
    history.write_text(initial)
    for mode in ("private", "brief", "hidden", "remove", "clear"):
        show = "false" if mode in ("brief", "hidden") else "true"
        (root / "neon.toml").write_text(f"schema_version=2\n[ui]\nshow_recent={show}\n")
        media = [clips[0]] if mode in ("hidden", "private", "brief") else []
        result = subprocess.run([
            "mpv", f"--config-dir={root}", f"--script={driver}", f"--script={plugin}",
            "--idle=yes", "--vo=null", "--ao=null", "--pause", "--term-status-msg=", *media],
            capture_output=True, text=True, timeout=12,
            env=dict(os.environ, HISTORY_CASE=mode, NEON_OFFLINE="1",
                     NEON_PRIVATE="1" if mode == "private" else "0"))
        if result.returncode or "HISTORY_OK" not in result.stdout:
            raise SystemExit(result.stdout + result.stderr)
        if mode in ("private", "brief"):
            assert history.read_text() == initial
        elif mode == "hidden":
            assert abs(json.loads(history.read_text().splitlines()[-1])["time_pos"]-27) < 0.15
        elif mode == "remove":
            assert json.loads(history.read_text())["path"] == str(clips[1])
            assert all(p.exists() for p in clips)
        else:
            assert not history.exists()
    print("Private playback, hidden resume, remove and clear passed")

    changed = root / "Changed edition.mkv"
    subprocess.run(["ffmpeg","-v","error","-f","lavfi","-i","color=s=160x90:r=24:d=60",
                    "-c:v","ffv1",changed],check=True)
    (root / "neon.toml").write_text("schema_version=2\n")
    for mode in ("normal_open","launch_resume","private_launch","ui_resume","ui_changed","ui_stale","manual_saved","manual_stale"):
        clip = changed if mode=="ui_changed" else clips[0]
        record = dict(path=str(clip),time_pos=18,duration=40)
        history.write_text(json.dumps(record)+"\n")
        env=dict(os.environ,HISTORY_CASE=mode,HISTORY_FILE=str(history),NEON_OFFLINE="1",
                 NEON_PRIVATE="1" if mode=="private_launch" else "0")
        env.pop("NEON_HISTORY_RESUME", None)
        if mode in ("launch_resume","private_launch"):
            env["NEON_HISTORY_RESUME"]=json.dumps(record)
        media = [clip] if mode in ("normal_open","launch_resume","private_launch","manual_saved","manual_stale") else []
        result = subprocess.run([
            "mpv", f"--config-dir={root}", f"--script={driver}", f"--script={plugin}",
            "--idle=yes", "--vo=null", "--ao=null", "--pause", "--resume-playback=no",
            "--term-status-msg=", *media], env=env,capture_output=True,text=True,timeout=12)
        if result.returncode or "HISTORY_OK" not in result.stdout:
            raise SystemExit(mode+" failed\n"+result.stdout+result.stderr)
        print(mode,"passed")


    # A player killed without end-file/shutdown must leave a usable checkpoint.
    history.unlink()
    env = dict(os.environ, NEON_OFFLINE="1", NEON_PRIVATE="0")
    env.pop("NEON_HISTORY_RESUME", None)
    command = ["mpv", f"--config-dir={root}", f"--script={plugin}",
               "--vo=null", "--ao=null", "--resume-playback=no", "--term-status-msg=",
               str(changed)]
    with subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as player:
        try:
            deadline = time.monotonic() + 42
            checkpoint = None
            while time.monotonic() < deadline and player.poll() is None:
                if history.exists():
                    checkpoint = json.loads(history.read_text().splitlines()[-1])
                    break
                time.sleep(0.1)
            assert player.poll() is None, "Player exited before checkpoint"
            assert checkpoint and checkpoint["path"] == str(changed), "No active playback checkpoint"
            assert 5 < checkpoint["time_pos"] < checkpoint["duration"] - 5
        finally:
            if player.poll() is None:
                player.kill()
            player.wait(timeout=10)
    assert json.loads(history.read_text().splitlines()[-1]) == checkpoint
    env.update(HISTORY_CASE="checkpoint_resume", HISTORY_CHECKPOINT=str(checkpoint["time_pos"]),
               NEON_HISTORY_RESUME=json.dumps({key: checkpoint[key] for key in ("path", "time_pos", "duration")}))
    result = subprocess.run([
        *command[:-1], f"--script={driver}", "--pause", str(changed)
    ], env=env, capture_output=True, text=True, timeout=12)
    if result.returncode or "HISTORY_OK" not in result.stdout:
        raise SystemExit("Crash checkpoint resume failed\n" + result.stdout + result.stderr)
    print("Active checkpoint survived abrupt process termination and resumed")
