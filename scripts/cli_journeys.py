"""Exercise the actual terminal manager; no network or real installation."""
import errno
import fcntl
import hashlib
import json
import os
import pty
import select
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

BIN = Path(sys.argv[1]).resolve()


def terminal(args, steps, width=96, height=28):
    pid, fd = pty.fork()
    if pid == 0:
        os.environ.pop("CI", None)
        os.environ.pop("NEON_NONINTERACTIVE", None)
        os.environ.update(TERM="xterm-256color", NO_COLOR="1")
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        os.execv(BIN, [str(BIN), *args])
    transcript = bytearray()
    all_output = bytearray()
    deadline = time.monotonic() + 12
    index = 0
    try:
        while time.monotonic() < deadline:
            readable, _, _ = select.select([fd], [], [], 0.2)
            if not readable:
                continue
            try:
                chunk = os.read(fd, 8192)
            except OSError as exc:
                if exc.errno == errno.EIO:
                    break
                raise
            if not chunk:
                break
            transcript.extend(chunk)
            all_output.extend(chunk)
            if index < len(steps):
                expected, key = steps[index]
                if expected in transcript:
                    os.write(fd, key)
                    index += 1
                    transcript.clear()
        else:
            raise AssertionError(f"Terminal interaction timed out; last output: {transcript!r}")
        assert index == len(steps), (index, transcript)
        _, status = os.waitpid(pid, 0)
        pid = None
        return os.waitstatus_to_exitcode(status), bytes(all_output)
    finally:
        os.close(fd)
        if pid:
            try:
                os.kill(pid, 9)
                os.waitpid(pid, 0)
            except ProcessLookupError:
                pass


def main():
    with tempfile.TemporaryDirectory(prefix="neon-cli-journey-") as temporary:
        base = Path(temporary)
        install = base / "new"
        code, output = terminal(["--dir", str(install), "install"], [
            (b"Install Neon", b"\x03"),
        ])
        assert code == 130 and b"cancelled" in output.lower(), output
        assert not install.exists(), "Cancelled installation created a directory"
        code, output = terminal(["--plain", "--dir", str(install), "install"], [
            (b"Choose", b"q\n"),
        ], width=40, height=12)
        assert code == 130 and not install.exists(), output
        root = base / "existing"
        root.mkdir()
        (root / "neon.toml").write_text("schema_version = 2\n")
        before = set(root.iterdir())
        result = subprocess.run([BIN, "--dir", root, "config", "preview", "--json"], check=True, capture_output=True)
        assert b"release_default" in result.stdout
        assert set(root.iterdir()) == before, "Read-only preview mutated installation"
        result = subprocess.run([BIN, "--dir", root, "inspect", "https://example.invalid/video"], capture_output=True)
        assert result.returncode != 0 and b"local media file" in result.stderr
        assert set(root.iterdir()) == before
        result = subprocess.run([BIN, "--dir", install, "status", "--json"], capture_output=True)
        assert result.returncode != 0 and json.loads(result.stdout)["status"] == "error"
        result = subprocess.run([BIN, "--dir", root, "inspect", "https://example.invalid/video", "--json"], capture_output=True)
        assert result.returncode != 0 and json.loads(result.stdout)["status"] == "error"
        media = base / "movie.mkv"
        media.write_bytes(b"untouched media")
        history = root / "neon-history.jsonl"
        record = {"path": str(media), "title": "Movie", "time_pos": 50, "duration": 100, "record_id": "a" * 32}
        def write_history():
            history.write_text(json.dumps(record) + "\n")
        def list_history():
            result = subprocess.run([BIN, "--dir", root, "history", "--json"], check=True, capture_output=True)
            return json.loads(result.stdout)
        write_history()
        rows = list_history()
        assert len(rows) == 1 and rows[0]["item"]["record_id"] == record["record_id"]
        stable_id = rows[0]["id"]
        assert len(stable_id) == 12 and all(c in "0123456789abcdef" for c in stable_id)
        record["time_pos"] = 55
        write_history()
        assert list_history()[0]["id"] == stable_id, "Progress change invalidated record identity"
        record["record_id"] = "b" * 32
        write_history()
        rows = list_history()
        assert rows[0]["id"] != stable_id, "New record incarnation reused stale identity"
        valid_history = history.read_text()
        fake_bin = base / "fake-bin"
        fake_bin.mkdir()
        fake_mpv = fake_bin / "mpv"
        fake_mpv.write_text(
            '#!/bin/sh\n{ printf "%s\\n" "${NEON_HISTORY_RESUME-}"; printf "%s\\n" "$@"; } > "$NEON_CAPTURE.tmp"\n'
            'mv "$NEON_CAPTURE.tmp" "$NEON_CAPTURE"\n'
        )
        fake_mpv.chmod(0o700)
        captured = base / "mpv-args"
        env = dict(os.environ, PATH=str(fake_bin) + os.pathsep + os.environ["PATH"],
                   NEON_CAPTURE=str(captured), NEON_HISTORY_RESUME="inherited-stale", NEON_PRIVATE="0")
        def launch(args):
            captured.unlink(missing_ok=True)
            result = subprocess.run([BIN, "--dir", root, *args], env=env, capture_output=True)
            assert result.returncode == 0, result.stderr
            for _ in range(100):
                if captured.exists():
                    return captured.read_text().splitlines()
                time.sleep(0.02)
            raise AssertionError("Player launch was not captured")
        opened = launch(["open", str(media)])
        assert opened[0] == "" and "--start=0" not in opened, opened
        captured.unlink(missing_ok=True)
        stale_resume = subprocess.run([BIN, "--dir", root, "history", "resume", stable_id], env=env, capture_output=True)
        assert stale_resume.returncode != 0 and not captured.exists(), stale_resume
        resumed = launch(["history", "resume", rows[0]["id"]])
        assert json.loads(resumed[0]) == {"path":str(media),"time_pos":55,"duration":100,"record_id":"b"*32}, resumed
        assert "--start=0" in resumed and "--resume-playback=no" in resumed
        assert resumed[resumed.index("--")+1:] == [str(media)]
        captured.unlink()
        private_resume = subprocess.run(
            [BIN,"--dir",root,"history","resume",rows[0]["id"]],
            env=dict(env,NEON_PRIVATE="1"),capture_output=True)
        assert private_resume.returncode!=0 and not captured.exists(), private_resume
        history.write_text(valid_history + "invalid entry\n")
        corrupt = subprocess.run([BIN, "--dir", root, "history", "--json"], capture_output=True)
        assert corrupt.returncode != 0 and "line 2" in json.loads(corrupt.stdout)["error"], corrupt
        assert history.read_text() == valid_history + "invalid entry\n"
        denied = subprocess.run([BIN, "--dir", root, "history", "clear"], capture_output=True, stdin=subprocess.DEVNULL)
        assert denied.returncode != 0 and history.exists()
        subprocess.run([BIN, "--dir", root, "history", "clear", "--yes"], check=True, capture_output=True)
        assert not history.exists() and media.read_bytes() == b"untouched media"
        # A narrow terminal must show the entire destructive target, not an ellipsis.
        long_root = base / ("target-" + "x" * 80)
        long_root.mkdir()
        (long_root / "neon.toml").write_text("schema_version = 2\n")
        long_history = long_root / "neon-history.jsonl"
        long_history.write_text(valid_history)
        code, output = terminal(["--dir", str(long_root), "history", "clear"], [
            (b"Continue? [y/N]", b"n\n"),
        ], width=44, height=28)
        assert code == 130 and long_history.read_text() == valid_history, output
        assert str(long_history).encode() in output, output
        code, output = terminal(["--dir", str(long_root), "history", "clear"], [
            (b"Continue? [y/N]", b"y\n"),
        ], width=44, height=28)
        assert code == 0 and not long_history.exists(), output
        assert str(long_history).encode() in output, output
        # EOF is not consent to discard a dirty preference draft.
        code, output = terminal(["--dir", str(root), "settings", "--terminal"], [
            (b"settings >", b"audio.default_volume\n"),
            (b"Enter TOML value", b"93\n"),
            (b"settings * >", b"\x04"),
        ])
        assert code != 0 and b"unsaved" in output.lower(), output
        assert (root / "neon.toml").read_text() == "schema_version = 2\n"
        archive = root / ".neon-release"
        archive.write_bytes(b"cached release")
        hash_value = hashlib.sha256(archive.read_bytes()).hexdigest()
        receipt = root / "installed-versions.json"
        receipt.write_text(json.dumps({"files": {"neon": [hash_value, hash_value]}, "release_tag": "v0.1.0"}))
        result = subprocess.run([BIN, "--dir", root, "cache", "--json"], check=True, capture_output=True)
        assert json.loads(result.stdout)["release_verified"]
        denied = subprocess.run([BIN, "--dir", root, "cache", "clear"], capture_output=True, stdin=subprocess.DEVNULL)
        assert denied.returncode != 0 and archive.exists()
        subprocess.run([BIN, "--dir", root, "cache", "clear", "--yes"], check=True, capture_output=True)
        assert not archive.exists() and receipt.exists()
        # Missing ownership must fail closed before an offline mutation, even if
        # a versions receipt exists. Then isolate the corrupt versions receipt.
        missing = subprocess.run([BIN, "--dir", root, "update", "--offline", "--yes"], capture_output=True, timeout=5)
        assert missing.returncode != 0 and b"Ownership receipt is missing" in missing.stderr, missing
        ownership = root / ".neon-ownership.json"
        assert not ownership.exists()
        ownership.write_text(json.dumps({"schema_version":1,"config_files":["installed-versions.json"],"runtime_files":[]}))
        # A corrupt versions receipt is not a blank install, even with force.
        receipt.write_text("{corrupt", encoding="utf-8")
        for update in (["update", "--yes"], ["update", "--force", "--yes"], ["update", "--offline", "--yes"]):
            result = subprocess.run([BIN, "--dir", root, *update], capture_output=True, timeout=5)
            assert result.returncode != 0 and b"Cannot read installed versions receipt" in result.stdout + result.stderr, result
            assert receipt.read_text() == "{corrupt"

    print("CLI journeys passed")


if __name__ == "__main__":
    main()
