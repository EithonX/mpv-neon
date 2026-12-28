"""Exercise the actual native Settings window and retain visual QA evidence."""
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import zipfile

from sync_upstream import MAX_PAYLOAD_BYTES, VISUAL_FIXTURE_BYTES, fetch_pinned


def settings_fonts(root, include_icons=True, *, cache_dir=None):
    manifest = json.loads(Path("manifest.json").read_text(encoding="utf-8"))
    archives = {}
    fonts = {}
    asset_ids = ["inter_regular", "inter_medium", "inter_semibold",
                 "jetbrains_mono_regular", "jetbrains_mono_medium"]
    if include_icons:
        asset_ids.append("modernz_icons")
    for asset_id in asset_ids:
        asset = next(a for a in manifest["assets"] if a["id"] == asset_id)
        limit = MAX_PAYLOAD_BYTES if "archive_member" in asset else VISUAL_FIXTURE_BYTES
        key = (asset["url"], asset["sha256"], limit)
        if key not in archives:
            archives[key] = fetch_pinned(asset, limit, cache_dir=cache_dir)
        archive = archives[key]
        if "archive_member" in asset:
            with zipfile.ZipFile(io.BytesIO(archive)) as source:
                member = source.getinfo(asset["archive_member"])
                if not 0 < member.file_size < 8 * 1024 * 1024:
                    raise RuntimeError(f"{asset_id} has an invalid size")
                data = source.read(member)
        else:
            data = archive
        path = root / asset["dest"]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        fonts[path] = hashlib.sha256(data).digest()
    return fonts


def prepared_fonts(root, source):
    fonts = {}
    for name in ("Inter-Regular.ttf", "Inter-Medium.ttf", "Inter-SemiBold.ttf",
                 "JetBrainsMono-Regular.ttf", "JetBrainsMono-Medium.ttf", "modernz-icons.ttf"):
        path = source / name
        if not 0 < path.stat().st_size < 8 * 1024 * 1024:
            raise RuntimeError(f"Invalid pinned font fixture: {name}")
        data = path.read_bytes()
        target = root / "fonts" / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        fonts[target] = hashlib.sha256(data).digest()
    return fonts


def xdo(*args):
    return subprocess.run(["xdotool", *args], check=True, capture_output=True, text=True).stdout.strip()


def capture(output, window, name):
    screenshot = output / f"{name}.png"
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        subprocess.run(["import", "-window", hex(int(window)), f"PNG24:{screenshot}"], check=True, timeout=10)
        contrast = float(subprocess.check_output(
            ["identify", "-format", "%[fx:standard_deviation]", screenshot], text=True, timeout=10
        ))
        if 0.025 < contrast <= 0.5:
            return
        time.sleep(0.15)
    raise RuntimeError(f"Native Settings {name} screenshot has no readable foreground")


def smoke(binary, output, root):
    source = root / "neon.toml"
    original = b"schema_version = 2\n"
    source.write_bytes(original)
    prepared = os.environ.get("NEON_PINNED_FONTS")
    fonts = prepared_fonts(root, Path(prepared)) if prepared else settings_fonts(root)
    env = os.environ.copy()
    env.pop("WAYLAND_DISPLAY", None)
    env.update({"LIBGL_ALWAYS_SOFTWARE": "1", "XDG_SESSION_TYPE": "x11"})

    pages = ("playback", "picture", "audio", "subtitles", "controls", "streaming",
             "privacy", "appearance", "updates", "configuration", "about")
    for page in pages:
        process = subprocess.Popen([binary, "--dir", root, "settings", "--page", page],
                                   env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 20
            window = None
            while time.monotonic() < deadline and process.poll() is None:
                try:
                    windows = xdo("search", "--onlyvisible", "--name", "^Neon Settings$").splitlines()
                    if windows:
                        window = windows[-1]
                        break
                except subprocess.CalledProcessError:
                    pass
                time.sleep(0.2)
            if not window:
                if process.poll() is not None:
                    stdout, stderr = process.communicate()
                    raise RuntimeError(f"Native Settings exited before opening {page}: {stdout!r} {stderr!r}")
                raise RuntimeError(f"Native Settings {page} did not show a visible window")
            xdo("windowfocus", "--sync", window)
            time.sleep(0.5)
            capture(output, window, page)
            if page in ("picture", "subtitles", "configuration"):
                geometry = dict(line.split("=", 1) for line in xdo(
                    "getwindowgeometry", "--shell", window).splitlines() if "=" in line)
                width, height = int(geometry["WIDTH"]), int(geometry["HEIGHT"])
                # Scroll with real pointer events, not a screenshot-only widget fixture.
                xdo("mousemove", "--window", window, str(width * 3 // 4), str(height * 3 // 4))
                xdo("click", "--repeat", "14", "5")
                time.sleep(0.5)
                capture(output, window, f"{page}-bottom")
                xdo("click", "--repeat", "14", "4")
                time.sleep(0.5)
            if page == "picture":
                xdo("key", "ctrl+k")
                xdo("type", "subtitle")
                time.sleep(0.4)
                capture(output, window, "search")
                xdo("key", "Escape")
            if page in ("picture", "subtitles", "configuration", "about"):
                # Respect native logical-to-physical scaling during screenshot QA.
                scale = float(os.environ.get("WINIT_X11_SCALE_FACTOR", "1"))
                xdo("windowsize", window, str(round(560 * scale)), str(round(440 * scale)))
                time.sleep(0.5)
                capture(output, window, f"{page}-compact")
            if page in ("picture", "subtitles") and os.environ.get("NEON_SETTINGS_WIDE_QA") == "1":
                xdo("windowsize", window, "1480", "900")
                time.sleep(0.5)
                capture(output, window, f"{page}-wide")
            xdo("key", "ctrl+w")
            stdout, stderr = process.communicate(timeout=10)
            if process.returncode:
                raise RuntimeError(f"Native Settings {page} failed: {stdout!r} {stderr!r}")
            assert source.read_bytes() == original
            assert set(root.iterdir()) == {source, root / "fonts"}, "Read-only window changed installation"
            assert set((root / "fonts").iterdir()) == set(fonts), "Read-only window changed font inventory"
            for path, digest in fonts.items():
                assert hashlib.sha256(path.read_bytes()).digest() == digest, "Read-only window changed a font"
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()
    print("Native Settings pages opened, searched, resized, captured and closed cleanly")


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    output = Path("target/neon-settings")
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="neon-settings-") as directory:
        smoke(binary, output, Path(directory))
