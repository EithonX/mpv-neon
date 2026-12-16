#!/usr/bin/env python3
"""Headless end-to-end smoke test: generates synthetic clips and runs mpv with Neon plugin + UI."""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def run(cmd: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, text=True, capture_output=True)


def locate_binaries() -> tuple[Path, Path]:
    cli_name = "neon.exe" if sys.platform == "win32" else "neon"
    if sys.platform == "win32":
        plugin_name = "neon.dll"
    elif sys.platform == "darwin":
        plugin_name = "libneon.dylib"
    else:
        plugin_name = "libneon.so"

    for profile in ("debug", "release"):
        cli = ROOT / "target" / profile / cli_name
        plugin = ROOT / "target" / profile / plugin_name
        if cli.is_file() and plugin.is_file():
            return cli, plugin
    raise FileNotFoundError("Build the workspace first (cargo build --workspace).")


def generate_synthetic_clips(work_dir: Path) -> list[Path]:
    clips: list[Path] = []

    # 1. SDR 720p clip
    clip_720 = work_dir / "sdr_720p.mkv"
    res = run([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=24:duration=1",
        "-c:v", "libx264", "-preset", "ultrafast", str(clip_720),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg 720p failed: {res.stderr}")
    clips.append(clip_720)

    # 2. Low-BPP 1080p clip
    clip_1080 = work_dir / "low_bpp_1080p.mkv"
    res = run([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=24:duration=1",
        "-c:v", "libx264", "-b:v", "800k", "-preset", "ultrafast", str(clip_1080),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg 1080p failed: {res.stderr}")
    clips.append(clip_1080)

    # 3. Dual-sub MKV with Signs + Dialogue tracks and OP/ED chapters
    signs_srt = work_dir / "signs.srt"
    signs_srt.write_text("1\n00:00:00,100 --> 00:00:00,900\nSign: Tokyo Station\n", encoding="utf-8")
    dlg_srt = work_dir / "dialogue.srt"
    dlg_srt.write_text("1\n00:00:00,100 --> 00:00:00,900\nWelcome to Neon.\n", encoding="utf-8")
    meta = work_dir / "chapters.txt"
    meta.write_text(
        ";FFMETADATA1\n"
        "[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=OP\n"
        "[CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=Part A\n",
        encoding="utf-8",
    )
    clip_dual = work_dir / "dual_sub_anime.mkv"
    res = run([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=24:duration=1",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=1",
        "-i", str(signs_srt),
        "-i", str(dlg_srt),
        "-i", str(meta),
        "-map", "0:v", "-map", "1:a", "-map", "2:s", "-map", "3:s",
        "-map_metadata", "4",
        "-metadata:s:a:0", "language=jpn",
        "-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=Signs & Songs",
        "-metadata:s:s:1", "language=eng", "-metadata:s:s:1", "title=Full Dialogue",
        "-c:v", "libx264", "-preset", "ultrafast",
        "-c:a", "aac", "-c:s", "srt",
        str(clip_dual),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg dual-sub MKV failed: {res.stderr}")
    clips.append(clip_dual)

    return clips


def main() -> int:
    for tool in ("mpv", "ffmpeg"):
        if shutil.which(tool) is None:
            print(f"error: required tool '{tool}' not found on PATH", file=sys.stderr)
            return 1

    cli_bin, plugin_bin = locate_binaries()
    with tempfile.TemporaryDirectory(prefix="neon-e2e-") as td:
        tmp = Path(td)
        cfg_dir = tmp / "cfg"
        scripts_dir = cfg_dir / "scripts"
        scripts_dir.mkdir(parents=True, exist_ok=True)

        # 1. Run neon apply to generate neon.toml, mpv.conf, input.conf, script-opts
        res = run([str(cli_bin), "--dir", str(cfg_dir), "apply"])
        if res.returncode != 0:
            print(f"neon apply failed:\n{res.stdout}\n{res.stderr}", file=sys.stderr)
            return 1

        # 2. Install freshly built plugin and ui/neon_ui into config scripts/
        shutil.copy2(plugin_bin, scripts_dir / plugin_bin.name)
        shutil.copytree(ROOT / "ui" / "neon_ui", scripts_dir / "neon_ui")

        # 3. Generate synthetic clips
        clips = generate_synthetic_clips(tmp)

        # 4. Run headless mpv loading plugin and UI (use --no-config so older distro mpv
        #    versions still load the plugin and Lua UI cleanly without failing on 0.42-only flags).
        for clip in clips:
            mpv_res = run([
                "mpv",
                "--no-config",
                f"--config-dir={cfg_dir}",
                f"--script={scripts_dir / plugin_bin.name}",
                f"--script={scripts_dir / 'neon_ui'}",
                "--vo=null",
                "--ao=null",
                "--frames=10",
                "--idle=no",
                str(clip),
            ])
            combined = mpv_res.stdout + "\n" + mpv_res.stderr
            if mpv_res.returncode != 0:
                print(f"mpv failed on {clip.name} (rc={mpv_res.returncode}):\n{combined}", file=sys.stderr)
                return 1
            for bad in ("Lua error", "stack traceback", "plugin panicked"):
                if bad in combined:
                    print(f"Runtime error '{bad}' detected on {clip.name}:\n{combined}", file=sys.stderr)
                    return 1

        # 5. Run neon doctor and verify exit code 0
        doc_res = run([str(cli_bin), "--dir", str(cfg_dir), "doctor"])
        print(doc_res.stdout)
        if doc_res.returncode != 0:
            print(f"neon doctor failed (rc={doc_res.returncode}):\n{doc_res.stderr}", file=sys.stderr)
            return 1

    print("E2E smoke test PASSED: all clips played cleanly with plugin + UI and doctor exited 0.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
