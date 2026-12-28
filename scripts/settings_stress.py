"""Opt-in Linux/X11 stress of the real native Settings entry point.

Run under an authenticated Xvfb with pinned fonts (NEON_PINNED_FONTS).
The fake local mpv only delays --version, making overlapping inspections
observable without network, GPU workloads, or changing a real installation.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import threading
import time

from settings_smoke import capture, prepared_fonts, settings_fonts, xdo


def process_sample(pid):
    proc = Path("/proc") / str(pid)
    status = dict(
        line.split(":", 1) for line in (proc / "status").read_text().splitlines()
        if ":" in line
    )
    # Linux records a thread's direct children on that thread's task entry.
    children = set()
    for task in (proc / "task").iterdir():
        try:
            children.update((task / "children").read_text().split())
        except FileNotFoundError:
            pass
    return {
        "rss_kib": int(status["VmRSS"].split()[0]),
        "threads": int(status["Threads"]),
        "children": len(children),
    }


def probe_lifetimes(path):
    """Read atomic append-only fixture events, not the sandbox's PID namespace."""
    active = set()
    starts = 0
    peak = 0
    if path.exists():
        for line in path.read_text().splitlines():
            event, pid = line.split()
            if event == "start":
                starts += 1
                active.add(pid)
                peak = max(peak, len(active))
            elif event == "end":
                active.discard(pid)
    return starts, peak, len(active)


class ManagerOutput:
    """Drain both manager pipes continuously, keeping only bounded byte tails."""

    def __init__(self, process, limit=4096):
        self.process = process
        self.limit = limit
        self.lock = threading.Lock()
        self.buffers = [bytearray(), bytearray()]
        self.workers = [
            threading.Thread(target=self.drain, args=(stream, index), daemon=True)
            for index, stream in enumerate((process.stdout, process.stderr))
        ]
        for worker in self.workers:
            worker.start()

    def drain(self, stream, index):
        with stream:
            while chunk := stream.read(8192):
                with self.lock:
                    buffer = self.buffers[index]
                    buffer.extend(chunk)
                    if len(buffer) > self.limit:
                        del buffer[:-self.limit]

    def snapshot(self):
        with self.lock:
            tails = tuple(bytes(buffer).decode("utf-8", errors="replace") for buffer in self.buffers)
        return *tails, any(worker.is_alive() for worker in self.workers)

    def wait(self, timeout):
        self.process.wait(timeout=timeout)
        deadline = time.monotonic() + 1
        for worker in self.workers:
            worker.join(max(0, deadline - time.monotonic()))
        return self.snapshot()


def wait_window(process):
    deadline = time.monotonic() + 20
    last_x11_error = ""
    while time.monotonic() < deadline and process.poll() is None:
        try:
            windows = xdo("search", "--onlyvisible", "--name", "^Neon Settings$").splitlines()
            if windows:
                window = windows[-1]
                # This is the uniquely named window launched in a dedicated display.
                xdo("windowfocus", "--sync", window)
                return window
        except subprocess.CalledProcessError as exc:
            last_x11_error = str(exc.stderr or "")[-1024:]
        time.sleep(.1)
    if process.poll() is not None:
        raise RuntimeError(f"Settings exited before opening a visible window (code {process.returncode})")
    raise RuntimeError(
        "Settings did not open a visible window within 20 seconds"
        + (f"; last X11 error: {last_x11_error}" if last_x11_error else "")
    )


def stress(binary, seed, iterations, report):
    rng = random.Random(seed)
    result = {"seed": seed, "iterations": iterations, "status": "failed"}
    samples = []
    stop = threading.Event()
    process = None
    manager_output = None
    sampler = None
    try:
        with tempfile.TemporaryDirectory(prefix="neon-settings-stress-") as directory:
            root = Path(directory)
            config = root / "config"
            config.mkdir()
            source = config / "neon.toml"
            original = b'schema_version=2\n[audio]\nalang=["en","ja","bn","ko","hi","es","fr","ar","he","zh","nn","de"]\n'
            source.write_bytes(original)
            if prepared := os.environ.get("NEON_PINNED_FONTS"):
                fonts = prepared_fonts(config, Path(prepared))
            else:
                fonts = settings_fonts(config)
            fixture = root / "bin"
            fixture.mkdir()
            probe_log = root / "mpv-probes.log"
            # Only the synthetic child's PATH is changed. No real mpv is run.
            mpv = fixture / "mpv"
            mpv.write_text(
                '#!/bin/sh\n'
                'printf "start %s\\n" "$$" >> "$NEON_STRESS_PROBE_LOG"\n'
                'sleep 2\n'
                'printf "end %s\\n" "$$" >> "$NEON_STRESS_PROBE_LOG"\n'
                'printf "mpv 0.42.0\\n"\n'
            )
            mpv.chmod(0o700)
            env = os.environ.copy()
            env.pop("WAYLAND_DISPLAY", None)
            env.update({
                "PATH": f"{fixture}{os.pathsep}{env['PATH']}",
                "NEON_STRESS_PROBE_LOG": str(probe_log),
                "LIBGL_ALWAYS_SOFTWARE": "1",
                "XDG_SESSION_TYPE": "x11",
                "WINIT_X11_SCALE_FACTOR": "1",
            })
            process = subprocess.Popen(
                [binary, "--dir", config, "settings", "--page", "playback"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            )
            manager_output = ManagerOutput(process)

            def sample():
                while not stop.is_set() and process.poll() is None:
                    try:
                        samples.append(process_sample(process.pid))
                    except (FileNotFoundError, ProcessLookupError, KeyError):
                        break
                    stop.wait(.02)

            sampler = threading.Thread(target=sample)
            sampler.start()
            window = wait_window(process)
            xdo("windowsize", window, "1060", "710")
            # At this fixed logical viewport the Reload files button sits in the
            # first semantic section row at the right edge of the bounded column.
            # Probe invocation count below fails if clicks do not reach the control.
            time.sleep(.2)
            xdo("mousemove", "--window", window, "911", "33")
            burst = min(48, max(16, iterations))
            xdo("click", "--repeat", str(burst), "--delay", "12", "1")
            # Let the initial and one coalesced refresh complete. Fixture
            # events independently measure overlapping lifetimes even when
            # sandboxed /proc hides child PIDs.
            deadline = time.monotonic() + 12
            starts, peak, outstanding = probe_lifetimes(probe_log)
            while time.monotonic() < deadline and (starts < 2 or outstanding):
                time.sleep(.05)
                starts, peak, outstanding = probe_lifetimes(probe_log)
            if starts < 2:
                raise AssertionError("Reload burst did not exercise a second local mpv inspection")
            if outstanding:
                raise AssertionError("Local inspection did not settle within twelve seconds")
            burst_samples = list(samples)
            result["reload_attempts"] = burst
            result["inspection_starts"] = starts
            result["peak_overlapping_inspections"] = peak
            result["peak_observed_proc_children"] = max(s["children"] for s in burst_samples)
            result["peak_threads_during_reload"] = max(s["threads"] for s in burst_samples)
            result["rss_before_churn_kib"] = process_sample(process.pid)["rss_kib"]
            # Continue viewport/search churn even when the old build overlaps;
            # report all observations, then enforce the concurrency invariant.
            queries = [
                "subtitle", "font", "configuration", "calibration",
                "no matching preference", "potplayer", "english japanese",
            ]
            sizes = [(560, 440), (680, 440), (1060, 710), (1200, 700)]
            snapshots = root / "screens"
            snapshots.mkdir()
            checkpoints = []
            for step in range(iterations):
                width, height = rng.choice(sizes)
                xdo("windowsize", window, str(width), str(height))
                xdo("key", "ctrl+k", "ctrl+a")
                query = "q" * 1024 if step % 12 == 0 else rng.choice(queries)
                xdo("type", "--clearmodifiers", "--delay", "0", query)
                xdo("key", "Escape")
                if process.poll() is not None:
                    raise RuntimeError(f"Settings exited during seed {seed}, iteration {step}")
                if step in (0, iterations - 1):
                    capture(snapshots, window, f"stress-{step}")
                if source.read_bytes() != original:
                    raise AssertionError(f"Unapproved preference write at iteration {step}")
                if (step + 1) % max(1, iterations // 4) == 0 or step + 1 == iterations:
                    # Compare RSS at common window geometry rather than when a
                    # large software-rendered backbuffer happens to be active.
                    xdo("windowsize", window, "1060", "710")
                    time.sleep(.15)
                    checkpoints.append({
                        "iteration": step + 1,
                        "rss_kib": process_sample(process.pid)["rss_kib"],
                    })
            # Font inventory and preferences must remain exactly unchanged by
            # read-only interaction; all output from fake mpv is outside config.
            for path, digest in fonts.items():
                if hashlib.sha256(path.read_bytes()).digest() != digest:
                    raise AssertionError("Stress altered a pinned font")
            if set(config.iterdir()) != {source, config / "fonts"}:
                raise AssertionError("Read-only stress created unrelated installation files")
            if set((config / "fonts").iterdir()) != set(fonts):
                raise AssertionError("Stress changed the font inventory")
            result["rss_checkpoints_kib"] = checkpoints
            time.sleep(.3)
            result["rss_after_kib"] = process_sample(process.pid)["rss_kib"]
            result["rss_churn_delta_kib"] = result["rss_after_kib"] - result["rss_before_churn_kib"]
            xdo("key", "ctrl+w")
            stdout, stderr, incomplete = manager_output.wait(timeout=10)
            if process.returncode:
                raise RuntimeError(f"Settings exited unsuccessfully: {stdout!r} {stderr!r}")
            if incomplete:
                raise RuntimeError("Settings output pipe remained open after manager exit")
            result["peak_rss_kib"] = max(s["rss_kib"] for s in samples)
            result["peak_threads"] = max(s["threads"] for s in samples)
            result["sample_count"] = len(samples)
            if result["peak_overlapping_inspections"] > 1:
                raise AssertionError(
                    f"Overlapping local inspections: {result['peak_overlapping_inspections']}"
                )
            if result["inspection_starts"] > 3:
                raise AssertionError(f"Reload burst was not bounded: {result['inspection_starts']} inspection starts")
            result["status"] = "passed"
    except Exception as exc:
        result["error"] = str(exc)
        raise
    finally:
        stop.set()
        if process:
            # Keep the actual exit code observed before cleanup separate from
            # the signal used to terminate a stuck process. Preserve bounded
            # diagnostics even if the manager exits before showing a window.
            result["manager_exit_before_cleanup"] = process.poll()
            if process.poll() is None:
                process.kill()
            if manager_output:
                try:
                    stdout, stderr, incomplete = manager_output.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    stdout, stderr, incomplete = manager_output.snapshot()
                    incomplete = True
                if result["status"] != "passed":
                    result["manager_stdout_tail"] = stdout
                    result["manager_stderr_tail"] = stderr
                if incomplete:
                    result["manager_output_incomplete"] = True
            result["manager_returncode"] = process.poll()
        if sampler:
            sampler.join(timeout=2)
        report.parent.mkdir(parents=True, exist_ok=True)
        report.write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--seed", type=int, default=20261228)
    parser.add_argument("--iterations", type=int, default=48, choices=range(1, 513), metavar="1..512")
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    if not os.environ.get("DISPLAY") or not Path("/proc/self/status").exists():
        parser.error("Native stress requires a dedicated Linux X11/Xvfb display")
    stress(args.binary.resolve(), args.seed, args.iterations, args.report)


if __name__ == "__main__":
    main()
