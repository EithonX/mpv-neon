"""Interrupt a local MKV response and verify playback resumes inside the same mpv process."""
import os
import re
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from e2e_smoke import BAD_OUTPUT_MARKERS, config_root, locate_binaries, seed_install

PROBE = """
local mp = require "mp"
local loaded, checkpoint, resumed = 0, 0, false
local searched, finishing = false, false
local queued = os.getenv("NEON_TEST_QUEUE") == "1"
local stop_after = os.getenv("NEON_TEST_STOP_AFTER") == "1"
local quick_switch = os.getenv("NEON_TEST_QUICK_SWITCH") == "1"
local switched=false
mp.observe_property("eof-reached","bool",function(_,eof)
    if quick_switch and eof and loaded==1 and not switched then
        if not mp.set_property_number("aid",1) or not mp.set_property_number("file-local-options/audio-delay",.05)
            or mp.get_property_number("aid")~=1 then
            print("Could not switch audio in held network file");mp.commandv("quit","10");return
        end
        switched=true
    end
end)
local waiting_for_stop=false
local entry
local initial_selected = false
local manual = os.getenv("NEON_TEST_MANUAL") == "1"
local interrupted_at, manual_dispatched, manual_started
if manual then
    local function schedule_retry()
        if loaded~=1 or interrupted_at then return end
        interrupted_at=mp.get_time()
        mp.add_timeout(.75,function()
            if loaded~=1 then return end
            manual_dispatched=true
            mp.commandv("keypress","Ctrl+Shift+r")
        end)
    end
    mp.observe_property("eof-reached","bool",function(_,eof)
        if eof then schedule_retry() end
    end)
    mp.register_event("end-file",function(e)
        if e.reason=="error" or e.reason=="eof" then schedule_retry() end
    end)
    mp.register_event("start-file",function()
        if manual_dispatched and not manual_started then
            manual_started=mp.get_time()-interrupted_at
        end
    end)
end
if os.getenv("NEON_TEST_DENIED") == "1" then
    mp.register_event("end-file",function(e)
        if e.reason=="error" then
            mp.add_timeout(7,function()
                if loaded==1 and mp.get_property_number("playlist-count")==3 then
                    print("DENIED_HELD")
                    mp.commandv("quit")
                else
                    mp.commandv("quit","6")
                end
            end)
        end
    end)
end
mp.observe_property("user-data/neon/search_results","native",function(_,raw)
    if type(raw)=="string" and raw:find("played") and raw:find("Satellite") then
        searched=true
    end
end)
mp.register_event("file-loaded",function()
    loaded = loaded + 1
    if queued then
        local id = mp.get_property_native("playlist/1/id")
        if loaded==1 then entry=id end
        if entry~=id or mp.get_property_number("playlist-pos")~=(loaded==3 and 2 or 1) then
            print("Unexpected queue position",loaded,mp.get_property("playlist-pos"))
            return mp.commandv("quit","5")
        end
        if loaded==3 and finishing then
            print("QUEUE_RECOVERED")
            return mp.commandv("quit")
        end
    end
    if loaded==1 then
        mp.add_timeout(0.3,function()
            local state=require("mp.utils").parse_json(mp.get_property_native("user-data/neon/state"))
            mp.set_property_number("speed",1.35)
            mp.set_property_number("aid",2)
            mp.set_property_number("audio-delay",-0.125)
            mp.set_property_number("sub-delay",0.15)
            mp.set_property_number("secondary-sub-delay",-0.25)
            mp.commandv("script-message","neon-select-sub","sid","2",tostring(state.generation))
        end)
    end
    print("LOAD",loaded,mp.get_property("seekable"),mp.get_property("duration"))
end)
mp.add_periodic_timer(0.2,function()
    if waiting_for_stop then
        if loaded~=2 then
            print("Stop-after advanced to next item after reconnect")
            mp.commandv("quit","8")
        elseif mp.get_property_bool("eof-reached") and mp.get_property_bool("pause") then
            print("STOP_AFTER_RECOVERED")
            mp.commandv("quit")
        end
        return
    end
    if finishing then return end
    local pos=mp.get_property_number("time-pos",0)
    if loaded==1 and not initial_selected then
        local raw=mp.get_property_native("user-data/neon/state")
        local state=raw and require("mp.utils").parse_json(raw)
        if mp.get_property_number("sid")~=2 or not state or state.subtitles.scope~="file" then return end
        initial_selected=true
        if stop_after then mp.commandv("script-message","neon-stop-after") end
        mp.set_property_bool("pause",false)
    end
    if loaded==1 and pos>0 then checkpoint=pos end
    if loaded==2 and pos>0 and not resumed then
        if not initial_selected or checkpoint < 1 or math.abs(pos-checkpoint)>1 then
            print("Incorrect seek",checkpoint,pos)
            mp.commandv("quit","2")
        end
        resumed=true
    end
    if quick_switch and loaded==2 and resumed and not mp.get_property_bool("seeking") then
        if not switched then print("Quick switch not exercised");return mp.commandv("quit","10") end
        if mp.get_property_number("aid")~=1 or math.abs(mp.get_property_number("audio-delay",0)-.05)>.001 then
            print("Quick switch not restored",mp.get_property("aid"),mp.get_property("audio-delay"))
            return mp.commandv("quit","10")
        end
        print("QUICK_SWITCH_RECOVERED")
        return mp.commandv("quit")
    end
    if loaded==2 and resumed and pos>5 and mp.get_property_number("sid")~=2 then
        print("Manual selection lost",mp.get_property_native("user-data/neon/state"))
        mp.commandv("quit","3")
        return
    end
    if loaded==2 and resumed and pos>5 and not searched then
        mp.commandv("script-message","neon-sub-search","Satellite","sid")
    end
    if loaded==2 and resumed and pos>5 and searched then
        if math.abs(mp.get_property_number("speed")-1.35)>0.001 or mp.get_property_number("aid")~=(quick_switch and 1 or 2)
            or math.abs(mp.get_property_number("audio-delay")-(quick_switch and .05 or -.125))>0.001
            or math.abs(mp.get_property_number("sub-delay")-0.15)>0.001
            or math.abs(mp.get_property_number("secondary-sub-delay")+0.25)>0.001 then
            print("Stream sync or audio selection lost")
            mp.commandv("quit","4")
            return
        end
        if queued then
            if stop_after then
                if mp.get_property("keep-open")~="always" or mp.get_property("keep-open-pause")~="yes" then
                    print("Stop-after option ownership lost during reconnect")
                    return mp.commandv("quit","8")
                end
                waiting_for_stop=true
            else
                finishing=true
            end
            return mp.commandv("seek","28","absolute+exact")
        end
        if manual then
            if not manual_started or manual_started>=1.8 then
                print("Manual retry did not preempt automatic delay",manual_started)
                return mp.commandv("quit","7")
            end
            if quick_switch and not switched then print("Quick switch not exercised");return mp.commandv("quit","10") end
            print("MANUAL_RETRY_RECOVERED")
        else
            print("RECOVERED")
        end
        mp.commandv("quit")
    end
end)
mp.add_timeout(23,function() mp.commandv("quit", "1") end)
"""


SLEEP_RECOVERY_PROBE = """
local mp=require "mp"
local loaded,phase,armed,at=0,"waiting",nil,nil
local function key(k) mp.commandv("keypress",k) end
local function menu_bound()
    for _,b in ipairs(mp.get_property_native("input-bindings") or {}) do
        if b.priority>=0 and b.cmd and b.cmd:find("neon-menu-enter",1,true) then return true end
    end
    return false
end
local function fail(msg)
    print("SLEEP_RECOVERY_FAIL",msg,phase,loaded,mp.get_property("pause"),mp.get_property("time-pos"))
    mp.commandv("quit","9")
end
mp.register_event("file-loaded",function()
    loaded=loaded+1
    if loaded==1 then
        mp.commandv("script-message","neon-menu-open-standalone","sleep_timer")
        phase="menu"
    elseif loaded==2 then
        phase="resumed"
    else fail("advanced to another item") end
end)
local function type_minutes()
    local strokes={"END","Ctrl+u","1","ENTER"}
    local function send(i)
        if not mp.get_property_bool("user-data/mpv/console/open") then return fail("console closed before timer entry") end
        key(strokes[i])
        if i<#strokes then mp.add_timeout(.08,function() send(i+1) end)
        else phase="waiting_for_entry" end
    end
    phase="typing";send(1)
end
local started=mp.get_time()
local timer
timer=mp.add_periodic_timer(.1,function()
    if mp.get_time()-started>82 then timer:kill();fail("timeout");return end
    if phase=="menu" and menu_bound() then
        key("END");key("ENTER");phase="input"
    elseif phase=="input" and mp.get_property_bool("user-data/mpv/console/open") then
        type_minutes()
    elseif phase=="waiting_for_entry" and not mp.get_property_bool("user-data/mpv/console/open") then
        armed=mp.get_time()
        mp.set_property_bool("pause",false)
        phase="interruption"
    elseif phase=="interruption" and mp.get_time()-armed>=62 then
        if loaded~=1 then timer:kill();fail("retried before sleep expired");return end
        phase="retry"
        mp.commandv("script-message","neon-retry")
    elseif phase=="resumed" and not mp.get_property_bool("seeking") and mp.get_property_number("time-pos",0)>1 then
        if not mp.get_property_bool("pause") or mp.get_property_number("playlist-playing-pos")~=1 then
            timer:kill();fail("sleep timer did not keep reconnect paused");return
        end
        at=mp.get_property_number("time-pos");phase="confirm";armed=mp.get_time()
    elseif phase=="confirm" and mp.get_time()-armed>=1 then
        if not mp.get_property_bool("pause") or math.abs(mp.get_property_number("time-pos",0)-at)>.1 then
            timer:kill();fail("playback moved after sleep expiry");return
        end
        timer:kill();print("SLEEP_RECOVERY_OK");mp.commandv("quit")
    end
end)
"""


STALL_PROBE = """
local mp = require "mp"
local held = false
mp.observe_property("paused-for-cache", "bool", function(_, value)
    if value then held=true end
end)
mp.add_periodic_timer(0.1, function()
    local wait = mp.get_property_number("cache-pause-wait",0)
    if held and wait>=3.9 and not mp.get_property_bool("paused-for-cache")
        and mp.get_property_number("time-pos",0)>5 then
        print("REBUFFER_OK")
        mp.commandv("quit")
    end
end)
mp.add_timeout(14, function()
    print("STALL_TIMEOUT",held,mp.get_property("cache-pause-wait"),mp.get_property("time-pos"))
    mp.commandv("quit","1")
end)
"""


def exercise_stall(root, cfg, data):
    helper = root / "stall.lua"
    helper.write_text(STALL_PROBE, encoding="utf-8")

    class SlowOrigin(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Content-Type", "video/x-matroska")
            self.end_headers()
            cut = len(data) // 7
            try:
                self.wfile.write(data[:cut])
                self.wfile.flush()
                time.sleep(7)
                self.wfile.write(data[cut:])
            except (ConnectionResetError, BrokenPipeError):
                pass

    with ThreadingHTTPServer(("127.0.0.1", 0), SlowOrigin) as server:
        task = threading.Thread(target=server.serve_forever, daemon=True)
        task.start()
        try:
            result = subprocess.run([
                "mpv", f"--config-dir={cfg}", f"--script={helper}", "--vo=null",
                "--ao=null", "--hwdec=no", "--ytdl=no", "--term-status-msg=",
                f"http://127.0.0.1:{server.server_port}/stall.mkv",
            ], env={**os.environ, "NEON_PRIVATE": "1"}, timeout=20,
                capture_output=True, text=True)
        finally:
            server.shutdown()
            task.join()
    output = result.stdout + result.stderr
    if result.returncode or "REBUFFER_OK" not in output or any(m in output for m in BAD_OUTPUT_MARKERS):
        raise RuntimeError(output[-1800:])
    print("Rebuffer after a seven-second stall passed")


def main():
    cli, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-stream-") as td:
        root = Path(td)
        install_dir = root / "cfg"
        cfg = config_root(install_dir)
        seed_install(install_dir, plugin)
        subprocess.run([cli, "--dir", install_dir, "apply"], check=True)
        clip = root / "stream.mkv"
        captions = root / "captions.srt"
        captions.write_text("1\n00:00:04,000 --> 00:00:05,000\nSatellite\n", encoding="utf-8")
        signs = root / "signs.srt"
        signs.write_text("1\n00:00:04,000 --> 00:00:05,000\nSign\n", encoding="utf-8")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "testsrc2=size=320x180:rate=24:duration=30",
                        "-i", signs, "-i", captions,
                        "-f", "lavfi", "-i", "sine=frequency=440:duration=30",
                        "-f", "lavfi", "-i", "sine=frequency=880:duration=30",
                        "-map", "0:v", "-map", "1:s", "-map", "2:s", "-map", "3:a", "-map", "4:a",
                        "-c:a", "aac", "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=jpn",
                        "-c:s", "srt", "-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=Signs",
                        "-metadata:s:s:1", "language=spa", "-metadata:s:s:1", "title=Castilian",
                        "-c:v", "libx264", "-g", "24", "-preset", "ultrafast", clip],
                       check=True, timeout=30)
        data = clip.read_bytes()
        exercise_stall(root, cfg, data)
        starts = []
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                match = re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range", ""))
                start = int(match[1]) if match else 0
                if start == 0:
                    starts.append(start)
                    if queued and len(starts)==2:
                        self.send_error(403 if denied else 503)
                        return
                self.send_response(206 if match else 200)
                if match:
                    self.send_header("Content-Range", f"bytes {start}-{len(data)-1}/{len(data)}")
                self.send_header("Content-Length", str(len(data) - start))
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Type", "video/x-matroska")
                self.end_headers()
                cut = len(data) // 8 if len(starts) == 1 else len(data)
                try:
                    self.wfile.write(data[start:cut])
                except (ConnectionResetError, BrokenPipeError):
                    pass

        helper = root / "probe.lua"
        helper.write_text(PROBE, encoding="utf-8")
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                url = f"http://127.0.0.1:{server.server_port}/stream.mkv?sig=fixture"
                for queued, denied, stop_after, quick_switch in ((True,True,False,False),(True,False,False,False),
                    (False,False,False,False),(True,False,True,False),(False,False,False,True)):
                    starts.clear()
                    files = ["--playlist-start=1", clip, url, clip] if queued else [url]
                    run = subprocess.run([
                        "mpv", f"--config-dir={cfg}", f"--script={helper}",
                        "--vo=null", "--ao=null", "--hwdec=no", "--ytdl=no", "--pause",
                        "--stream-lavf-o=reconnect=0", "--cache-pause=no", "--term-status-msg=",
                        *files,
                    ], env={**os.environ, "NEON_PRIVATE": "1", "NEON_TEST_QUEUE": str(int(queued)),
                            "NEON_TEST_DENIED": str(int(denied)),
                            "NEON_TEST_MANUAL": str(int(not queued)), "NEON_TEST_STOP_AFTER":str(int(stop_after)), "NEON_TEST_QUICK_SWITCH":str(int(quick_switch))},
                        timeout=30, capture_output=True, text=True)
                    output = run.stdout + run.stderr
                    marker = "QUEUE_RECOVERED" if queued else "MANUAL_RETRY_RECOVERED"
                    if stop_after:
                        marker = "STOP_AFTER_RECOVERED"
                    if quick_switch:
                        marker = "QUICK_SWITCH_RECOVERED"
                    if denied:
                        marker = "DENIED_HELD"
                        if len(starts) != 2:
                            raise RuntimeError(f"Retried denied request ({len(starts)} starts) {output[-1500:]}")
                    if run.returncode or marker not in output or any(m in output for m in BAD_OUTPUT_MARKERS):
                        raise RuntimeError(output[-3000:])
                    print(marker)
                queued, denied = True, True
                starts.clear()
                sleep_helper=root/"sleep_recovery.lua"
                sleep_helper.write_text(SLEEP_RECOVERY_PROBE, encoding="utf-8")
                run=subprocess.run([
                    "mpv",f"--config-dir={cfg}",f"--script={sleep_helper}","--vo=null","--ao=null",
                    "--hwdec=no","--ytdl=no","--pause","--stream-lavf-o=reconnect=0","--cache-pause=no",
                    "--term-status-msg=","--playlist-start=1",clip,url,clip,
                ], env={**os.environ,"NEON_PRIVATE":"1","NEON_LANGUAGE":"en"},
                    timeout=90,capture_output=True,text=True)
                output=run.stdout+run.stderr
                if run.returncode or "SLEEP_RECOVERY_OK" not in output or any(m in output for m in BAD_OUTPUT_MARKERS):
                    raise RuntimeError(output[-3000:])
                print("Sleep timer expired during interrupted playback; manual reconnect remained paused")
            finally:
                server.shutdown()
        if (cfg / "neon-history.jsonl").exists() or (cfg / "neon-state.json").exists():
            raise RuntimeError("Private session wrote persistent data")
        print("Single-process recovery and private history passed")


if __name__ == "__main__":
    main()
