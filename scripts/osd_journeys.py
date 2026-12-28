"""Measure actual rendered mpv OSD pixels on paused black video without a display."""
import ctypes as C
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time

from e2e_smoke import locate_binaries

ROOT = Path(__file__).resolve().parent.parent
P = C.c_void_p
W, H = 640, 360


def copy_text_fonts(config):
    font_dir = os.environ.get("NEON_TEXT_FONT_DIR")
    if not font_dir:
        if os.environ.get("CI"):
            raise RuntimeError("Pinned visual font fixture was not prepared")
        return False
    target = config / "fonts"
    target.mkdir(parents=True, exist_ok=True)
    for name in ("Inter-Regular.ttf", "Inter-Medium.ttf", "Inter-SemiBold.ttf",
                 "JetBrainsMono-Regular.ttf", "JetBrainsMono-Medium.ttf"):
        source = Path(font_dir) / name
        if not 0 < source.stat().st_size < 8 * 1024 * 1024:
            raise RuntimeError(f"Invalid pinned font fixture: {name}")
        shutil.copyfile(source, target / name)
    return True


class Param(C.Structure):
    _fields_ = [("type", C.c_int), ("data", P)]


class Player:
    def __init__(self, config, read_config=False):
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
            options = {
                "config": "yes" if read_config else "no", "config-dir": str(config), "vo": "libmpv",
                "ao": "null", "hwdec": "no", "pause": "yes", "idle": "yes",
                "ytdl": "no", "osd-font": "DejaVu Sans", "osd-font-size": "28",
                "osd-level": "1", "load-scripts": "no", "input-default-bindings": "yes",
                "input-conf": str(config / "input.conf"),
            }
            if read_config:
                options["osc"] = "no"
            for k, v in options.items():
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


def pause_indicator_journey(cfg, ui, media, plugin):
    pause_cfg = cfg / "pause-render"
    (pause_cfg / "scripts").mkdir(parents=True)
    (pause_cfg / "script-opts").mkdir()
    for name in ("scripts/.pause-indicator-upstream.inc", "scripts/pause_indicator_lite.lua",
                 "script-opts/pause_indicator_lite.conf", "input.conf"):
        shutil.copyfile(cfg / name, pause_cfg / name)
    if (cfg / "fonts").is_dir():
        shutil.copytree(cfg / "fonts", pause_cfg / "fonts")
    (pause_cfg / "neon.toml").write_text("schema_version=2\n[ui]\nidle_hub=false\n")
    p = Player(pause_cfg, read_config=True)
    center = (W // 2 - 22, H // 2 - 22, W // 2 + 22, H // 2 + 22)

    def difference(a, b):
        x0, y0, x1, y1 = center
        return sum(max(abs(a[i+j] - b[i+j]) for j in range(3)) > 8
                   for y in range(y0, y1) for x in range(x0, x1)
                   for i in ((y * W + x) * 4,))

    def message(*args):
        p.command("script-message", *args)

    def paused_ready():
        p.until(lambda _: p.prop("vo-configured") == "yes" and p.prop("idle-active") == "no"
                and p.prop("user-data/neon/state") is not None and p.prop("pause") == "yes",
                6, "paused indicator fixture not configured")
        p.settle(.4)

    def context_menu():
        p.command("mouse", W // 2, H // 2)
        p.settle(.15)
        message("neon-menu-open-here")
        p.until(lambda n: n > 200, 2, "pause test context menu missing")
        p.settle(.3)

    def search():
        message("neon-sub-search-toggle")
        p.until(lambda n: n > 75, 2, "pause test search missing")
        p.settle(.25)

    def input_prompt():
        message("neon-menu-open-standalone", "playback")
        p.until(lambda n: n > 75, 2, "playback menu missing")
        p.command("keypress", "HOME")
        p.command("keypress", "DOWN")
        p.command("keypress", "ENTER")
        p.until(lambda _: "neon-menu-esc" not in (p.prop("input-bindings") or "")
                and p.prop("user-data/neon/pause-indicator-hidden") in ("yes", "true"),
                2, "native time input did not open")
        p.settle(.3)

    def close_modal(settle=.3):
        p.command("keypress", "ESC")
        p.until(lambda _: p.prop("user-data/neon/pause-indicator-hidden") in ("no", "false"),
                2, "modal did not release pause indicator")
        p.settle(settle)

    try:
        p.command("load-script", ui)
        p.command("load-script", plugin)
        p.command("loadfile", media)
        paused_ready()
        empty = p.pixels_rgb0()
        references = []
        for name, open_modal in zip(("context", "search", "input"), (context_menu, search, input_prompt)):
            open_modal()
            references.append(p.snapshot("pause-reference-" + name))
            close_modal()
        p.command("load-script", pause_cfg / "scripts/pause_indicator_lite.lua")
        p.command("loadfile", media)
        paused_ready()
        p.until(lambda _: difference(p.pixels_rgb0(), empty) > 100, 3, "persistent pause glyph missing")
        glyph = p.snapshot("pause-indicator-visible")
        assert p.prop("pause") == "yes"
        for name, open_modal, reference in zip(("context", "search", "input"),
                                               (context_menu, search, input_prompt), references):
            open_modal()
            frame = p.snapshot("pause-indicator-" + name)
            changed = difference(frame, reference)
            assert changed < 35, f"pause glyph leaked into {name}: {changed} changed center pixels"
            close_modal()
            p.until(lambda _: difference(p.pixels_rgb0(), glyph) < 35, 2,
                    f"paused glyph did not return after {name}")
        message("neon-lock-controls")
        p.until(lambda _: difference(p.pixels_rgb0(), empty) < 35, 2, "pause glyph leaked into lock")
        message("neon-lock-controls")
        p.until(lambda _: difference(p.pixels_rgb0(), glyph) < 35, 2, "pause glyph missing after unlock")
        context_menu()
        p.command("set", "pause", "no")
        close_modal(.06)
        assert difference(p.pixels_rgb0(), empty) < 35, "pause/play flash leaked after unpause under menu"
        p.command("set", "pause", "yes")
        p.until(lambda _: difference(p.pixels_rgb0(), glyph) < 35, 2, "pause glyph did not return on new pause")
        p.command("stop")
        p.until(lambda _: p.prop("idle-active") == "yes" and difference(p.pixels_rgb0(), empty) < 35,
                3, "pause glyph leaked into idle")
        p.command("set", "pause", "no")
        p.command("loadfile", media)
        p.until(lambda _: p.prop("vo-configured") == "yes" and p.prop("idle-active") == "no", 5, "new playing file did not load")
        p.settle(.2)
        assert difference(p.pixels_rgb0(), empty) < 35, "new unpaused file showed stale pause glyph"
        print("Pinned pause glyph hidden by real menu, search, input, lock and idle; restored only while paused", flush=True)
    finally:
        p.close()


def modernz_ownership_journey(cfg, ui, media, plugin, modernz, icons):
    profile = cfg / "modernz-render"
    (profile / "fonts").mkdir(parents=True)
    if (cfg / "fonts").is_dir():
        shutil.copytree(cfg / "fonts", profile / "fonts", dirs_exist_ok=True)
    (profile / "script-opts").mkdir()
    assets = {a["id"]: a for a in json.loads((ROOT / "manifest.json").read_text())["assets"]}
    for name, source, destination in (
        ("modernz_lua", modernz, profile / "modernz.lua"),
        ("modernz_icons", icons, profile / "fonts/modernz-icons.ttf"),
    ):
        assert hashlib.sha256(Path(source).read_bytes()).hexdigest() == assets[name]["sha256"]
        shutil.copyfile(source, destination)
    for name in ("input.conf", "neon.toml", "mpv.conf", "script-opts/modernz.conf"):
        shutil.copyfile(cfg / name, profile / name)
    (profile / "user.conf").write_text("")
    subtitle = profile / "dialogue.srt"
    subtitle.write_text("1\n00:00:12,000 --> 00:00:15,000\nSynthetic dialogue\n")
    track_media = profile / "OSC tracks.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-i", media, "-i", subtitle,
                    "-map", "0:v:0", "-map", "0:a:0", "-map", "0:a:0", "-map", "1:s",
                    "-c", "copy", "-c:s", "srt", "-metadata:s:a:0", "language=eng",
                    "-metadata:s:a:1", "language=jpn", "-metadata:s:s:0", "language=eng",
                    "-metadata", "title=Local fixture title", track_media], check=True, timeout=15)
    title_probe = profile / "title-probe.lua"
    title_probe.write_text(r"""
local mp = require 'mp'
mp.register_script_message('neon-test-window-title', function()
    local title = mp.command_native({'expand-text', mp.get_property('options/title', '')})
    mp.set_property('user-data/neon-test/window-title', title)
end)
""")
    p = Player(profile, read_config=True)

    def mode():
        return json.loads(p.prop("user-data/osc/visibility") or "null")

    def margins():
        raw = p.prop("user-data/osc/margins")
        return json.loads(raw)["b"] if raw else 0

    def message(*args):
        p.command("script-message", *args)

    def hidden():
        return p.prop("user-data/neon/pause-indicator-hidden") in ("yes", "true")

    def await_mode(wanted):
        p.until(lambda _: mode() == wanted, 2, f"ModernZ visibility did not become {wanted}")

    def osc_pixels_changed(reference):
        frame = p.pixels_rgb0()
        return sum(max(abs(frame[i+j] - reference[i+j]) for j in range(3)) > 8
                   for y in range(H - 30, H - 5) for x in range(W - 115, W - 5)
                   for i in ((y * W + x) * 4,))

    def hover_controls():
        p.command("mouse", W // 2, H - 15)
        p.until(lambda _: margins() > 0 and osc_pixels_changed(reference) > 50,
                2, "real ModernZ controls did not appear")

    def click(x, y, key="MBTN_LEFT"):
        p.command("mouse", x, y)
        p.settle(.15)
        p.command("keydown", key)
        p.settle(.08)
        p.command("keyup", key)

    def modal_is_exclusive():
        p.until(lambda _: hidden() and mode() == "never" and margins() == 0,
                2, "ModernZ remained visible under Neon modal")
        p.command("mouse", W - 30, H - 15)
        p.settle(.3)
        assert margins() == 0 and mode() == "never"
        assert osc_pixels_changed(reference) < 10, (
            "ModernZ pixels remained over the modal"
        )

    def close_modal(expected):
        p.command("keypress", "ESC")
        p.until(lambda _: not hidden(), 2, "modal did not close")
        await_mode(expected)

    try:
        # A native library reads generated mpv.conf at initialization. Keep its
        # actual options and replace only the output devices for software pixels.
        p.command("set", "vo", "libmpv")
        p.command("set", "hwdec", "no")
        p.command("set", "ao", "null")
        p.command("set", "pause", "yes")
        p.command("load-script", profile / "modernz.lua")
        p.command("load-script", title_probe)
        p.command("load-script", ui)
        p.command("load-script", plugin)
        p.command("loadfile", track_media)
        p.until(lambda _: p.prop("vo-configured") == "yes" and mode() == "auto"
                and p.prop("user-data/neon/state") is not None, 6, "ModernZ fixture not loaded")
        p.settle(.4)
        reference = p.pixels_rgb0()

        # Coordinates identify actual controls in pinned ModernZ's default layout
        # at this fixed surface size, rather than invoking their script messages.
        hover_controls()
        click(41, H - 15)
        modal_is_exclusive()
        p.command("keypress", "HOME")
        p.command("keypress", "DOWN")
        p.command("keypress", "ENTER")
        p.until(lambda _: p.prop("aid") == "2", 2, "audio control did not select the second track")
        if hidden():
            close_modal("auto")
        else:
            await_mode("auto")
        for x, key in ((41, "MBTN_RIGHT"), (64, "MBTN_LEFT"), (64, "MBTN_RIGHT"),
                       (18, "MBTN_LEFT"), (18, "MBTN_RIGHT")):
            hover_controls()
            click(x, H - 15, key)
            modal_is_exclusive()
            close_modal("auto")
        hover_controls()
        click(W // 2, H - 15)
        p.until(lambda _: p.prop("pause") == "no", 2, "play button did not start playback")
        click(W // 2, H - 15)
        p.until(lambda _: p.prop("pause") == "yes", 2, "pause button did not pause playback")
        click(85, H - 15)
        p.until(lambda _: p.prop("mute") == "yes", 2, "volume icon did not mute")
        click(85, H - 15)
        p.until(lambda _: p.prop("mute") == "no", 2, "volume icon did not unmute")
        click(W // 2, H - 30)
        p.until(lambda _: 8 < float(p.prop("time-pos") or 0) < 17, 3, "seekbar did not seek")
        p.command("seek", "0", "absolute+exact")
        p.until(lambda _: float(p.prop("time-pos") or 0) < .1, 3, "fixture did not reset")
        hover_controls()
        message("neon-menu-open-standalone", "root")
        modal_is_exclusive()
        message("neon-sub-search-toggle")
        modal_is_exclusive()
        message("neon-menu-open-standalone", "playback")
        modal_is_exclusive()
        p.command("keypress", "HOME")
        p.command("keypress", "DOWN")
        p.command("keypress", "ENTER")
        p.until(lambda _: hidden() and "neon-menu-esc" not in (p.prop("input-bindings") or ""),
                2, "native time input did not open")
        modal_is_exclusive()
        close_modal("auto")
        message("osc-visibility", "always", "no-osd")
        await_mode("always")
        p.until(lambda _: margins() > 0, 2, "always-visible ModernZ did not appear")
        message("neon-menu-open-standalone", "root")
        modal_is_exclusive()
        message("neon-lock-controls")
        modal_is_exclusive()
        p.command("mouse", W // 2, H - 15, 0)
        p.settle(.4)
        assert p.prop("pause") == "yes", "locked OSC still changed pause"
        message("neon-lock-controls")
        await_mode("always")
        p.until(lambda _: not hidden() and margins() > 0, 2, "always-visible mode was not restored")
        message("osc-visibility", "never", "no-osd")
        await_mode("never")
        message("neon-menu-open-standalone", "audio")
        modal_is_exclusive()
        close_modal("never")
        assert margins() == 0, "explicit hidden OSC was enabled on modal close"

        watch_later = set((p.prop("options/watch-later-options") or "").split(","))
        assert not watch_later.intersection(("sub-pos", "secondary-sid", "secondary-sub-pos", "osd-margin-y")), (
            "generated watch-later removal was not honored by mpv"
        )
        print("Pinned ModernZ pixels and margins exclude menu/search/input/lock; exact visibility restored", flush=True)

        def display_title(expected):
            p.until(lambda _: json.loads(p.prop("user-data/neon/display-title") or "null") == expected,
                    4, "display title did not match safe media label")
            message("neon-test-window-title")
            p.until(lambda _: json.loads(p.prop("user-data/neon-test/window-title") or "null") == expected,
                    2, "expanded native window title did not match safe media label")

        payload = track_media.read_bytes()

        class TitleMedia(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                if self.path.startswith(("/0123456789abcdef", "/ABCDEFGHIJKLMNOPQRSTUVWXYZ")):
                    time.sleep(.8)
                self.send_response(200)
                self.send_header("Content-Type", "video/x-matroska")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        server = ThreadingHTTPServer(("127.0.0.1", 0), TitleMedia)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        origin = f"http://127.0.0.1:{server.server_port}"
        try:
            message("osc-visibility", "auto", "no-osd")
            await_mode("auto")
            remote = origin + "/LongOpaqueDirectoryABCDEFGHIJKLMNOPQRSTUV/Film.D@bbe.2006.mkv?token=SYNTHETIC_TEST_ONLY"
            p.command("loadfile", remote)
            display_title("Film.D@bbe.2006.mkv")
            p.command("set", "pause", "yes")
            p.settle(.3)
            # Title is in the upper line of the actual bottom controller.
            hover_controls()
            click(30, H - 45)
            modal_is_exclusive()
            close_modal("auto")
            hover_controls()
            click(30, H - 45, "MBTN_MID")
            modal_is_exclusive()
            # Session opens with useful technical routes, not an empty stats placeholder.
            p.command("keypress", "HOME")
            p.command("keypress", "DOWN")
            p.command("keypress", "ENTER")
            modal_is_exclusive()
            p.command("keypress", "LEFT")
            p.settle(.2)
            close_modal("auto")
            hover_controls()
            click(30, H - 45, "MBTN_RIGHT")
            modal_is_exclusive()
            close_modal("auto")
            hover_controls()
            click(W - 41, H - 15)
            modal_is_exclusive()
            close_modal("auto")
            hover_controls()
            click(85, H - 15, "MBTN_RIGHT")
            modal_is_exclusive()
            close_modal("auto")
            p.command("loadfile", origin + "/0123456789abcdef0123456789abcdef.mkv")
            display_title("Neon")
            display_title("Stream")
            p.command("loadfile", origin + "/ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef.mkv")
            display_title("Neon")
            display_title("Stream")
            p.command("loadfile", origin + "/LongOpaqueDirectoryABCDEFGHIJKLMNOPQRSTUV/Show%20One.mkv")
            display_title("Show One.mkv")
            p.command("loadfile", track_media)
            display_title("Local fixture title")
            p.command("stop")
            display_title("Neon")
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)
        print("Pinned ModernZ and expanded native titles redact query/opaque paths; technical controls stay in Neon", flush=True)

        chapters = profile / "tooltip-chapters.ffmeta"
        chapters.write_text(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=16000\ntitle=Chapter text\n")
        chapter_media = profile / "OSC chapter.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-i", track_media, "-i", chapters, "-map", "0",
                        "-map_chapters", "1", "-c", "copy", chapter_media], check=True, timeout=15)
        p.command("loadfile", chapter_media)
        p.until(lambda _: p.prop("path") == str(chapter_media) and p.prop("chapter") == "0"
                and p.prop("idle-active") == "no" and p.prop("vo-configured") == "yes"
                and mode() == "auto" and not hidden(),
                5, "chapter title fixture or OSC ownership not ready")
        p.command("set", "pause", "yes")
        p.command("mouse", W // 2, H // 2)
        p.settle(.4)
        hover_controls()
        baseline = p.pixels_rgb0()
        positions = [(y * W + x) * 4 for y in range(H - 47, H - 35) for x in range(8, 180)]
        assert sum(max(baseline[i:i+3]) > 120 for i in positions) > 20, "chapter title pixels missing"
        p.command("mouse", 41, H - 15)
        p.settle(.3)
        hovered = p.pixels_rgb0()
        changed = sum(max(abs(baseline[i+j] - hovered[i+j]) for j in range(3)) > 8
                      for i in positions)
        assert changed < 10, f"ModernZ tooltip overlaps chapter text: {changed} changed pixels"
        print("Pinned ModernZ keeps chapter text legible while hovering controls", flush=True)

        pause_source = cfg / "scripts/.pause-indicator-upstream.inc"
        if pause_source.is_file():
            (profile / "scripts").mkdir()
            for name in ("scripts/.pause-indicator-upstream.inc", "scripts/pause_indicator_lite.lua",
                         "script-opts/pause_indicator_lite.conf"):
                shutil.copyfile(cfg / name, profile / name)
            p.command("mouse", W // 2, H // 2)
            p.settle(.3)
            empty = p.pixels_rgb0()
            p.command("load-script", profile / "scripts/pause_indicator_lite.lua")
            p.command("loadfile", chapter_media)
            p.until(lambda _: p.prop("chapter") == "0" and p.prop("vo-configured") == "yes",
                    5, "paused OSC fixture not loaded")
            p.command("set", "pause", "yes")
            center = [(y * W + x) * 4
                      for y in range(H // 2 - 22, H // 2 + 22)
                      for x in range(W // 2 - 22, W // 2 + 22)]

            def glyph_pixels():
                pixels = p.pixels_rgb0()
                return sum(max(abs(pixels[i+j] - empty[i+j]) for j in range(3)) > 8 for i in center)

            p.until(lambda _: glyph_pixels() > 100, 3, "pause glyph missing with pointer outside OSC")
            p.command("mouse", W // 2, H - 30)
            p.until(lambda _: margins() > 0 and glyph_pixels() < 35, 2,
                    "pause glyph leaked into seek hover")
            assert p.prop("pause") == "yes"
            p.command("mouse", W // 2, H // 2)
            p.until(lambda _: glyph_pixels() > 100, 2, "pause glyph did not return on leaving seekbar")
            message("osc-visibility", "always", "no-osd")
            await_mode("always")
            p.until(lambda _: margins() > 0 and glyph_pixels() > 100, 2,
                    "always-visible OSC hid pause glyph even without pointer hover")
            p.command("mouse", W // 2, H - 30)
            p.until(lambda _: glyph_pixels() < 35, 2, "always-visible OSC seek hover leaked glyph")
            p.command("mouse", W // 2, H // 2)
            p.until(lambda _: margins() > 0 and glyph_pixels() > 100, 2,
                    "always-visible OSC did not release hover suppression")
            print("Pinned pause glyph hidden only during live OSC pointer hover and restored on exit", flush=True)
    finally:
        p.close()
    (profile / "user.conf").write_text("title=Custom window title\n")
    custom = Player(profile, read_config=True)
    try:
        assert custom.prop("options/title") == "Custom window title", "explicit user title was not respected"
    finally:
        custom.close()



def lock_shortcut_journey(cfg, ui, media, plugin):
    def run(name, overrides, action):
        root = cfg / name
        root.mkdir()
        shutil.copyfile(cfg / "neon.toml", root / "neon.toml")
        (root / "input.conf").write_text((cfg / "input.conf").read_text() + overrides)
        p = Player(root)
        try:
            p.command("load-script", ui)
            p.command("load-script", plugin)
            p.command("loadfile", media)
            p.until(lambda _: p.prop("vo-configured") == "yes" and p.prop("time-pos") is not None
                    and p.prop("user-data/neon/state") is not None and p.prop("seekable") == "yes", 6, "lock fixture not configured")
            p.settle(.7)

            def locked():
                return p.prop("user-data/neon/pause-indicator-hidden") in ("true", "yes")

            def expect_lock(value):
                p.until(lambda _: locked() == value, 3, f"lock ownership should be {value}")
                p.settle(.2)

            def mode():
                state = json.loads(p.prop("user-data/neon/state"))
                return (json.loads(state) if isinstance(state, str) else state)["sub_mode"]

            def check_guard(keys):
                before = (p.prop("time-pos"), p.prop("pause"), mode())
                for key in keys:
                    p.command("keypress", key)
                p.settle(.25)
                assert locked(), "guarded key unexpectedly unlocked"
                after = (p.prop("time-pos"), p.prop("pause"), mode())
                assert after == before, f"guarded key changed playback: {keys}: {before} -> {after}"

            def hold_escape():
                p.command("keydown", "ESC")
                p.settle(1)
                p.command("keyup", "ESC")
                expect_lock(False)

            action(p, expect_lock, check_guard, hold_escape)
        finally:
            p.close()

    def defaults(p, expect_lock, check_guard, hold_escape):
        p.command("keypress", "Ctrl+Shift+l")
        expect_lock(True)
        check_guard(("Ctrl+l", "SPACE", "RIGHT"))
        p.command("keypress", "Ctrl+Shift+l")
        expect_lock(False)
        p.command("keypress", "Ctrl+L")
        expect_lock(True)
        p.command("keypress", "Ctrl+L")
        expect_lock(False)
        p.command("keypress", "Ctrl+Shift+l")
        expect_lock(True)
        hold_escape()

    def remapped(p, expect_lock, check_guard, hold_escape):
        p.command("keypress", "F8")
        expect_lock(True)
        check_guard(("Ctrl+Shift+l", "Ctrl+l", "SPACE", "RIGHT"))
        p.command("keypress", "F8")
        expect_lock(False)
        p.command("keypress", "F8")
        expect_lock(True)
        # A lower-priority binding changing while locked must not become an unguarded transport key.
        p.command("define-section", "neon-lock-test", "F8 cycle pause", "default")
        p.command("enable-section", "neon-lock-test")
        p.settle(.2)
        p.command("keypress", "F8")
        expect_lock(False)
        assert p.prop("pause") == "yes", "remapped unlock executed playback command"
        # On the next lock, the active action is reevaluated instead of using the old toggle.
        p.command("disable-section", "neon-lock-test")
        p.command("define-section", "neon-lock-test", "F8 cycle pause", "force")
        p.command("enable-section", "neon-lock-test")
        bindings = [b for b in json.loads(p.prop("input-bindings"))
                    if b["key"] == "F8" and b["priority"] >= 0]
        assert max(bindings, key=lambda b: (b["priority"], not b["is_weak"]))["cmd"] == "cycle pause"
        p.command("script-message", "neon-lock-controls")
        expect_lock(True)
        check_guard(("F8", "Ctrl+Shift+l", "SPACE"))
        hold_escape()

    def no_shortcut(p, expect_lock, check_guard, hold_escape):
        p.command("script-message", "neon-lock-controls")
        expect_lock(True)
        check_guard(("Ctrl+Shift+l", "Ctrl+l", "SPACE", "RIGHT"))
        hold_escape()

    run("lock-default", "", defaults)
    run("lock-remapped", "\nCtrl+Shift+l cycle pause\nF8 script-message neon-lock-controls\n", remapped)
    run("lock-no-shortcut", "\nCtrl+Shift+l cycle pause\n", no_shortcut)
    print("Canonical lock shortcut, remap, changed binding, no shortcut and Esc hold verified", flush=True)


def menu_cascade_journey(cfg, ui, media, plugin, modernz, icons):
    """Drive actual menu rows with mpv mouse input and inspect rendered surfaces."""
    profile = cfg / "menu-cascade"
    (profile / "fonts").mkdir(parents=True)
    (profile / "script-opts").mkdir()
    if (cfg / "fonts").is_dir():
        shutil.copytree(cfg / "fonts", profile / "fonts", dirs_exist_ok=True)
    for name in ("input.conf", "neon.toml", "mpv.conf", "script-opts/modernz.conf"):
        shutil.copyfile(cfg / name, profile / name)
    (profile / "user.conf").write_text("")
    assets = {a["id"]: a for a in json.loads((ROOT / "manifest.json").read_text())["assets"]}
    for name, source, destination in (
        ("modernz_lua", modernz, profile / "modernz.lua"),
        ("modernz_icons", icons, profile / "fonts/modernz-icons.ttf"),
    ):
        assert hashlib.sha256(Path(source).read_bytes()).hexdigest() == assets[name]["sha256"]
        shutil.copyfile(source, destination)
    p = Player(profile, read_config=True)

    def hidden():
        return p.prop("user-data/neon/pause-indicator-hidden") in ("yes", "true")

    def mode():
        return json.loads(p.prop("user-data/osc/visibility") or "null")

    def move(x, y):
        p.command("mouse", int(x), int(y))

    def click(x, y, key="MBTN_RIGHT"):
        move(x, y)
        p.settle(.08)
        p.command("keypress", key)

    def lit(data, x, y):
        return max(data[(y*p.width+x)*4:(y*p.width+x)*4+3]) > 10

    def column_span(data, x):
        # The black video fixture makes opaque menu cards directly observable.
        # Sample an inset away from text and rounded corners.
        rows = [y for y in range(p.height) if lit(data, x, y)]
        return (min(rows), max(rows)) if rows else None

    def card(x, context):
        p.until(lambda _: column_span(p.pixels_rgb0(), x) is not None, 4, context)
        # Rendered borders/shadows may introduce a one-pixel antialias fringe.
        span = column_span(p.pixels_rgb0(), x)
        assert span and span[0] >= 8 and span[1] <= p.height-7, (context, span)
        return span

    def no_card(x):
        return column_span(p.pixels_rgb0(), x) is None

    def close_levels(n):
        for _ in range(n):
            p.command("keypress", "ESC")
            p.settle(.14)

    def size(w, h):
        p.resize(w, h)
        p.settle(.20)

    try:
        p.command("set", "vo", "libmpv")
        p.command("set", "hwdec", "no")
        p.command("set", "ao", "null")
        p.command("set", "pause", "yes")
        p.command("set", "force-window", "yes")
        p.command("load-script", profile / "modernz.lua")
        p.command("load-script", ui)
        p.command("load-script", plugin)
        p.command("loadfile", media)
        p.until(lambda _: p.prop("vo-configured") == "yes" and p.prop("idle-active") == "no"
                and p.prop("user-data/neon/state") is not None and mode() == "auto", 6,
                "cascade fixture not loaded")
        p.settle(.4)

        # 640x360 is large enough for two adjacent cards, but not for the
        # loaded root + Playback + Speed. The grandchild must flip over the
        # older root rather than reject a hover or cover the immediate parent.
        size(640, 360)
        click(630, 350)
        p.until(lambda _: hidden() and mode()=="never", 3, "right-corner context menu missing")
        root = card(620, "corner root not rendered")
        move(398, root[0] + 8 + 6*33 + 16)
        child = card(338, "Playback did not open to the left on hover")
        assert not no_card(620), "root disappeared before the first child opened"
        p.snapshot("menu-cascade-left")
        move(149, child[0] + 8 + 30 + 2*33 + 16)
        card(520, "Speed did not open in available right corridor")
        p.until(lambda _: no_card(620), 3, "older obstructing root was not retired")
        assert not no_card(338), "immediate parent was hidden during the flip"
        p.snapshot("menu-cascade-flipped")
        p.command("keypress","LEFT")
        card(620, "back did not restore retired root")
        assert not no_card(338), "back did not restore Playback"
        p.command("keypress","ESC")
        p.until(lambda _: no_card(338), 3, "escape did not return to root")
        close_levels(1)
        p.until(lambda _: not hidden() and mode()=="auto", 3, "cascade retained modal ownership")

        click(5,350)
        root=card(20,"mirrored root missing")
        move(55,root[0]+8+6*33+16)
        child=card(525,"mirrored Playback did not open to the right")
        move(330,child[0]+8+30+2*33+16)
        card(120,"mirrored Speed did not flip left")
        p.until(lambda _: no_card(20),3,"mirrored older root was not retired")
        assert not no_card(525), "mirrored immediate parent disappeared"
        p.snapshot("menu-cascade-mirrored")
        close_levels(3)
        p.until(lambda _: not hidden() and mode()=="auto",3,"mirrored cascade retained modal ownership")

        # A wide right corner can retain all three leftward panels, including
        # the vertically clamped final menu near the lower edge.
        size(1280,720)
        click(1270,710)
        root=card(1260,"wide root missing")
        move(1040,root[0]+8+6*33+16)
        child=card(980,"wide left Playback missing")
        move(790,child[0]+8+30+2*33+16)
        card(735,"wide left Speed missing")
        assert not no_card(1260) and not no_card(980)
        p.snapshot("menu-cascade-wide")

        # The middle card's real back arrow must navigate to its own parent,
        # not be a decorative dead target while another descendant is visible.
        # A second click at the retired target must not dismiss the root.
        back_x,back_y=766,child[0]+8+15
        before=p.pixels_rgb0()
        move(back_x,back_y)
        p.settle(.16)
        hover=p.snapshot("menu-ancestor-back-hover")
        # The target background is neutral on hover; sample a region rather
        # than rely on the exact antialiased glyph edge.
        def hovered_ink(data):
            return sum(max(data[(y*p.width+x)*4:(y*p.width+x)*4+3])
                       for y in range(back_y-9,back_y+10)
                       for x in range(back_x-8,back_x+9))
        assert hovered_ink(hover)>hovered_ink(before)+500, "ancestor back has no hover feedback"
        p.command("keypress","MBTN_LEFT")
        p.settle(.06)
        p.command("keypress","MBTN_LEFT")
        p.until(lambda _: hidden() and not no_card(1260) and no_card(980) and no_card(735),
                3,"ancestor back did not retain only its parent after same-point second click")
        p.snapshot("menu-ancestor-back-returned")
        move(1040,root[0]+8+6*33+16)
        child=card(980,"Playback did not reopen after ancestor back")
        move(790,child[0]+8+30+2*33+16)
        card(735,"Speed did not reopen after ancestor back")

        # Resizing to one-card geometry retains the open leaf and safe back
        # navigation with the same real bindings.
        size(320,240)
        p.snapshot("menu-cascade-compact-resized")
        p.command("keypress","END")
        p.command("keypress","ENTER")
        p.until(lambda _: not hidden() and abs(float(p.prop("speed") or 0)-4)<.001,
                3,"resized Speed page could not select its last row")
        p.command("set","speed","1")
        p.settle(1.8)

        # Compact pointer hover is also usable; it may transition in place,
        # but the opening pointer must not activate a different row.
        p.command("script-message","neon-menu-open-standalone","playback")
        playback=card(260,"compact Playback missing")
        move(90,playback[0]+8+30+2*33+16)
        p.settle(.25)
        p.snapshot("menu-cascade-compact-hover")
        # The keyboard selection while compact must now be a Speed row.
        p.command("keypress","END")
        p.command("keypress","ENTER")
        p.until(lambda _: not hidden() and abs(float(p.prop("speed") or 0)-4)<.001,
                3,"compact hover never opened Speed")
        p.command("set","speed","1")

        # The pinned ModernZ logo used to leak when the idle hub was removed
        # to open a menu. Keep the actual home artwork/background mounted,
        # while transferring keyboard/pointer ownership to the modal.
        size(1280,720)
        p.command("stop")
        p.until(lambda _: p.prop("idle-active")=="yes" and mode()=="never"
                and "neon-hub-enter" in (p.prop("input-bindings") or ""),
                5,"idle home did not claim controller ownership")
        p.settle(.35)
        home = p.snapshot("menu-idle-before")
        click(1260,700)
        p.until(lambda _: hidden() and mode()=="never"
                and "neon-menu-esc" in (p.prop("input-bindings") or "")
                and "neon-hub-enter" not in (p.prop("input-bindings") or ""),
                3,"idle menu did not acquire modal input")
        menu = p.snapshot("menu-idle-right-click")
        # Several unobstructed regions retain the dark home backdrop. The
        # hub's central text is visibly present, albeit dimmed by the scrim.
        def rgb(data,x,y):
            j=(y*p.width+x)*4
            return tuple(data[j:j+3])
        for x,y in ((20,20),(200,100),(350,600)):
            a,b=rgb(home,x,y),rgb(menu,x,y)
            assert max(a)>5 and max(abs(v-w) for v,w in zip(a,b))<=2, (
                "idle menu exposed foreign background",a,b)
        def home_ink(data):
            return sum(max(data[(y*p.width+x)*4:(y*p.width+x)*4+3])>95
                       for y in range(230,490) for x in range(385,855))
        assert home_ink(home)>100 and home_ink(menu)>100, "idle home content disappeared under right click"
        close_levels(1)
        p.until(lambda _: not hidden() and mode()=="never"
                and "neon-hub-enter" in (p.prop("input-bindings") or ""),
                3,"closing idle menu lost home input ownership")
        p.command("loadfile",media)
        p.until(lambda _: p.prop("idle-active")=="no" and mode()=="auto",6,
                "leaving home did not restore loaded playback controller")
    finally:
        p.close()

    # Disabling the Neon idle screen deliberately restores the user's
    # ordinary controller ownership; the new lease is never global.
    disabled=cfg/"menu-cascade-no-home"
    shutil.copytree(profile,disabled)
    (disabled/"neon.toml").write_text("schema_version=2\n[ui]\nidle_hub=false\n")
    p=Player(disabled,read_config=True)
    try:
        p.command("set","force-window","yes")
        p.command("set","vo","libmpv")
        p.command("set","hwdec","no")
        p.command("set","ao","null")
        p.command("load-script",disabled/"modernz.lua")
        p.command("load-script",ui)
        p.command("load-script",plugin)
        def controller_right_click():
            bindings=json.loads(p.prop("input-bindings") or "[]")
            return any(b.get("key","").lower()=="mbtn_right" and b.get("priority",-1)>=0
                       and b.get("section")=="input" and str(b.get("cmd","")).startswith("script-binding modernz/")
                       for b in bindings)
        p.command("loadfile",media)
        p.until(lambda _: p.prop("vo-configured")=="yes" and p.prop("idle-active")=="no" and mode()=="auto"
                and p.prop("user-data/neon/state") is not None,6,"disabled home fixture not loaded")
        for preferred in ("auto","always","never"):
            if mode()!=preferred:
                p.command("script-message","osc-visibility",preferred,"no-osd")
                p.until(lambda _:mode()==preferred,3,"configured OSC visibility not acknowledged")
            # Reveal the actual loaded player transport before stop. The
            # old controller mouse area must not eat the idle right click.
            move(320,180); p.settle(.08); move(620,340)
            if preferred!="never":
                p.until(lambda _:controller_right_click() and json.loads(p.prop("user-data/osc/margins") or "{}").get("b",0)>0,
                        4,"loaded controller did not own its visible transport")
            else:
                p.until(lambda _:not controller_right_click(),3,"disabled controller retained right click")
            p.command("stop")
            p.until(lambda _: p.prop("idle-active")=="yes" and mode()==preferred
                    and "neon-hub-enter" not in (p.prop("input-bindings") or ""),4,
                    "disabled home incorrectly retained controller ownership")
            click(620,340)
            p.until(lambda _: hidden() and mode()=="never",3,"disabled home menu did not open after "+preferred+" controller")
            close_levels(1)
            p.until(lambda _: not hidden() and mode()==preferred and not controller_right_click(),3,
                    "disabled home menu did not restore controller without idle transport input")
            p.command("loadfile",media)
            p.until(lambda _:p.prop("vo-configured")=="yes" and p.prop("idle-active")=="no" and mode()==preferred,6,"reload lost preferred controller mode")
            move(320,180); p.settle(.08); move(620,340)
            if preferred!="never":
                p.until(lambda _:controller_right_click() and json.loads(p.prop("user-data/osc/margins") or "{}").get("b",0)>0,
                        4,"reload did not restore loaded transport input")
            else:
                p.until(lambda _:not controller_right_click(),3,"reload enabled intentionally hidden controller")
    finally:
        p.close()
    print("Real pointer corner cascades, compact hover, resize and pinned ModernZ idle ownership passed",flush=True)


def home_search_navigation_journey(cfg, ui, media, plugin):
    # Read back the real console editing callback in this disposable copy:
    # a long unpaced synthetic key burst can exceed mpv's input queue.
    navigation_ui=cfg/"home-navigation"/"neon_ui"
    shutil.copytree(ui,navigation_ui)
    main=navigation_ui/"main.lua"
    main.write_text(r'''
do
    local mp=require "mp"
    local input=require "mp.input"
    local get=input.get
    input.get=function(options)
        if options.prompt=="Open file or URL" then
            local edited=options.edited
            mp.set_property("user-data/neon-test/picker-text","")
            options.edited=function(text,...)
                mp.set_property("user-data/neon-test/picker-text",text)
                if edited then edited(text,...) end
            end
        end
        return get(options)
    end
end
'''+main.read_text(encoding="utf8"),encoding="utf8")
    p = Player(cfg)
    def binding(name):
        return name in (p.prop("input-bindings") or "")
    def search_results(query):
        raw=p.prop("user-data/neon/search_results")
        data=json.loads(raw) if raw else None
        if isinstance(data,str):
            data=json.loads(data) if data else None
        if isinstance(data,dict) and data.get("query")==query and data.get("status")=="ready":
            return data.get("results",[])
        return None
    def type_search():
        p.command("script-message","neon-sub-search-toggle")
        p.until(lambda _:binding("neon-search-enter"),3,"dialogue search did not open")
        for key in "fixture":
            p.command("keypress",key)
        p.until(lambda _:len(search_results("fixture") or [])==12,5,"dialogue results missing")
        p.settle(.2)
    try:
        p.command("set","force-window","yes")
        p.command("load-script",navigation_ui)
        p.command("load-script",plugin)
        p.command("loadfile",media)
        p.until(lambda _:p.prop("vo-configured")=="yes" and p.prop("idle-active")=="no"
                and p.prop("user-data/neon/state") is not None,5,"navigation fixture not configured")
        p.command("stop")
        p.until(lambda _:p.prop("idle-active")=="yes" and binding("neon-hub-enter"),5,"home input missing")
        p.command("set","pause","no")
        p.command("script-message","neon-primary-click","instant")
        p.settle(.4)
        assert p.prop("pause")=="no", "blank home click changed playback pause"
        p.command("set","pause","yes")
        p.command("keypress","END")
        p.settle(.2)
        home=p.snapshot("home-clipboard-before")
        p.command("keypress","ENTER")
        p.settle(.4)
        assert binding("neon-hub-enter"), "empty clipboard removed home keyboard controls"
        notice=p.snapshot("home-clipboard-notice")
        changed=sum(home[i:i+3]!=notice[i:i+3] for i in range(0,len(home),4))
        assert changed>100, "empty clipboard feedback was hidden by home"
        def open_picker(early=False):
            p.command("keypress","HOME")
            p.settle(.15)
            p.command("keypress","ENTER")
            p.until(lambda _:not binding("neon-hub-enter") and
                    (p.prop("user-data/mpv/console/open") in ("yes","true") or
                     (early and binding("neon-input-guard-native-ESC"))),
                    3,"Open media did not transfer input to the native console")
        # Exercise the actual race: no extra wait for Neon to hand over
        # key ownership after the console publishes its open property.
        for attempt in range(8):
            open_picker(early=attempt%2==1)
            if attempt==7:
                p.command("keydown","ESC")
            else:
                p.command("keypress","ESC")
            p.until(lambda _:binding("neon-hub-enter")
                    and p.prop("user-data/mpv/console/open") not in ("yes","true")
                    and p.prop("user-data/neon/pause-indicator-hidden") not in ("yes","true")
                    and not binding("neon-input-guard-native-ESC"),
                    2,"Open media cancel did not restore home input")
            if attempt==7:
                p.command("keyup","ESC")
                p.until(lambda _:not binding("neon-esc-swallow"),3,"held picker Escape retained release guard")
                assert p.prop("idle-active")=="yes" and binding("neon-hub-enter"),"held picker Escape quit or lost home"
        # Native submission must still work with the cancel guard retained.
        open_picker()
        def console_owns(key):
            active=[b for b in json.loads(p.prop("input-bindings") or "[]")
                    if b.get("key","").upper()==key and b.get("priority",-1)>=0]
            return bool(active) and max(active,key=lambda b:b["priority"]).get("owner")=="console"
        p.until(lambda _:console_owns("ENTER"),3,"native picker did not acquire submit key")
        def picker_text():
            raw=p.prop("user-data/neon-test/picker-text") or ""
            try:return json.loads(raw)
            except json.JSONDecodeError:return raw
        typed=""
        for char in str(media):
            typed+=char
            p.command("keypress","SPACE" if char==" " else char)
            p.until(lambda _:picker_text()==typed,2,"native picker input did not acknowledge typed path")
        p.command("keypress","ENTER")
        p.until(lambda _:p.prop("path")==str(media) and p.prop("vo-configured")=="yes"
                and p.prop("idle-active")=="no" and p.prop("user-data/mpv/console/open") not in ("yes","true"),
                5,"native Open media submission did not load the exact path")

        subtitle=cfg/"navigation-fixture.srt"
        def timestamp(ms):
            seconds,millis=divmod(ms,1000)
            return f"00:00:{seconds:02},{millis:03}"
        subtitle.write_text("".join(f"{i+1}\n{timestamp(500+i*550)} --> {timestamp(850+i*550)}\n"
                                    f"Fixture dialogue {i+1:02}\n\n" for i in range(30)))
        p.command("sub-add",subtitle,"select","Navigation fixture","eng")
        p.until(lambda _:p.prop("sid") not in ("no",None),3,"subtitle track unavailable")
        p.settle(.4)
        type_search()
        p.snapshot("search-before-hover")
        # 640x360 with the production type scale displays five results.
        # Move onto the fifth result, then click the same physical point.
        p.command("mouse",280,288)
        p.settle(.2)
        p.snapshot("search-after-hover")
        expected=search_results("fixture")[4]["start_sec"]
        p.command("mouse",280,288,0)
        p.until(lambda _:abs(float(p.prop("time-pos") or 0)-expected)<.12
                and not binding("neon-search-enter"),3,"hover moved the fifth result away from the click")
        type_search()
        p.command("keypress","PGDWN")
        p.settle(.15)
        expected=search_results("fixture")[5]["start_sec"]
        p.command("keypress","ENTER")
        p.until(lambda _:abs(float(p.prop("time-pos") or 0)-expected)<.12
                and not binding("neon-search-enter"),3,"Page Down did not advance one visible page")
        print("Actual home retry, blank click, search hover and viewport-sized Page Down verified",flush=True)
    finally:
        p.close()


def initial_open_failure_journey(cfg, ui, media, plugin):
    failed = cfg / "Missing fixture.mkv"
    class Denied(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass
        def do_GET(self):
            self.send_response(403)
            self.send_header("Content-Length", "0")
            self.end_headers()
    for hub in (True, False):
        root = cfg / ("open-failure-hub" if hub else "open-failure-no-hub")
        root.mkdir()
        (root / "neon.toml").write_text("schema_version=2\n[ui]\nidle_hub=" + str(hub).lower() + "\n")
        shutil.copyfile(cfg / "input.conf", root / "input.conf")
        p = Player(root)
        def difference(a, b):
            return sum(a[i:i+3] != b[i:i+3] for i in range(0, len(a), 4))
        try:
            p.command("set", "force-window", "yes")
            p.command("load-script", ui)
            p.command("load-script", plugin)
            p.command("loadfile", media)
            p.until(lambda _: p.prop("vo-configured") == "yes" and p.prop("idle-active") == "no"
                    and p.prop("user-data/neon/state") is not None, 5, "open failure fixture not configured")
            p.command("stop")
            p.until(lambda n: p.prop("idle-active") == "yes" and (n > 100 if hub else n < 10),
                    5, "idle surface not rendered")
            p.settle(.4)
            idle = p.pixels_rgb0()
            p.command("loadfile", failed)
            p.until(lambda _: p.prop("idle-active") == "yes" and difference(idle,p.pixels_rgb0()) > 100,
                    2, "failed open was not visible")
            generic=p.snapshot("open-failure-hub" if hub else "open-failure-no-hub")
            p.until(lambda _: difference(idle,p.pixels_rgb0()) < 20, 6, "failed open did not expire")
            if hub:
                with ThreadingHTTPServer(("127.0.0.1",0),Denied) as server:
                    serving=threading.Thread(target=server.serve_forever,daemon=True)
                    serving.start()
                    try:
                        p.command("loadfile",f"http://127.0.0.1:{server.server_port}/media.mkv")
                        p.until(lambda _: p.prop("idle-active")=="yes"
                                and difference(idle,p.pixels_rgb0())>100
                                and difference(generic,p.pixels_rgb0())>100,
                                4,"real HTTP denial lacked a distinct visible reason")
                        p.snapshot("open-failure-http-denied")
                    finally:
                        server.shutdown()
                        serving.join()
                p.until(lambda _:difference(idle,p.pixels_rgb0())<20,6,"network failure did not expire")
            p.command("loadfile", failed)
            p.until(lambda _: p.prop("idle-active") == "yes" and difference(idle,p.pixels_rgb0()) > 100,
                    2, "second failed open not visible")
            p.command("loadfile", media)
            p.until(lambda n: p.prop("idle-active") == "no" and n < 10,
                    3, "old failed-open message covered new media")
            p.command("stop")
            p.until(lambda _: p.prop("idle-active") == "yes" and difference(idle,p.pixels_rgb0()) < 20,
                    3, "failed-open state survived successful playback")
        finally:
            p.close()
    print("Failed media open visible on actual idle hub and hub-disabled surface; expires and clears on replacement", flush=True)


def subtitle_font_journey(cfg, media):
    class Event(C.Structure):
        _fields_ = [("id", C.c_int), ("error", C.c_int), ("userdata", C.c_uint64), ("data", P)]

    class Log(C.Structure):
        _fields_ = [("prefix", C.c_char_p), ("level", C.c_char_p),
                    ("text", C.c_char_p), ("log_level", C.c_int)]

    profile = cfg / "subtitle-font-render"
    shutil.copytree(cfg / "fonts", profile / "fonts")
    generated = (cfg / "mpv.conf").read_text().splitlines()
    style = [line for line in generated if line.startswith(
        ("sub-font=", "sub-font-size=", "sub-color=", "sub-border-", "sub-shadow-"))]
    assert any(line.startswith("sub-font=") for line in style)
    (profile / "mpv.conf").write_text("\n".join([*style, "sub-auto=no"]) + "\n")
    (profile / "input.conf").write_text("")
    subtitle = profile / "dialogue.srt"
    subtitle.write_text("1\n00:00:00,000 --> 00:00:03,000\nSynthetic dialogue.\n")
    p = Player(profile, read_config=True)
    try:
        request = p.fn("mpv_request_log_messages", C.c_int, P, C.c_char_p)
        p.check(request(p.handle, b"debug"), "native font log")
        p.command("loadfile", media)
        p.until(lambda _: p.prop("vo-configured") == "yes" and p.prop("idle-active") == "no",
                6, "subtitle font media did not configure")
        p.command("sub-add", subtitle, "select")
        p.command("seek", "1", "absolute+exact")
        assert p.prop("sub-font") == "Inter Medium", "compiled default subtitle font changed"
        selection = []
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline:
            pixels = p.pixels_rgb0()
            while True:
                event = Event.from_address(p.wait(p.handle, 0))
                if event.id == 0:
                    break
                if event.id == 2 and event.data:
                    message = Log.from_address(event.data)
                    text = (message.text or b"").decode("utf-8", "replace")
                    if "fontselect:" in text:
                        selection.append(text.strip())
            if (any("Inter Medium" in text.split("->")[0] and "Inter-Medium" in text.split("->")[-1]
                    for text in selection) and p.prop("sub-visibility") == "yes"
                    and p.panel_pixels(pixels, (100, 255, 540, 350)) > 50):
                p.snapshot("subtitle-pinned-font")
                print("Actual compiled subtitle font selected the pinned Inter-Medium face and rendered", flush=True)
                return
            time.sleep(.04)
        raise AssertionError(f"Pinned subtitle font or visible dialogue not verified: {selection}")
    finally:
        p.close()


def main():
    cli, plugin = locate_binaries()
    os.environ["NEON_PRIVATE"] = "1"
    os.environ["NEON_OFFLINE"] = "1"
    os.environ["NEON_LANGUAGE"] = "en"
    with tempfile.TemporaryDirectory(prefix="neon-render-osd-") as tmp:
        cfg = Path(tmp)
        text_fonts = copy_text_fonts(cfg)
        settings = "schema_version=2\n[hardware]\ntier='lite'\n"
        (cfg / "neon.toml").write_text(settings)
        (cfg / "target-settings.toml").write_text(settings)
        pause_asset = os.environ.get("NEON_PAUSE_INDICATOR_LUA")
        if pause_asset:
            asset = next(a for a in json.loads((ROOT / "manifest.json").read_text())["assets"]
                         if a["id"] == "pause_indicator_lite")
            assert hashlib.sha256(Path(pause_asset).read_bytes()).hexdigest() == asset["sha256"]
            destination = cfg / asset["dest"]
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(pause_asset, destination)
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

            # Use real chapter metadata and UTF-8 keypresses, not a mock
            # label. A typo must not poison the next prompt, and Spanish
            # accented keys must remain usable without altering other scripts.
            localized=cfg/"localized-chapters.ffmeta"
            localized.write_text(";FFMETADATA1\n"+"".join(
                f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={i*4000}\nEND={(i+1)*4000}\ntitle={title}\n"
                for i,title in enumerate(("Inicio","óptica","Árabe","ñandú","Navegar"))),encoding="utf8")
            localized_media=cfg/"Localized chapter fixture.mkv"
            subprocess.run(["ffmpeg","-v","error","-i",media,"-i",localized,"-map","0",
                            "-map_chapters","1","-c","copy",localized_media],check=True,timeout=10)
            p.command("loadfile",localized_media)
            p.until(lambda _: p.prop("path")==str(localized_media) and p.prop("chapter-list/count")=="5"
                    and p.prop("vo-configured")=="yes" and p.prop("idle-active")=="no"
                    and p.prop("user-data/neon/pause-indicator-hidden") not in ("yes","true"),
                    5,"localized chapter fixture did not load and settle")
            p.settle(.3)
            for keys,target in ((("w","a"),2),(("Ó",),1),(("Ñ",),3),(("n",),4)):
                message("neon-menu-open-standalone","chapters")
                p.until(lambda n: n>75 and p.prop("user-data/neon/pause-indicator-hidden") in ("yes","true"),
                        3,"localized chapter menu did not open")
                for key in keys:
                    p.command("keypress",key)
                p.settle(.08)
                p.snapshot("menu-typeahead-chapter-"+str(target))
                p.command("keypress","ENTER")
                p.until(lambda _: p.prop("chapter")==str(target)
                        and p.prop("user-data/neon/pause-indicator-hidden") not in ("yes","true"), 3,
                        "localized typeahead selected the wrong chapter: "+str(target))
            print("Actual chapter typeahead handles typo recovery, accents and ñ",flush=True)
        finally:
            p.close()
        lock_shortcut_journey(cfg, ui, media, plugin)
        home_search_navigation_journey(cfg, ui, media, plugin)
        initial_open_failure_journey(cfg, ui, media, plugin)
        if text_fonts:
            subtitle_font_journey(cfg, media)
        else:
            print("Pinned text fonts not provided; native subtitle font journey skipped", flush=True)
        modernz = os.environ.get("NEON_MODERNZ_LUA")
        icons = os.environ.get("NEON_MODERNZ_ICONS")
        if modernz and icons:
            modernz_ownership_journey(cfg, ui, media, plugin, modernz, icons)
            menu_cascade_journey(cfg, ui, media, plugin, modernz, icons)
        else:
            print("Pinned ModernZ assets not provided; native OSC journey skipped", flush=True)
        if pause_asset:
            pause_indicator_journey(cfg, ui, media, plugin)
        else:
            print("Pinned pause-indicator asset not provided; native overlay journey skipped", flush=True)


if __name__ == "__main__":
    main()
