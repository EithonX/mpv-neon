"""Exercise the actual terminal manager; no network or real installation."""
import errno
import fcntl
import hashlib
import json
import os
import pty
import select
import shutil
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


def destructive_confirmations():
    # Use a short actual path even on macOS (whose TMPDIR is usually long).
    with tempfile.TemporaryDirectory(prefix="neon-review-", dir=Path("/tmp").resolve()) as temporary:
        base = Path(temporary)

        def fixture(root):
            root.mkdir()
            managed = b"# generated configuration\n"
            (root / "mpv.conf").write_bytes(managed)
            (root / "installed-versions.json").write_text(json.dumps({
                "files": {"mpv.conf": ["fixture", hashlib.sha256(managed).hexdigest()]}
            }))
            (root / ".neon-ownership.json").write_text(json.dumps({
                "schema_version": 1, "config_files": ["mpv.conf", "installed-versions.json"],
                "runtime_files": []
            }))
            for name in ("neon.toml", "neon-calibration.json", "user.conf",
                         "neon-history.jsonl", "neon-moments.json", "media.mkv", "personal.txt"):
                (root / name).write_bytes(name.encode())

        def snapshot(root):
            return {str(path.relative_to(root)): (path.stat().st_ino, path.stat().st_mode,
                    path.read_bytes() if path.is_file() else None) for path in root.rglob("*")}

        recovery = base / "recovery"
        fixture(recovery)
        journal = recovery / ".neon-tx.json"
        journal.write_bytes(b"{broken journal")
        before = snapshot(recovery)
        code, output = terminal(["--dir", str(recovery), "recover", "journal"], [
            (b"Continue? [y/N]", b"\x1b"),
        ], width=44)
        assert code == 130 and b"Cancelled. Journal kept." in output, output
        assert snapshot(recovery) == before, "Cancelled journal recovery changed files"
        journal.unlink()
        (recovery / ".neon-ownership.json").unlink()
        verified = recovery / "scripts" / "pause_indicator_lite.lua"
        verified.parent.mkdir()
        verified.write_bytes(b"-- verified fixture\n")
        (recovery / "installed-versions.json").write_text(json.dumps({
            "files": {"scripts/pause_indicator_lite.lua": ["fixture",
                hashlib.sha256(verified.read_bytes()).hexdigest()]}
        }))
        before = snapshot(recovery)
        code, output = terminal(["--dir", str(recovery), "recover", "ownership"], [
            (b"Continue? [y/N]", b"\x1b"),
        ], width=44)
        assert code == 130 and b"Cancelled. Ownership unchanged." in output, output
        assert snapshot(recovery) == before, "Cancelled ownership recovery changed files"

        root = base / "owned"
        fixture(root)
        before = snapshot(root)
        for width, key in ((80, b"\r"), (96, b"\x1b"), (96, b"\x03")):
            code, output = terminal(["--dir", str(root), "uninstall"], [
                (b"Esc cancel", key),
            ], width=width)
            assert code == 130 and b"Cancelled. Nothing was changed." in output, output
            assert (b">  Keep unchanged" in output or "›  Keep unchanged".encode() in output), output
            assert b"Continue? [y/N]" not in output, output
            assert str(root).encode() in output and b"verified snapshots" in output, output
            for disclosure in (b"preferences", b"calibration", b"overrides", b"viewing history",
                               b"saved moments", b"media files", b"unverified data"):
                assert disclosure in output, output
            assert snapshot(root) == before, "Cancelled uninstall changed files or created a lock"

        # An existing stable manager lock must not be replaced or modified by a review.
        (root / ".neon-manager").touch()
        before = snapshot(root)
        code, output = terminal(["--dir", str(root), "uninstall"], [
            (b"Esc cancel", b"\x1b"),
        ], width=80)
        assert code == 130 and snapshot(root) == before, output

        # No clipping of the reviewed path or consequences in a narrow terminal.
        long_root = base / ("owned-" + "x" * 80)
        fixture(long_root)
        long_before = snapshot(long_root)
        for target, width, expected in ((root, 44, before), (long_root, 96, long_before)):
            code, output = terminal(["--dir", str(target), "uninstall"], [
                (b"Continue? [y/N]", b"n\n"),
            ], width=width)
            assert code == 130 and str(target).encode() in output, output
            assert b"verified snapshots" in output and b"unverified data" in output, output
            assert snapshot(target) == expected, "Declined uninstall changed files"
            for key in (b"\x1b", b"\x03", b"\r"):
                code, output = terminal(["--dir", str(target), "uninstall"], [
                    (b"Continue? [y/N]", key),
                ], width=width)
                assert code == 130 and b"Esc cancel" in output, output
                assert str(target).encode() in output and snapshot(target) == expected, output

        # Explicit accessible mode uses ordinary terminal input and no
        # cursor-control sequences, independent of terminal width.
        code, output = terminal(["--plain", "--dir", str(root), "uninstall"], [
            (b"Continue? [y/N]", b"n\n"),
        ], width=96)
        assert code == 130 and b"\x1b[" not in output and snapshot(root) == before, output

        # Even an extremely small ANSI terminal can cancel its full text review.
        code, output = terminal(["--dir", str(root), "uninstall"], [
            (b"Continue? [y/N]", b"\x1b"),
        ], width=24, height=8)
        assert code == 130 and b"Esc cancel" in output and snapshot(root) == before, output

        # Deliberate affirmative selection and narrow typed confirmation affect
        # only the reviewed files, never the fixture's private/media contents.
        for width, steps in (
            (80, [(b"Esc cancel", b"\x1b[B\r")]),
            (44, [(b"Continue? [y/N]", b"yes\r")]),
        ):
            target = base / f"approve-{width}"
            fixture(target)
            code, output = terminal(["--dir", str(target), "uninstall"], steps, width=width)
            assert code == 0, output
            assert not (target / "mpv.conf").exists(), output
            for kept in ("neon.toml", "neon-calibration.json", "user.conf",
                         "neon-history.jsonl", "neon-moments.json", "media.mkv", "personal.txt"):
                assert (target / kept).read_bytes() == kept.encode(), output

        # Purge remains typed consent, not a selectable/destructive default.
        code, output = terminal(["--dir", str(root), "uninstall", "--purge-user"], [
            (b"Type purge to confirm:", b"yes\n"),
        ], width=96)
        assert code == 130 and b"Keep unchanged" not in output, output
        for disclosure in (b"Remove permanently", b"calibration", b"saved moments",
                           b"media files", b"unverified or unrelated data"):
            assert disclosure in output, output
        assert snapshot(root) == before, output
        for key in (b"\x1b", b"\x03", b"\r", b"purgeX\r"):
            code, output = terminal(["--dir", str(root), "uninstall", "--purge-user"], [
                (b"Type purge to confirm:", key),
            ], width=44)
            assert code == 130 and snapshot(root) == before, output

        target = base / "approve-purge"
        fixture(target)
        code, output = terminal(["--dir", str(target), "uninstall", "--purge-user"], [
            (b"Type purge to confirm:", b"purge\r"),
        ], width=44)
        assert code == 0, output
        assert not (target / "neon.toml").exists() and not (target / "neon-history.jsonl").exists(), output
        assert (target / "media.mkv").read_bytes() == b"media.mkv"
        assert (target / "personal.txt").read_bytes() == b"personal.txt"

        # Review local-data repair counts without actually discarding records.
        data_root = base / "data"
        data_root.mkdir()
        (data_root / "neon.toml").write_text("schema_version = 2\n")
        media = data_root / "movie.mkv"
        media.write_bytes(b"synthetic media")
        record = {"path": str(media), "title": "Movie", "time_pos": 50, "duration": 100,
                  "record_id": "a" * 32}
        (data_root / "neon-history.jsonl").write_text(json.dumps(record) + "\ninvalid\n")
        (data_root / "neon-moments.json").write_text(json.dumps({"version": 1, "media": [
            {"key": "a" * 64, "items": [
                {"id": "b" * 32, "time_ms": 5000, "label": "Moment"}, {"id": "invalid"}
            ]},
            {"key": "invalid", "items": []}
        ]}))
        before = snapshot(data_root)
        for command, store, disclosures in (
            (["history", "clear"], "neon-history.jsonl",
             (b"Media, preferences", b"Close all player windows", b"restore removed entries")),
            (["history", "repair"], "neon-history.jsonl",
             (b"Valid local records to keep: 1", b"Invalid, duplicate or over-limit records to discard: 1",
              b"Oversized titles to shorten: 0", b"Discarded data cannot be recovered")),
            (["moments", "repair"], "neon-moments.json",
             (b"Moments to keep: 1", b"Invalid, duplicate or over-limit records to discard: 1",
              b"Malformed media groups to discard: 1", b"Discarded data cannot be recovered")),
        ):
            for width in (80, 96):
                code, output = terminal(["--dir", str(data_root), *command], [
                    (b"Esc cancel", b"\r"),
                ], width=width)
                assert code == 130 and b"Cancelled." in output, output
                assert (b">  Keep unchanged" in output or "›  Keep unchanged".encode() in output), output
                assert b"Continue? [y/N]" not in output and str(data_root / store).encode() in output, output
                for disclosure in disclosures:
                    assert disclosure in output, output
                assert snapshot(data_root) == before, "Cancelled review changed local data or locks"


def main():
    destructive_confirmations()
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
        # The settings reference is release documentation and must work without an install.
        reference = subprocess.run([BIN, "--dir", install, "config", "reference"],
                                   check=True, capture_output=True)
        assert b"# [audio]" in reference.stdout and b"# default_volume =" in reference.stdout and not install.exists(), reference

        preferences = base / "preferences"
        preferences.mkdir()
        preferences_path = preferences / "neon.toml"
        preferences_path.write_text("schema_version = 2\n")
        editor = base / "editor"
        editor.write_text('#!/bin/sh\ntest -f "$1" || exit 3\nprintf "# edited\\n" > "$1"\n')
        editor.chmod(0o700)
        editor_env = dict(os.environ, EDITOR=str(editor))
        result = subprocess.run([BIN, "--dir", preferences, "config", "edit", "user.conf"],
                                env=editor_env, check=True, capture_output=True)
        assert (preferences / "user.conf").read_text() == "# edited\n", result
        assert b"Created override:" in result.stdout and b"After saving" in result.stdout

        # An explicit failed editor command cannot claim the file was opened.
        editor.write_text("#!/bin/sh\nexit 7\n")
        failed = subprocess.run([BIN, "--dir", preferences, "config", "edit", "user.conf"],
                                env=editor_env, capture_output=True)
        assert failed.returncode != 0 and b"Editor exited unsuccessfully" in failed.stderr, failed
        assert b"After saving" not in failed.stdout and (preferences / "user.conf").read_text() == "# edited\n"

        # No new override or editor process while an interrupted update is pending.
        journal = preferences / ".neon-tx.json"
        journal.write_text("{}")
        failed = subprocess.run([BIN, "--dir", preferences, "config", "edit", "user-input.conf"],
                                env=editor_env, capture_output=True)
        assert failed.returncode != 0 and not (preferences / "user-input.conf").exists(), failed
        journal.unlink()

        result = subprocess.run([BIN, "--dir", preferences, "config", "set", "audio.default_volume", "81"],
                                check=True, capture_output=True)
        assert b"Preference saved" in result.stderr and "81" in preferences_path.read_text(), result
        export = base / "preferences.toml"
        result = subprocess.run([BIN, "--dir", preferences, "config", "export", export],
                                check=True, capture_output=True)
        before_export = export.read_bytes()
        assert b"Preferences exported" in result.stdout and b"81" in before_export, result
        refused = subprocess.run([BIN, "--dir", preferences, "config", "export", export],
                                 capture_output=True)
        assert refused.returncode != 0 and export.read_bytes() == before_export, refused
        result = subprocess.run([BIN, "--dir", preferences, "config", "reset", "audio.default_volume"],
                                check=True, capture_output=True)
        assert b"Preference reset" in result.stderr, result
        result = subprocess.run([BIN, "--dir", preferences, "config", "undo", "--apply"],
                                check=True, capture_output=True)
        assert b"Previous preferences restored" in result.stderr and "81" in preferences_path.read_text(), result
        # The update channel is active immediately, not after reopening the player.
        for action, extra, expected, message in (
            ("set", ["beta"], "beta", b"Release channel saved"),
            ("reset", [], "stable", b"Release channel reset"),
        ):
            result = subprocess.run([BIN, "--dir", preferences, "config", action, "updates.channel", *extra],
                                    check=True, capture_output=True)
            assert message in result.stderr and b"Reopen" not in result.stderr, result
            status = subprocess.run([BIN, "--dir", preferences, "status", "--json"], capture_output=True)
            assert json.loads(status.stdout)["channel"] == expected, status

        # Preset selection has exactly one truthful outcome, including repeated selection.
        args = [BIN, "--dir", preferences, "preset", "potplayer"]
        changed = subprocess.run(args, check=True, capture_output=True)
        assert b"PotPlayer preset saved. Reopen Neon to apply it." in changed.stderr, changed
        assert b"Preference saved." not in changed.stderr and b"Preset applied." not in changed.stderr
        before = {name: (preferences / name).read_bytes() for name in
                  ("neon.toml", "neon.previous.toml", "input.conf")}
        same = subprocess.run(args, check=True, capture_output=True)
        assert b"PotPlayer preset already selected. Nothing changed." in same.stderr, same
        assert b"preset saved" not in same.stderr and b"switched" not in same.stderr
        assert before == {name: (preferences / name).read_bytes() for name in before}

        root = base / "existing"
        root.mkdir()
        (root / "neon.toml").write_text("schema_version = 2\n")
        before = set(root.iterdir())
        local_status = subprocess.run([BIN, "--dir", root, "status", "--json"], capture_output=True)
        status = json.loads(local_status.stdout)
        assert local_status.returncode != 0 and status["status"] == "unverified_build", local_status
        assert Path(status["install_root"]).resolve() == root.resolve() and status["runtime_checked"] is False and status["release_notes_url"] is None, status
        assert status["quality_profile_source"] == "unmeasured estimate", status
        text_status = subprocess.run([BIN, "--dir", root, "status"], capture_output=True)
        assert b"Remote release: not checked" in text_status.stdout and b"Playback runtime: not checked" in text_status.stdout
        assert b"Installation:" in text_status.stdout and str(root).encode() in text_status.stdout
        assert b"Exact-release repair requires" in text_status.stdout and b"neon repair to restore" not in text_status.stdout
        assert set(root.iterdir()) == before, "Status created files"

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
        assert rows[0]["resume"] == "ready"
        stable_id = rows[0]["id"]
        assert len(stable_id) == 12 and all(c in "0123456789abcdef" for c in stable_id)
        record["time_pos"] = 99
        write_history()
        finished = subprocess.run([BIN, "--dir", root, "history"], check=True, capture_output=True)
        assert b"no resume position" in finished.stdout and b"No resumable local items" in finished.stdout, finished
        assert b"Resume with neon history resume" not in finished.stdout
        assert list_history()[0]["resume"] == "no_position"
        record["time_pos"] = 55
        write_history()
        assert list_history()[0]["id"] == stable_id, "Progress change invalidated record identity"
        record["record_id"] = "b" * 32
        write_history()
        rows = list_history()
        assert rows[0]["id"] != stable_id, "New record incarnation reused stale identity"
        record["title"] = "Movie\nSecond line\u202e\u001b[31m"
        write_history()
        rendered = subprocess.run([BIN, "--dir", root, "history"], check=True, capture_output=True, text=True).stdout
        row = next(line for line in rendered.splitlines() if rows[0]["id"] in line)
        assert "Movie Second line" in row and "\u202e" not in rendered and "\u001b" not in rendered
        assert list_history()[0]["item"]["title"] == record["title"]
        record["title"] = "Movie"
        write_history()
        valid_history = history.read_text()
        fake_bin = base / "fake-bin"
        fake_bin.mkdir()
        fake_mpv = fake_bin / "mpv"
        fake_mpv.write_text(
            '#!/bin/sh\nif [ "$1" = --version ]; then echo "mpv 0.42.0"; exit 0; fi\n'
            '{ printf "%s\\n" "${NEON_HISTORY_RESUME-}"; printf "%s\\n" "$@"; } > "$NEON_CAPTURE.tmp"\n'
            'mv "$NEON_CAPTURE.tmp" "$NEON_CAPTURE"\n'
        )
        fake_mpv.chmod(0o700)
        captured = base / "mpv-args"
        env = dict(os.environ, PATH=str(fake_bin) + os.pathsep + os.environ["PATH"],
                   NEON_CAPTURE=str(captured), NEON_HISTORY_RESUME="inherited-stale", NEON_PRIVATE="0")
        refused = subprocess.run([BIN, "--dir", root, "open", str(media)], env=env, capture_output=True)
        assert refused.returncode != 0 and b"neon open --safe" in refused.stderr and not captured.exists(), refused
        playback_root = base / "playback"
        plugin = "libneon.dylib" if sys.platform == "darwin" else "libneon.so"
        sources = {
            f"scripts/{plugin}": BIN.with_name(plugin),
            **{
                f"scripts/neon_ui/{name}": Path(__file__).resolve().parent.parent / "ui" / "neon_ui" / name
                for name in ("main.lua", "pages.lua", "renderer.lua", "widgets.lua", "neon_i18n.lua")
            },
        }
        files = {}
        for relative, source in sources.items():
            dest = playback_root / relative
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, dest)
            files[relative] = ["fixture", hashlib.sha256(dest.read_bytes()).hexdigest()]
        (playback_root / "neon.toml").write_text('schema_version = 2\n[hardware]\ntier = "lite"\n')
        (playback_root / "neon-history.jsonl").write_text(valid_history)
        (playback_root / ".neon-ownership.json").write_text(json.dumps({
            "schema_version": 1, "config_files": list(files) + ["installed-versions.json"], "runtime_files": []
        }))
        (playback_root / "installed-versions.json").write_text(json.dumps({"files":files}))
        def launch(args, target=playback_root):
            captured.unlink(missing_ok=True)
            result = subprocess.run([BIN, "--dir", target, *args], env=env, capture_output=True)
            assert result.returncode == 0, result.stderr
            for _ in range(100):
                if captured.exists():
                    return captured.read_text().splitlines()
                time.sleep(0.02)
            raise AssertionError("Player launch was not captured")
        safe = launch(["open", "--safe", str(media)], root)
        assert "--no-config" in safe and "--load-scripts=no" in safe, safe
        assert not (root / ".neon-manager").exists()
        opened = launch(["open", str(media)])
        assert opened[0] == "" and "--start=0" not in opened, opened
        uri_media = base / "বাংলা Film #100%.mkv"
        localhost_uri = uri_media.as_uri().replace("file:///", "file://localhost/")
        for uri in (uri_media.as_uri(), localhost_uri, uri_media.as_uri().replace("file:///", "file:/")):
            opened = launch(["open", uri])
            assert opened[-2:] == ["--", str(uri_media)], opened
        opened = launch(["open", "--", "--no-pause", str(uri_media)])
        assert opened[-3:] == ["--", "--no-pause", str(uri_media)], opened
        for bad in ("file://server/share/a.mkv", "file:relative.mkv", "file:///tmp/a%ZZ.mkv",
                    "file:///tmp/a%FF.mkv", "file:///tmp/a#fragment",
                    "file://localhost/%2fserver/share/a.mkv"):
            for safe_args in ([], ["--safe"]):
                captured.unlink(missing_ok=True)
                refused = subprocess.run([BIN, "--dir", playback_root, "open", *safe_args, bad],
                                         env=env, capture_output=True)
                assert refused.returncode != 0 and b"file URI" in refused.stderr and not captured.exists(), refused

        captured.unlink(missing_ok=True)
        stale_resume = subprocess.run([BIN, "--dir", playback_root, "history", "resume", stable_id], env=env, capture_output=True)
        assert stale_resume.returncode != 0 and not captured.exists(), stale_resume
        resumed = launch(["history", "resume", rows[0]["id"]])
        assert json.loads(resumed[0]) == {"path":str(media),"time_pos":55,"duration":100,"record_id":"b"*32}, resumed
        assert "--start=0" in resumed and "--resume-playback=no" in resumed
        assert resumed[resumed.index("--")+1:] == [str(media)]
        captured.unlink()
        private_resume = subprocess.run(
            [BIN,"--dir",playback_root,"history","resume",rows[0]["id"]],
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
        code, output = terminal(["--plain", "--dir", str(root), "settings", "--terminal"], [
            (b"settings >", b"help\n"),
            (b"Type a setting key to edit it.", b"review\n"),
            (b"No preference changes to review.", b"apply\n"),
            (b"No changes to save.", b"audio.default_volume\n"),
            (b"Enter TOML value", b"93\n"),
            (b"settings * >", b"review\n"),
            (b"audio.default_volume:", b"quit\n"),
            (b"Unsaved preferences. Apply or discard before quitting.", b"discard\n"),
            (b"Unsaved preferences discarded.", b"quit\n"),
        ], width=44, height=16)
        assert code == 0 and b"Preferences saved." not in output, output
        assert (root / "neon.toml").read_text() == "schema_version = 2\n"
        archive = root / ".neon-release"
        archive.write_bytes(b"cached release")
        hash_value = hashlib.sha256(archive.read_bytes()).hexdigest()
        receipt = root / "installed-versions.json"
        receipt.write_text(json.dumps({"files": {"neon": [hash_value, hash_value]}, "release_tag": "v0.1.0"}))
        result = subprocess.run([BIN, "--dir", root, "cache", "--json"], check=True, capture_output=True)
        assert json.loads(result.stdout)["release_verified"]
        # Partial and unverified inspections report distinct nonzero outcomes.
        archive.write_bytes(b"tampered release")
        unverified = subprocess.run([BIN, "--dir", root, "cache", "--json"], capture_output=True)
        report = json.loads(unverified.stdout)
        assert unverified.returncode != 0 and report["status"] == "unverified", unverified
        assert report["release_present"] and not report["release_verified"], report
        refused = subprocess.run([BIN, "--dir", root, "cache", "clear", "--yes"], capture_output=True)
        assert refused.returncode != 0 and archive.read_bytes() == b"tampered release", refused
        archive.write_bytes(b"cached release")
        shader_dir = root / "cache" / "shaders"
        shader_dir.mkdir(parents=True)
        sentinel = base / "cache-sentinel"
        sentinel.write_bytes(b"outside cache")
        (shader_dir / "redirect").symlink_to(sentinel)
        partial = subprocess.run([BIN, "--dir", root, "cache", "--json"], capture_output=True)
        report = json.loads(partial.stdout)
        assert partial.returncode != 0 and report["status"] == "partial" and report["shader_error"], partial
        assert sentinel.read_bytes() == b"outside cache" and archive.exists()
        (shader_dir / "redirect").unlink()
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
