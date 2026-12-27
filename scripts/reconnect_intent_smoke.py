"""Keep recovery armed after cached seeks and preserve changed playback intent."""
import os
import re
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from e2e_smoke import ROOT, locate_binaries

PROBE = r"""
local mp=require "mp"
local held=os.getenv("NEON_TEST_HELD")=="1"
local loaded,returns,returning,changed=0,0,false,false
local checkpoint,verified,verified_at=0,nil,nil
local started=mp.get_time()
local function fail(message)
    print("RECONNECT_INTENT_FAIL",message,loaded,returns,mp.get_property("time-pos"),
        mp.get_property("pause"),mp.get_property("speed"))
    mp.commandv("quit","1")
end
mp.register_event("file-loaded",function()
    loaded=loaded+1
    if loaded==1 then
        mp.set_property_number("speed",2)
        mp.set_property_bool("pause",false)
    elseif loaded>2 then fail("Repeated reconnect after successful recovery") end
end)
mp.register_event("end-file",function(e)
    if not held and loaded==1 and (e.reason=="eof" or e.reason=="error") and not changed then
        mp.add_timeout(.3,function()
            if loaded~=1 then return fail("No opportunity to change playback intent") end
            if not mp.set_property_number("speed",3) or not mp.set_property_bool("pause",true) then
                return fail("Playback intent change failed")
            end
            changed=true
        end)
    end
end)
mp.observe_property("eof-reached","bool",function(_,eof)
    if not held or not eof or loaded~=1 or returning or returns>=3 then return end
    returning=true
    returns=returns+1
    local target=math.max(.25,mp.get_property_number("time-pos",0)-2)
    mp.add_timeout(.75,function()
        if loaded~=1 or not mp.commandv("seek",tostring(target),"absolute+exact") then
            return fail("Cached seek failed")
        end
        mp.set_property_bool("pause",true)
        mp.add_timeout(returns==1 and 2.5 or .35,function()
            if loaded~=1 or mp.get_property_bool("eof-reached") or mp.get_property_bool("seeking")
                or math.abs(mp.get_property_number("time-pos",0)-target)>.25 then
                return fail("Recovery overrode a cached seek")
            end
            returning=false
            mp.set_property_bool("pause",false)
        end)
    end)
end)
mp.add_periodic_timer(.1,function()
    if mp.get_time()-started>25 then return fail("Recovery no longer armed") end
    local pos=mp.get_property_number("time-pos",0)
    if loaded==1 and not mp.get_property_bool("eof-reached") and not mp.get_property_bool("seeking")
        and pos>0 then checkpoint=pos end
    if loaded~=2 or pos<1 or mp.get_property_bool("seeking") then return end
    if not verified then
        if checkpoint<2 or math.abs(pos-checkpoint)>1.5 then return fail("Wrong resumed position") end
        if held then
            if returns~=3 or returning or mp.get_property_bool("pause") then
                return fail("Cached seek or playback intent lost")
            end
            print("RECONNECT_CACHE_OK");mp.commandv("quit");return
        end
        if not changed or not mp.get_property_bool("pause") or mp.get_property_number("speed")~=3 then
            return fail("Pause or speed lost during reconnect wait")
        end
        verified,verified_at=pos,mp.get_time()
    elseif mp.get_time()-verified_at>=.8 then
        if math.abs(pos-verified)>.1 or not mp.get_property_bool("pause") or mp.get_property_number("speed")~=3 then
            return fail("Playback unexpectedly restarted")
        end
        print("RECONNECT_INTENT_OK");mp.commandv("quit")
    end
end)
"""


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-reconnect-intent-") as tmp:
        root = Path(tmp)
        (root / "neon.toml").write_text("schema_version=2\n[cache]\ndisk_buffer=false\n", encoding="utf-8")
        clip = root / "stream.mkv"
        subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24:duration=45",
            "-c:v", "libx264", "-g", "24", "-preset", "ultrafast", "-threads", "1", str(clip),
        ], check=True, timeout=25)
        data = clip.read_bytes()
        starts = []

        class Origin(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                match = re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range", ""))
                start = int(match[1]) if match else 0
                if start == 0:
                    starts.append(start)
                self.send_response(206 if match else 200)
                if match:
                    self.send_header("Content-Range", f"bytes {start}-{len(data)-1}/{len(data)}")
                self.send_header("Content-Length", str(len(data)-start))
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Type", "video/x-matroska")
                self.end_headers()
                end = len(data)//5 if len(starts)==1 else len(data)
                try:
                    self.wfile.write(data[start:end])
                except (ConnectionResetError, BrokenPipeError):
                    pass

        driver = root / "probe.lua"
        driver.write_text(PROBE, encoding="utf-8")
        with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                for held, marker in [(True, "RECONNECT_CACHE_OK"), (False, "RECONNECT_INTENT_OK")]:
                    starts.clear()
                    result = subprocess.run([
                        "mpv", f"--config-dir={root}", f"--script={plugin}",
                        f"--script={ROOT / 'ui/neon_ui'}", f"--script={driver}", "--vo=null", "--ao=null",
                        "--pause", "--idle=yes", "--cache=yes", "--cache-pause=no", "--hwdec=no", "--ytdl=no",
                        "--stream-lavf-o=reconnect=0", "--keep-open=yes" if held else "--keep-open=no",
                        "--keep-open-pause=yes", "--term-status-msg=",
                        f"http://127.0.0.1:{server.server_port}/stream.mkv",
                    ], env=dict(os.environ, NEON_TEST_HELD=str(int(held)), NEON_LANGUAGE="en",
                                NEON_PRIVATE="1", NEON_OFFLINE="1"), capture_output=True, text=True, timeout=35)
                    output = result.stdout + result.stderr
                    if result.returncode or marker not in output or "Lua error" in output or len(starts)!=2:
                        raise RuntimeError(f"{len(starts)} media starts\n{output[-5000:]}")
            finally:
                server.shutdown()
        print("Three cached seeks preserve recovery; changed pause and speed survive reconnect")


if __name__ == "__main__":
    main()
