"""Run the production preview subprocess through mpv against a disposable range origin."""

import os
import re
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from e2e_smoke import ROOT

DRIVER = r"""
local mp = require "mp"
local path = os.getenv("TEST_PREVIEW_URL")
local values = {
    path=path, duration=6, seekable=true, ["demuxer-cache-duration"]=16,
    ["stream-open-filename"]="neonbuf://test", ["user-data/neon/pressure"]="Stable",
    ["user-data/neon/disk"]='{"metered":false,"ahead":4194304}'
}
for _,name in ipairs({"get_property","get_property_number","get_property_native","get_property_bool"}) do
    local original=mp[name]
    mp[name]=function(key,...)
        if values[key]~=nil then return values[key] end
        return original(key,...)
    end
end
local send, run = mp.commandv, mp.command_native_async
local frames, requests = 0, 0
mp.command_native_async = function(job,cb)
    requests = requests+1
    assert(not table.concat(job.args," "):find(path,1,true))
    return run(job,function(ok,result,err)
        if result and result.status~=0 then print(result.stderr) end
        cb(ok,result,err)
    end)
end
mp.commandv = function(name,...)
    if name~="overlay-add" then return send(name,...) end
    local _,x,_,file=...
    local f=assert(io.open(file,"rb"))
    local data=f:read("*a")
    f:close()
    assert(#data==256*144*4)
    local b,_,r=data:byte(1,3)
    assert(b>200 and r<40, "expected blue second scene")
    frames=frames+1
    if frames==1 then
        mp.add_timeout(0.05,function() send("script-message","thumb","4.1","81","20") end)
    elseif frames==2 then
        assert(x==81 and requests==1)
        print("PREVIEW_CAPTURE_OK")
        send("quit")
    end
    return true
end
dofile(os.getenv("TEST_ADAPTER"))
mp.register_event("file-loaded",function()
    mp.add_timeout(0.2,function() send("script-message","thumb","4","80","20") end)
end)
mp.add_timeout(7,function() send("quit","2") end)
"""


def main():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "neon.toml").write_text("schema_version=2\n")
        (root / "scripts").mkdir()
        (root / "scripts/.thumbfast-upstream.inc").write_text(
            'mp.register_script_message("thumb", function() error("unexpected local request") end)\n'
            'mp.register_script_message("clear", function() end)\n'
        )
        driver = root / "preview.lua"
        driver.write_text(DRIVER)
        movie = root / "test.mkv"
        subprocess.run([
            "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "color=red:s=320x180:d=3",
            "-f", "lavfi", "-i", "color=blue:s=320x180:d=3", "-filter_complex", "concat=n=2:v=1:a=0",
            "-c:v", "mpeg4", "-g", "12", movie,
        ], check=True, timeout=15)
        data = movie.read_bytes()

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                request = re.fullmatch(r"bytes=(\d+)-", self.headers.get("Range", ""))
                start = int(request[1]) if request else 0
                self.send_response(206 if request else 200)
                if request:
                    self.send_header("Content-Range", f"bytes {start}-{len(data)-1}/{len(data)}")
                self.send_header("Content-Length", str(len(data)-start))
                self.end_headers()
                self.wfile.write(data[start:])

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                env = dict(os.environ, NEON_ONLINE_PREVIEWS="1", NEON_PRIVATE="0", NEON_OFFLINE="0",
                           NEON_METERED="0", TEST_ADAPTER=str(ROOT / "crates/cli/src/thumbfast.lua"),
                           TEST_PREVIEW_URL=f"http://127.0.0.1:{server.server_port}/test.mkv")
                result = subprocess.run([
                    "mpv", f"--config-dir={root}", f"--script={driver}", "--pause", "--vo=null",
                    "--ao=null", "--term-status-msg=", movie,
                ], capture_output=True, text=True, timeout=12, env=env)
            finally:
                server.shutdown()
        if result.returncode or "PREVIEW_CAPTURE_OK" not in result.stdout:
            raise SystemExit(result.stdout + result.stderr)
        print("Remote frame and same-bucket reuse passed")


if __name__ == "__main__":
    main()
