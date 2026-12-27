"""Exercise the shipping C plugin with a disposable HTTP origin."""

import json
import os
import re
import threading
import time
import subprocess
import tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from e2e_smoke import locate_binaries, BAD_OUTPUT_MARKERS

DRIVER = """
local mp=require "mp"
local utils=require "mp.utils"
local disk=os.getenv("TEST_DISK")=="yes"
local changed=os.getenv("TEST_CHANGED")=="1"
local sought=false
local manual=os.getenv("TEST_MANUAL_CACHE")=="1"
local disable=os.getenv("TEST_CACHE_DISABLE")=="1"
local disable_step=0
local seek_to
local changed_manual=false
local baseline={}
for _,key in ipairs({"cache-on-disk","demuxer-max-back-bytes","cache-secs"}) do
    baseline[key]=mp.get_property(key)
end
mp.register_event("file-loaded",function()
    local path=mp.get_property("path")
    local actual=mp.get_property("stream-open-filename","")
    print("LOADED",path,actual:sub(1,10),mp.get_property("file-size"),mp.get_property("duration"))
    assert(path:find("http://127.0.0.1:",1,true))
    assert((actual:find("neonbuf://",1,true)~=nil)==disk, "reader not as expected")
    assert(mp.get_property_bool("seekable"))
    if disk then assert(mp.get_property("cache")=="yes") end
    if changed or manual or disable then return end
    mp.commandv("seek","5","absolute+exact")
    sought=true
end)
mp.add_periodic_timer(0.1,function()
    local state=mp.get_property_native("user-data/neon/disk","")
    local info=utils.parse_json(state) or {}
    if disable then
        local telemetry=utils.parse_json(mp.get_property_native("user-data/neon/state","")) or {}
        if not telemetry.cache then return end
        if disable_step==0 and telemetry.cache.active and (not disk or (info.limit and not info.ram_only)) then
            mp.set_property("cache","no")
            disable_step=1
        elseif disable_step==1 and not telemetry.cache.active and (not disk or (info.ram_only and info.ahead==0)) then
            assert(mp.get_property("cache")=="no")
            for key,value in pairs(baseline) do assert(mp.get_property(key)==value,key.." was not restored") end
            local marker=assert(io.open(os.getenv("TEST_CACHE_MARKER"),"w"));marker:close()
            disable_step=2
        elseif disable_step==2 then
            if disk then
                local target=io.open(os.getenv("TEST_CACHE_TARGET"),"r")
                if not target then return end
                seek_to=assert(tonumber(target:read("*a")),"No previously uncached keyframe")
                target:close()
            else
                seek_to=mp.get_property_number("duration",14)-3
            end
            assert(mp.commandv("seek",tostring(seek_to),"absolute+exact"))
            mp.set_property_bool("pause",false)
            disable_step=3
        elseif disable_step==3 and not mp.get_property_bool("seeking")
            and mp.get_property_number("time-pos",0)>seek_to+.1 then
            assert(mp.get_property_number("time-pos",0)<seek_to+2,"Playback missed demanded seek")
            assert(mp.get_property("cache")=="no" and not telemetry.cache.active)
            assert(not disk or info.ram_only)
            print("BUFFER_OK cache disabled, playback continued")
            mp.commandv("quit")
        end
    elseif manual then
        local state=utils.parse_json(mp.get_property_native("user-data/neon/state","")) or {}
        if not state.cache then return end
        if not changed_manual and state.cache.active then
            mp.set_property_number("demuxer-max-bytes",8388608)
            changed_manual=true
        elseif changed_manual and not state.cache.active then
            assert(mp.get_property_number("demuxer-max-bytes")==8388608)
            for key,value in pairs(baseline) do
                assert(mp.get_property(key)==value,key.." was not restored")
            end
            print("BUFFER_OK manual cache preserved")
            mp.commandv("quit")
        end
    elseif changed and info.failed and info.reason=="identity" then
        print("BUFFER_OK",state)
        mp.commandv("quit")
    elseif sought and mp.get_property_number("time-pos",0)>5.1 and
        (not disk or (info.limit and info.limit<=1024 and info.hits>0 and not info.failed)) then
        print("BUFFER_OK",state)
        mp.commandv("quit")
    end
end)
mp.add_timeout(9,function() mp.commandv("quit","2") end)
"""
LIFECYCLE_DRIVER = """
local mp=require "mp"
local mode=os.getenv("TEST_STALL_MODE")
local started=false
mp.register_event("file-loaded",function()
    if mp.get_property("path","")==os.getenv("TEST_NEXT_URL") then
        assert(started)
        assert(mp.get_property("stream-open-filename",""):find("neonbuf://",1,true))
        print("BUFFER_NEXT_ACTIVE")
        mp.commandv("quit")
    end
end)
mp.add_periodic_timer(0.025,function()
    if started then return end
    local file=io.open(os.getenv("TEST_STALL_FILE"),"r")
    if not file then return end
    file:close()
    started=true
    print("BUFFER_STALL_OBSERVED")
    if mode=="active-switch" then
        mp.commandv("loadfile",os.getenv("TEST_NEXT_URL"),"replace")
    else
        mp.commandv("quit")
    end
end)
mp.add_timeout(12,function() mp.commandv("quit","2") end)
"""

MIB = 1 << 20


def exercise(root, plugin, clip, mode):
    data = clip.read_bytes()
    seen = []
    retries = []
    after_disable = []
    marker = root / "cache-disabled"
    marker.unlink(missing_ok=True)
    target_file = root / "cache-target"
    target_file.unlink(missing_ok=True)
    target = []
    stop_selector = threading.Event()
    ranges_lock = threading.Lock()

    keyframes = []
    end = 0
    if mode == "disk-disable":
        packets = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_packets",
            "-show_entries", "packet=pts_time,pos,flags", "-of", "json", str(clip),
        ], timeout=15))["packets"]
        keyframes = [(float(packet["pts_time"]), int(packet["pos"]))
                     for packet in packets if "K" in packet["flags"] and "pos" in packet]
        end = max(float(packet["pts_time"]) for packet in packets)
        assert keyframes and end > 7

    def select_uncached_keyframe():
        while not stop_selector.wait(.01):
            if not marker.exists():
                continue
            with ranges_lock:
                for pts, pos in reversed(keyframes):
                    if 4 < pts < end - 3 and not any(start <= pos < stop for start, stop, _, _ in seen):
                        target.append((pts, pos))
                        break
            temp = target_file.with_suffix(".tmp")
            temp.write_text(str(target[0][0] + .15) if target else "none")
            temp.replace(target_file)
            return

    class Origin(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            match = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
            start = int(match[1]) if match else 0
            stop = int(match[2]) + 1 if match and match[2] else len(data)
            stop = min(stop, len(data))
            with ranges_lock:
                seen.append(
                    (start, stop, self.headers.get("If-Range"), bool(match and match[2]))
                )
                if marker.exists():
                    after_disable.append((start, stop, bool(match and match[2])))
            if mode == "disk-disable" and not marker.exists():
                time.sleep(.04)
            if mode == "retry" and start:
                retries.append((start,time.monotonic()))
                if len(retries) <= 2:
                    self.send_response(503)
                    self.send_header("Retry-After","1")
                    self.send_header("Content-Length","0")
                    self.end_headers()
                    return
            self.send_response(206 if match else 200)
            if match:
                self.send_header(
                    "Content-Range", f"bytes {start}-{stop - 1}/{len(data)}"
                )
            self.send_header("Content-Length", str(stop - start))
            if mode != "weak":
                self.send_header(
                    "ETag", '"cut2"' if start and mode == "changed" else '"cut1"'
                )
            self.end_headers()
            try:
                self.wfile.write(data[start:stop])
            except (BrokenPipeError, ConnectionResetError):
                pass

    selector = None
    if mode == "disk-disable":
        selector = threading.Thread(target=select_uncached_keyframe, daemon=True)
        selector.start()
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/{clip.name}"
        if mode == "opaque":
            url=url.replace("/"+clip.name,"/p/"+("a"*128)+"/"+clip.name)
        if mode == "signed":
            url += "?sig=fixture"
        try:
            env = dict(
                os.environ,
                TMPDIR=str(root),
                NEON_DISK_BUFFER="0" if mode in {"disabled", "manual-cache", "manual-disable"} else "1",
                TEST_CACHE_DISABLE=str(int(mode in {"manual-disable", "disk-disable"})),
                TEST_CACHE_MARKER=str(marker),
                TEST_CACHE_TARGET=str(target_file),
                TEST_MANUAL_CACHE=str(int(mode=="manual-cache")),
                NEON_PRIVATE=str(int(mode == "private")),
                NEON_METERED=str(int(mode == "metered")),
                NEON_OFFLINE="0",
                TEST_CHANGED=str(int(mode == "changed")),
                TEST_DISK="yes" if mode in {"disk", "changed", "retry", "disk-disable"} else "no",
            )
            if mode == "configured":
                env.pop("NEON_DISK_BUFFER")
                env["TEST_DISK"] = "yes"
            result = subprocess.run(
                [
                    "mpv",
                    f"--config-dir={root}",
                    f"--script={plugin}",
                    f"--script={root / 'driver.lua'}",
                    *(
                        ["--http-header-fields=X-Mode: test"]
                        if mode == "headers"
                        else []
                    ),
                    *(["--idle=yes"] if mode == "changed" else []),
                    *(["--pause"] if mode == "disk-disable" else []),
                    "--vo=null",
                    "--ao=null",
                    "--hwdec=no",
                    "--ytdl=no",
                    "--term-status-msg=",
                    url,
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=14,
            )
        finally:
            server.shutdown()
            stop_selector.set()
            if selector is not None:
                selector.join(timeout=1)
    output = result.stdout + result.stderr
    if (
        result.returncode
        or "BUFFER_OK" not in output
        or any(m in output for m in BAD_OUTPUT_MARKERS)
    ):
        raise RuntimeError(f"{seen[:10]} {output[-1800:]}")
    if mode in {"disk", "configured", "changed", "retry", "disk-disable"}:
        assert len(seen) > 1
        for i, (start, stop, tag, bounded) in enumerate(seen):
            assert bounded and start % MIB == 0 and stop - start <= 4 * MIB
            assert tag == ('"cut1"' if i else None)
    elif mode == "weak":
        assert seen[0][3] and any(not r[3] for r in seen)
    else:
        assert not any(r[3] for r in seen)
    if mode == "disk-disable":
        assert target, f"No previously uncached keyframe; ranges={seen}"
        pts, pos = target[0]
        assert all(bounded and stop-start<=MIB for start,stop,bounded in after_disable), after_disable
        assert any(start <= pos < stop for start, stop, _ in after_disable), (pts, pos, after_disable)
    if mode == "retry":
        assert len(retries)>=3 and len({r[0] for r in retries[:3]})==1, retries
        assert all(retries[i+1][1]-retries[i][1]>=0.95 for i in range(2)), retries
    if mode=="changed":
        assert len(seen)==2, seen
    print(clip.suffix, mode, "passed", len(seen), flush=True)


def exercise_lifecycle(root, plugin, clip, mode):
    data = clip.read_bytes()
    assert len(data) > MIB, "Lifecycle fixture must extend beyond the first range"
    seen = []
    stalled_at = []
    release = threading.Event()
    marker = root / "range-stalled"
    marker.unlink(missing_ok=True)
    driver = root / "lifecycle.lua"
    driver.write_text(LIFECYCLE_DRIVER, encoding="utf8")

    class Origin(BaseHTTPRequestHandler):
        def setup(self):
            super().setup()
            self.connection.settimeout(3)

        def log_message(self, *args):
            pass

        def do_GET(self):
            match = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
            start = int(match[1]) if match else 0
            stop = min(int(match[2]) + 1 if match and match[2] else len(data), len(data))
            seen.append((self.path, start, stop, self.headers.get("If-Range"), bool(match and match[2])))
            self.send_response(206 if match else 200)
            if match:
                self.send_header("Content-Range", f"bytes {start}-{stop - 1}/{len(data)}")
            self.send_header("Content-Length", str(stop - start))
            self.send_header("ETag", '"fixture"')
            self.end_headers()
            try:
                if self.path == "/a.mkv" and (
                    start == 0 if mode == "first-quit" else start > 0
                ):
                    self.wfile.write(data[start:start + 1])
                    self.wfile.flush()
                    stalled_at.append(time.monotonic())
                    marker.touch()
                    release.wait(8)
                else:
                    self.wfile.write(data[start:stop])
            except (BrokenPipeError, ConnectionResetError, TimeoutError):
                pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        server.daemon_threads = False
        serving = threading.Thread(target=server.serve_forever)
        serving.start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            result = subprocess.run(
                [
                    "mpv", f"--config-dir={root}", f"--script={plugin}",
                    f"--script={driver}", "--vo=null", "--ao=null", "--hwdec=no",
                    "--ytdl=no", "--idle=yes", "--term-status-msg=", base + "/a.mkv",
                ],
                env=dict(
                    os.environ,
                    TMPDIR=str(root),
                    NEON_DISK_BUFFER="1", NEON_PRIVATE="0", NEON_METERED="0",
                    NEON_OFFLINE="0", TEST_STALL_MODE=mode,
                    TEST_STALL_FILE=str(marker), TEST_NEXT_URL=base + "/b.mkv",
                ),
                capture_output=True,
                text=True,
                timeout=14,
            )
            completed_at = time.monotonic()
        except subprocess.TimeoutExpired as error:
            raise RuntimeError(f"{mode}: {seen[:10]} {error.stdout!r} {error.stderr!r}") from error
        finally:
            release.set()
            server.shutdown()
            serving.join()
            marker.unlink(missing_ok=True)

    output = result.stdout + result.stderr
    if (
        result.returncode
        or "BUFFER_STALL_OBSERVED" not in output
        or not stalled_at
        or any(m in output for m in BAD_OUTPUT_MARKERS)
    ):
        raise RuntimeError(f"{mode}: {seen[:10]} {output[-1800:]}")
    assert seen[0] == ("/a.mkv", 0, MIB, None, True), seen
    elapsed = completed_at - stalled_at[0]
    # mpv can defer shutdown until its initial on-load hook returns.
    limit = 6.5 if mode == "first-quit" else 2.5
    assert elapsed < limit, (mode, elapsed, seen, output[-1800:])
    if mode == "active-switch":
        assert "BUFFER_NEXT_ACTIVE" in output, output
        next_requests = [request for request in seen if request[0] == "/b.mkv"]
        assert next_requests and next_requests[0] == ("/b.mkv", 0, MIB, None, True), seen
    else:
        assert not any(request[0] == "/b.mkv" for request in seen), seen
    print(mode, "passed", f"{elapsed:.3f}s", flush=True)


def main():
    _, plugin = locate_binaries()
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        (root / "driver.lua").write_text(DRIVER, encoding="utf8")
        (root / "neon.toml").write_text("schema_version=2\n", encoding="utf8")
        clip = root / "film.mkv"
        subprocess.run(
            [
                "ffmpeg",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=24:duration=14",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "24",
                clip,
            ],
            check=True,
            timeout=25,
        )
        for mode in (
            "disk",
            "retry",
            "changed",
            "private",
            "signed",
            "opaque",
            "weak",
            "metered",
            "headers",
        ):
            exercise(root, plugin, clip, mode)
        lifecycle_clip = root / "lifecycle.mkv"
        subprocess.run(
            [
                "ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                "testsrc2=size=640x360:rate=24:duration=25", "-c:v",
                "libx264", "-preset", "ultrafast", "-g", "24", lifecycle_clip,
            ],
            check=True,
            timeout=25,
        )
        uncached_clip = root / "uncached.mkv"
        subprocess.run(
            ["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
             "testsrc2=size=960x540:rate=24:duration=45", "-c:v", "libx264",
             "-preset", "ultrafast", "-g", "24", uncached_clip],
            check=True, timeout=25,
        )
        exercise(root, plugin, uncached_clip, "disk-disable")
        exercise(root, plugin, lifecycle_clip, "manual-disable")
        for mode in ("first-quit", "active-switch", "active-quit"):
            exercise_lifecycle(root, plugin, lifecycle_clip, mode)
        if os.name == "posix":
            import fcntl

            lease = root / f"neon-buffer-{os.geteuid()}" / "neon-buffer-v1.lock"
            with lease.open("r+b") as f:
                fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
                exercise(root, plugin, clip, "busy")
            assert not list(lease.parent.glob("*.tmp"))
        movie = clip.with_suffix(".mp4")
        subprocess.run(
            ["ffmpeg", "-v", "error", "-i", clip, "-c", "copy", movie],
            check=True,
            timeout=15,
        )
        (root / "neon.toml").write_text(
            "schema_version=2\n[cache]\ndisk_buffer=true\n", encoding="utf8"
        )
        exercise(root, plugin, movie, "configured")
        exercise(root, plugin, movie, "disabled")
        exercise(root, plugin, movie, "manual-cache")


if __name__ == "__main__":
    main()
