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
    elseif mode=="ui_resume" or mode=="ui_changed" or mode=="ui_stale" or mode=="ui_progress" or mode=="ui_restart" then
        if not sent then
            if not mp.get_property_bool("idle-active") or #items~=1 then return end
            package.path="ui/neon_ui/?.lua;"..package.path
            local widgets=require "widgets"
            local _,hits=widgets.render_idle_hub(items,1,1280,720,{})
            if mode=="ui_stale" or mode=="ui_progress" then
                local f=assert(io.open(os.getenv("HISTORY_FILE"),"w"))
                f:write(utils.format_json({path=items[1].path,time_pos=20,duration=items[1].duration,
                    record_id=items[1].record_id}).."\n")
                f:close()
            end
            if mode=="ui_restart" then
                local pages=require "pages"
                pages.recent=hits[1]
                pages.build_page("recent",{}).items[2].action()
            else hits[1].action() end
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
            local target=mode=="ui_progress" and 20 or (mode=="ui_resume" and 18 or 0)
            if math.abs(pos-target)>0.2 then
                print("Wrong hub position",mode,pos,target)
                mp.commandv("quit","1")
                return
            end
        end
    elseif mode=="explicit_optout" then
        local resume=tonumber((mp.get_property_native("user-data/neon/resume")))
        local pos=mp.get_property_number("time-pos")
        if not pos or mp.get_property_bool("seeking") or not resume then return end
        if #items~=0 or resume~=0 then
            print("Runtime opt-out exposed history",#items,resume);mp.commandv("quit","1");return
        end
        if not sent then
            if pos>.2 then print("Runtime opt-out resumed",pos);mp.commandv("quit","1");return end
            sent=true
            mp.set_property_number("volume",37)
            mp.commandv("seek","27","absolute+exact")
            return
        end
        if math.abs(pos-27)>.15 or mp.get_time()-start<1.25 then return end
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

    (root / "neon.toml").write_text("schema_version=2\n")
    record = dict(path=str(clips[0]), time_pos=18, duration=40)
    for option in ("--save-watch-history=no", "--save-position-on-quit=no"):
        history.write_text(initial)
        prefs = root / "neon-state.json"
        prefs.unlink(missing_ok=True)
        result = subprocess.run([
            "mpv", f"--config-dir={root}", f"--script={driver}", f"--script={plugin}",
            "--idle=yes", "--vo=null", "--ao=null", "--pause", "--resume-playback=no",
            "--term-status-msg=", option, clips[0]], capture_output=True, text=True, timeout=12,
            env=dict(os.environ, HISTORY_CASE="explicit_optout", NEON_OFFLINE="1", NEON_PRIVATE="0",
                     NEON_HISTORY_RESUME=json.dumps(record)))
        if result.returncode or "HISTORY_OK" not in result.stdout:
            raise SystemExit(option+" failed\n"+result.stdout+result.stderr)
        assert history.read_text() == initial, "Explicit runtime opt-out changed history"
        assert json.loads(prefs.read_text())["volume"] == 37, "History opt-out disabled volume preferences"
    print("Explicit native history and position opt-outs preserve unrelated preferences")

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


    for mode in ("ui_progress", "ui_restart"):
        record = dict(path=str(clips[0]), time_pos=18, duration=40, record_id="a" * 32)
        history.write_text(json.dumps(record)+"\n")
        env=dict(os.environ,HISTORY_CASE=mode,HISTORY_FILE=str(history),NEON_OFFLINE="1",NEON_PRIVATE="0")
        env.pop("NEON_HISTORY_RESUME", None)
        result = subprocess.run([
            "mpv", f"--config-dir={root}", f"--script={driver}", f"--script={plugin}",
            "--idle=yes", "--vo=null", "--ao=null", "--pause", "--resume-playback=no",
            "--term-status-msg="], env=env, capture_output=True, text=True, timeout=12)
        if result.returncode or "HISTORY_OK" not in result.stdout:
            raise SystemExit(mode+" failed\n"+result.stdout+result.stderr)
        if mode == "ui_restart":
            assert json.loads(history.read_text().splitlines()[-1])["time_pos"] == 0, "Restart restored old resume"
        print(mode, "passed")

    # A live player must not restore records cleared by an idle second player.
    record = dict(path=str(clips[0]), time_pos=18, duration=40, record_id="b" * 32)
    history.write_text(json.dumps(record)+"\n")
    ready, release = root / "ready", root / "release"
    live_driver = root / "live-history.lua"
    live_driver.write_text(r'''local mp=require "mp"
local sent=false
mp.add_periodic_timer(0.05,function()
    local pos=mp.get_property_number("time-pos")
    if not pos or mp.get_property_bool("seeking") or not mp.get_property_native("user-data/neon/resume") then return end
    if not sent then
        sent=true
        mp.commandv("seek","25","absolute+exact")
        return
    end
    if math.abs(pos-25)>0.2 then return end
    local f=assert(io.open(os.getenv("HISTORY_READY"),"w")); f:close()
    f=io.open(os.getenv("HISTORY_RELEASE"),"r")
    if f then f:close(); mp.commandv("quit","0") end
end)
''')
    common = ["mpv", f"--config-dir={root}", f"--script={plugin}",
              "--idle=yes", "--vo=null", "--ao=null", "--pause", "--resume-playback=no", "--term-status-msg="]
    env = dict(os.environ, NEON_OFFLINE="1", NEON_PRIVATE="0",
               HISTORY_READY=str(ready), HISTORY_RELEASE=str(release))
    env.pop("NEON_HISTORY_RESUME", None)
    with subprocess.Popen([*common, f"--script={live_driver}", str(clips[0])], env=env,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as player:
        try:
            deadline=time.monotonic()+8
            while not ready.exists() and player.poll() is None and time.monotonic()<deadline:
                time.sleep(0.05)
            assert ready.exists() and player.poll() is None, "Live player did not reach seek position"
            result=subprocess.run([*common, f"--script={driver}"], env=dict(env,HISTORY_CASE="clear"),
                                  capture_output=True, text=True, timeout=12)
            if result.returncode or "HISTORY_OK" not in result.stdout:
                raise SystemExit("Concurrent clear failed\n"+result.stdout+result.stderr)
            assert not history.exists(), "Other player did not clear history"
            release.touch()
            assert player.wait(timeout=8)==0
            assert not history.exists(), "Live player resurrected removed history"
        finally:
            if player.poll() is None: player.kill()
            player.wait(timeout=8)
    print("Concurrent clear survived live player exit")

    # The OS lock must not delay Neon handling EndFile; retry idle and final shutdown separately.
    if os.name == "posix":
        import fcntl

        contention_driver = root / "history-contention.lua"
        contention_driver.write_text(r'''local mp=require "mp"
local utils=require "mp.utils"
local function signal(name)
    local f=assert(io.open(os.getenv(name),"w")); f:close()
end
local function exists(name)
    local f=io.open(os.getenv(name),"r")
    if not f then return false end
    f:close(); return true
end
local generation
local stopped=false
mp.add_periodic_timer(0.02,function()
    local raw=mp.get_property_native("user-data/neon/state")
    local state=raw and utils.parse_json(raw)
    if not state or not state.generation or state.generation==0 then return end
    if not stopped then
        local pos=mp.get_property_number("time-pos")
        if not pos or math.abs(pos-20)>0.2 or mp.get_property_bool("seeking")
            or not mp.get_property_native("user-data/neon/resume") then return end
        signal("HISTORY_READY")
        if not exists("HISTORY_GO") then return end
        generation=state.generation
        stopped=true
        mp.commandv("stop")
    elseif state.generation~=generation then
        signal("HISTORY_STOPPED")
        if os.getenv("HISTORY_QUIT_NOW")=="1" or exists("HISTORY_RELEASE") then mp.commandv("quit","0") end
    end
end)
''')
        def wait_file(path, process, seconds):
            deadline = time.monotonic() + seconds
            while not path.exists() and process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.02)
            return path.exists()

        for quit_now in (False, True):
            history.unlink(missing_ok=True)
            markers = {key:root / key for key in ("HISTORY_READY","HISTORY_GO","HISTORY_STOPPED","HISTORY_RELEASE")}
            for path in markers.values(): path.unlink(missing_ok=True)
            contention_env = dict(env, **{key:str(path) for key,path in markers.items()},
                                  HISTORY_QUIT_NOW="1" if quit_now else "0")
            with subprocess.Popen([*common, f"--script={contention_driver}", "--start=20", str(clips[0])],
                                  env=contention_env, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL) as player:
                try:
                    assert wait_file(markers["HISTORY_READY"],player,8), "History player not initialized"
                    with open(root / "neon-history.jsonl.lock","a+b") as lock:
                        fcntl.flock(lock,fcntl.LOCK_EX)
                        markers["HISTORY_GO"].touch()
                        responsive = wait_file(markers["HISTORY_STOPPED"],player,1.5)
                        assert not history.exists(), "History wrote despite held external lock"
                        fcntl.flock(lock,fcntl.LOCK_UN)
                    assert responsive, "EndFile waited for external history lock"
                    if not quit_now:
                        assert wait_file(history,player,6), "Idle history retry did not write"
                        markers["HISTORY_RELEASE"].touch()
                    assert player.wait(timeout=8)==0
                    saved=json.loads(history.read_text().splitlines()[-1])
                    assert abs(saved["time_pos"]-20)<0.2, saved
                finally:
                    if player.poll() is None: player.kill()
                    player.wait(timeout=8)
        print("History lock contention stayed responsive and saved on idle retry and final shutdown")

    # A player killed without end-file/shutdown must leave a usable checkpoint.
    history.unlink(missing_ok=True)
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
