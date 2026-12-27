"""Measure actual rendered mpv OSD pixels on paused black video without a display."""
import ctypes as C
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from e2e_smoke import locate_binaries

ROOT = Path(__file__).resolve().parent.parent
P = C.c_void_p
W, H = 640, 360


class Param(C.Structure):
    _fields_ = [("type", C.c_int), ("data", P)]


class Player:
    def __init__(self, config):
        # The Linux mpv package includes libmpv 2 and its software render API.
        self.lib = C.CDLL(os.environ.get("NEON_LIBMPV", "libmpv.so.2"), mode=C.RTLD_GLOBAL)
        self.create = self.fn("mpv_create", P)
        self.option = self.fn("mpv_set_option_string", C.c_int, P, C.c_char_p, C.c_char_p)
        self.init = self.fn("mpv_initialize", C.c_int, P)
        self.cmd = self.fn("mpv_command", C.c_int, P, C.POINTER(C.c_char_p))
        self.get = self.fn("mpv_get_property_string", P, P, C.c_char_p)
        self.free = self.fn("mpv_free", None, P)
        self.wait = self.fn("mpv_wait_event", P, P, C.c_double)
        self.destroy = self.fn("mpv_terminate_destroy", None, P)
        self.rcreate = self.fn("mpv_render_context_create", C.c_int, C.POINTER(P), P, C.POINTER(Param))
        self.render = self.fn("mpv_render_context_render", C.c_int, P, C.POINTER(Param))
        self.update = self.fn("mpv_render_context_update", C.c_uint64, P)
        self.rfree = self.fn("mpv_render_context_free", None, P)
        self.handle = self.create()
        self.context = P()
        assert self.handle
        try:
            # Don't start a native window or hardware renderer. Load shipping code
            # explicitly, retaining the real typed config directory.
            for k, v in {
                "config": "no", "config-dir": str(config), "vo": "libmpv",
                "ao": "null", "hwdec": "no", "pause": "yes", "idle": "yes",
                "ytdl": "no", "osd-font": "DejaVu Sans", "osd-font-size": "28",
                "osd-level": "1", "load-scripts": "no", "input-default-bindings": "yes",
                "input-conf": str(config / "input.conf"),
            }.items():
                self.check(self.option(self.handle, k.encode(), v.encode()), k)
            self.check(self.init(self.handle), "initialize")
            self.api = C.create_string_buffer(b"sw")
            self.check(self.rcreate(C.byref(self.context), self.handle,
                                    (Param * 2)(Param(1, C.cast(self.api, P)), Param(0, None))), "software render")
            self.resize(W, H)
        except BaseException:
            self.close()
            raise

    def resize(self, width, height):
        self.width, self.height = width, height
        self.size = (C.c_int * 2)(width, height)
        self.format = C.create_string_buffer(b"rgb0")
        self.stride = C.c_size_t(width * 4)
        self.surface = C.create_string_buffer(width * height * 4 + 64)
        self.pixels = (C.addressof(self.surface) + 63) & ~63
        self.nonblock = C.c_int(0)
        self.params = (Param * 6)(
            Param(17, C.cast(self.size, P)), Param(18, C.cast(self.format, P)),
            Param(19, C.cast(C.byref(self.stride), P)), Param(20, self.pixels),
            Param(12, C.cast(C.byref(self.nonblock), P)), Param(0, None),
        )

    def fn(self, name, restype, *args):
        func = getattr(self.lib, name)
        func.restype, func.argtypes = restype, args
        return func

    @staticmethod
    def check(rc, action):
        if rc < 0:
            raise RuntimeError(f"{action}: mpv error {rc}")

    def command(self, *args):
        argv = (C.c_char_p * (len(args) + 1))(*(str(arg).encode() for arg in args), None)
        self.check(self.cmd(self.handle, argv), args[0])

    def prop(self, key):
        value = self.get(self.handle, key.encode())
        if not value:
            return None
        try:
            return C.string_at(value).decode(errors="replace")
        finally:
            self.free(value)

    def pixels_rgb0(self):
        self.wait(self.handle, 0)
        self.update(self.context)
        self.check(self.render(self.context, self.params), "render")
        return C.string_at(self.pixels, self.width * self.height * 4)

    def frame(self):
        data = self.pixels_rgb0()
        # The fourth byte is undefined in rgb0; compare RGB only.
        return sum(1 for i in range(0, len(data), 4) if
                   data[i] > 120 and data[i + 1] > 120 and data[i + 2] > 120)

    def snapshot(self, name):
        data = self.pixels_rgb0()
        out = ROOT / "target/neon-ui"
        out.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pixel_format", "rgb0",
             "-video_size", f"{self.width}x{self.height}", "-i", "-", "-frames:v", "1",
             "-threads", "1", out / f"{name}.png"],
            input=data, check=True, timeout=10,
        )
        return data

    def panel_pixels(self, data, box):
        x0, y0, x1, y1 = box
        return sum(max(data[i:i+3]) > 10 for y in range(y0, y1) for x in range(x0, x1)
                   for i in ((y*self.width+x)*4,))

    def until(self, predicate, seconds, context):
        deadline = time.monotonic() + seconds
        last = 0
        while time.monotonic() < deadline:
            last = self.frame()
            if predicate(last):
                return last
            time.sleep(.04)
        raise AssertionError(f"{context}: last visible pixels={last}; path={self.prop('path')}")

    def settle(self, seconds):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            self.frame()
            time.sleep(.04)

    def transient(self, name, action, deadline=2.7):
        self.until(lambda n: n < 10, 4, f"{name}: prior notice did not clear")
        action()
        peak = self.until(lambda n: n > 35, 1.5, f"{name}: notice never appeared")
        self.until(lambda n: n < 10, deadline, f"{name}: notice remained")
        self.settle(.2)
        assert self.frame() < 10, f"{name}: notice reappeared"
        print(f"{name}: rendered {peak} bright pixels, then cleared", flush=True)

    def close(self):
        if self.context:
            self.rfree(self.context)
            self.context = P()
        if self.handle:
            self.destroy(self.handle)
            self.handle = None


def main():
    cli, plugin = locate_binaries()
    os.environ["NEON_PRIVATE"] = "1"
    os.environ["NEON_OFFLINE"] = "1"
    os.environ["NEON_LANGUAGE"] = "en"
    with tempfile.TemporaryDirectory(prefix="neon-render-osd-") as tmp:
        cfg = Path(tmp)
        settings = "schema_version=2\n[hardware]\ntier='lite'\n"
        (cfg / "neon.toml").write_text(settings)
        (cfg / "target-settings.toml").write_text(settings)
        subprocess.run([cli, "compile-bundle", cfg], check=True, capture_output=True, timeout=15)
        ui = cfg / "neon_ui"
        shutil.copytree(ROOT / "ui/neon_ui", ui)
        media = cfg / "Black fixture.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "color=c=black:s=640x360:r=24:d=20", "-f", "lavfi", "-i",
                        "anullsrc=d=20", "-c:v", "mpeg4", "-c:a", "aac", media],
                       check=True, timeout=30)
        driver = cfg / "notice_probe.lua"
        driver.write_text(r"""local mp=require 'mp'
package.path=os.getenv('NEON_TEST_OSD_UI')..'/?.lua;'..package.path
local R=require 'renderer'
for _,sample in ipairs({[[C:\New\home\name.mkv]], [[Title {\fs90} next]], "A\nB\tC\rD"}) do
    local flattened=sample:gsub("[%z\1-\31\127]"," ")
    assert(R.ass_escape(sample)==mp.command_native({"escape-ass",flattened}),"OSD text escaping diverges from mpv")
end
mp.set_property("user-data/neon-test/escape-ass","verified")
mp.register_script_message('neon-test-invalid-notice',function()
    R.notice('Invalid duration guard',1400)
end)
""")
        os.environ["NEON_TEST_OSD_UI"] = str(ui)
        p = Player(cfg)
        try:
            p.command("load-script", ui)
            p.command("load-script", plugin)
            p.command("load-script", driver)
            p.command("loadfile", media)
            p.until(lambda n: p.prop("vo-configured") == "yes"
                    and p.prop("idle-active") == "no" and p.prop("user-data/neon/state") is not None,
                    6, "player did not configure")
            p.settle(1.2)
            assert p.prop("user-data/neon-test/escape-ass") in ("verified", '"verified"'), "native ASS text parity did not run"
            assert p.prop("pause") == "yes", "fixture must stay paused"
            message = lambda *args: p.command("script-message", *args)
            p.transient("locked notice", lambda: message("neon-lock-controls"))
            p.transient("released lock notice", lambda: message("neon-lock-controls"))
            p.transient("native plugin speed notice", lambda: message("neon-speed-toggle"))
            p.transient("subtitle result notice", lambda: message("neon-sub-mode-cycle"))
            p.transient("milliseconds passed to seconds guard", lambda: message("neon-test-invalid-notice"))
            p.transient("generated native seek feedback", lambda: p.command("keypress", "RIGHT"))
            assert abs(float(p.prop("time-pos"))-5)<1, "generated seek must move the actual position"
            p.transient("generated native audio delay feedback", lambda: p.command("keypress", "Ctrl+Alt+UP"))
            assert abs(float(p.prop("audio-delay"))-.1)<.001
            p.transient("audio and primary subtitle delay reset", lambda: p.command("keypress", "Ctrl+Alt+BS"))
            assert abs(float(p.prop("audio-delay")))<.001 and abs(float(p.prop("sub-delay")))<.001
            message("neon-menu-open-standalone", "root")
            p.until(lambda n: n > 200, 2, "menu did not render")
            p.command("keypress", "q")
            p.until(lambda n: n < 10, 2, "menu did not clear")
            message("neon-menu-open-standalone", "session")
            p.settle(.4)
            first = p.pixels_rgb0()
            # Test the read-only content, not the header range or scrollbar.
            def changed_rows(a, b):
                return sum(a[i:i+3] != b[i:i+3] for y in range(90, 330)
                           for x in range(55, 330) for i in ((y*p.width+x)*4,))
            p.command("mouse", 120, 160)
            p.command("keypress", "WHEEL_DOWN")
            p.settle(.3)
            wheel = p.pixels_rgb0()
            assert changed_rows(first, wheel) > 150, "read-only wheel did not redraw diagnostic rows"
            p.command("keypress", "HOME")
            p.settle(.3)
            home = p.pixels_rgb0()
            assert changed_rows(wheel, home) > 150, "read-only Home did not return to first rows"
            p.command("keypress", "END")
            p.settle(.3)
            end = p.pixels_rgb0()
            assert changed_rows(home, end) > 150, "read-only End did not show last rows"
            p.command("keypress", "ESC")
            p.until(lambda n: n < 10, 2, "diagnostic menu did not close")
            p.command("set","speed","1.35")
            message("neon-menu-open-standalone","speed")
            p.until(lambda n:n>75,2,"custom speed menu did not render")
            p.command("keypress","ENTER")
            p.settle(.3)
            assert abs(float(p.prop("speed"))-1.35)<.001 and p.frame()>75, "unfocused Enter selected a preset"
            p.command("keypress","DOWN")
            p.command("keypress","ENTER")
            p.until(lambda n:abs(float(p.prop("speed"))-.25)<.001,2,"explicit speed selection did not apply")
            p.command("set","speed","1")
            # Render real compact menus; the parent must not stay visible under a drill-down.
            p.resize(320, 240)
            p.until(lambda n: p.prop("osd-width") == "320", 3, "compact viewport not configured")
            message("neon-menu-open-standalone", "playback")
            p.settle(.3)
            for key in ("s", "p", "e"):
                p.command("keypress", key)
            p.settle(.2)
            parent = p.snapshot("playback-compact")
            parent_strip = (229, 60, 260, 190)
            assert p.panel_pixels(parent, parent_strip) > 3000, "playback parent missing"
            p.command("keypress", "RIGHT")
            p.settle(.4)
            child = p.snapshot("speed-compact")
            assert p.panel_pixels(child, parent_strip) < 30, "parent leaked beneath compact submenu"
            assert p.panel_pixels(child, (40, 60, 180, 190)) > 10000, "child did not render"
            p.command("mouse", 60, 38, 0)
            p.settle(.35)
            back = p.snapshot("playback-compact-back")
            assert p.panel_pixels(back, parent_strip) > 3000, "back arrow did not restore parent"
            p.command("keypress", "ESC")
            p.until(lambda n: n < 10, 2, "compact menu did not close")
            p.resize(W, H)
            p.until(lambda n: p.prop("osd-width") == str(W), 3, "wide viewport not configured")
            message("neon-menu-open-standalone", "playback")
            p.settle(.2)
            for key in ("s", "p", "e"):
                p.command("keypress", key)
            p.command("keypress", "RIGHT")
            p.settle(.4)
            p.snapshot("speed-cascade")
            p.command("keypress", "q")
            p.until(lambda n: n < 10, 2, "wide menu did not close")
            message("neon-sub-search-toggle")
            p.until(lambda n: n > 35, 2, "search did not render")
            p.command("mouse", 200, 110, 0)
            p.settle(.35)
            assert p.frame() > 35, "clicking search input dismissed overlay"
            p.command("keypress", "x")
            p.settle(.2)
            assert p.frame() > 35, "typing after input click dismissed overlay"
            p.snapshot("search-input")
            p.command("keypress", "ESC")
            p.until(lambda n: n < 10, 2, "search did not clear")
            message("neon-hud-toggle")
            p.until(lambda n: n > 35, 2, "HUD did not render")
            p.settle(2)
            assert p.frame() > 35, "explicit HUD should remain until toggled off"
            message("neon-hud-toggle")
            p.until(lambda n: n < 10, 2, "HUD did not clear")
            assert p.prop("pause") == "yes", "notices cannot depend on playback progress"
            print("Timed notices and explicit overlays verified from actual rendered frames", flush=True)
            # A real chapter catalog and navigation UI, with no network dependency.
            chapters = cfg / "chapters.ffmeta"
            chapters.write_text(
                ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=16000\ntitle=Opening\n"
                "[CHAPTER]\nTIMEBASE=1/1000\nSTART=16000\nEND=20000\ntitle=Story\n"
            )
            chapter_media = cfg / "Chapters fixture.mkv"
            subprocess.run(["ffmpeg","-v","error","-i",media,"-i",chapters,"-map","0","-map_chapters","1",
                            "-c","copy",chapter_media],check=True,timeout=10)
            p.command("loadfile",chapter_media)
            def segment_available(_):
                raw=p.prop("user-data/neon/segments")
                if not raw:
                    return False
                data=json.loads(raw)
                if isinstance(data,str):
                    data=json.loads(data) if data else None
                return isinstance(data,dict) and len(data["items"])==1 and data["items"][0]["source"]=="chapter"
            p.until(segment_available,4,"chapter catalog not published")
            def skip_available(_):
                raw=p.prop("user-data/neon/skip")
                if not raw:
                    return False
                data=json.loads(raw)
                if isinstance(data,str):
                    data=json.loads(data) if data else None
                return isinstance(data,dict) and data.get("active") is True
            p.until(skip_available,4,"skip pill was not activated")
            p.until(lambda n:n>35,2,"skip pill did not render")
            message("neon-menu-open-standalone","root")
            p.until(lambda n:n>200,2,"menu did not cover skip pill")
            p.settle(7)
            p.command("keypress","q")
            p.until(lambda n:p.panel_pixels(p.pixels_rgb0(),(W-220,H-130,W-10,H-30))>100
                    and p.panel_pixels(p.pixels_rgb0(),(20,30,200,200))<30,
                    3,"skip pill did not return after covered budget")
            print("Skip pill restored after actual menu coverage",flush=True)
            message("neon-menu-open-standalone","segments")
            p.until(lambda n:n>75,2,"segment list did not render")
            p.snapshot("segment-catalog")
            p.command("keypress","RIGHT")
            p.settle(.3)
            p.snapshot("segment-detail")
            p.command("keypress","END")
            p.command("keypress","ENTER")
            p.until(lambda n: abs(float(p.prop("time-pos") or 0)-16)<.2,3,"segment menu failed to seek")
            print("Actual chapter marker detail and navigation verified",flush=True)
        finally:
            p.close()


if __name__ == "__main__":
    main()
