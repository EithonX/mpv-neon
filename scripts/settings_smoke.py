"""Smoke the real desktop window rather than a simulated settings renderer."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

binary = Path(sys.argv[1]).resolve()


def xdo(*args):
    return subprocess.run(["xdotool", *args], check=True, capture_output=True, text=True).stdout.strip()


with tempfile.TemporaryDirectory(prefix="neon-settings-") as directory:
    root = Path(directory)
    source = root / "neon.toml"
    original = b"schema_version = 2\n"
    source.write_bytes(original)
    env = os.environ.copy()
    env.pop("WAYLAND_DISPLAY", None)
    env.update({"LIBGL_ALWAYS_SOFTWARE": "1", "XDG_SESSION_TYPE": "x11"})
    process = subprocess.Popen([binary, "--dir", root, "settings"], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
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
                raise RuntimeError(f"Native Settings exited before opening a window: {stdout!r} {stderr!r}")
            raise RuntimeError("Native Settings process remained alive but no visible window appeared")
        xdo("windowfocus", "--sync", window)
        xdo("key", "ctrl+k")
        xdo("type", "subtitle")
        xdo("key", "Escape")
        xdo("windowsize", window, "560", "440")
        time.sleep(0.5)
        xdo("key", "ctrl+w")
        stdout, stderr = process.communicate(timeout=10)
        if process.returncode:
            raise RuntimeError(f"Settings failed: {stdout!r} {stderr!r}")
        assert source.read_bytes() == original
        assert set(root.iterdir()) == {source}, "Read-only window changed installation"
        print("Native Settings opened, searched, resized and closed cleanly")
    finally:
        if process.poll() is None:
            process.kill()
            process.communicate()
