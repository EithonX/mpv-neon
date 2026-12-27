"""Exercise calibration's actual mpv clock/events with a delayed renderer.

The null VO deliberately substitutes *only* renderer pass data and output
geometry. Pause, playback restart, media PTS, timers, and child exit are real.
This is not a device-performance benchmark.
"""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]

# Simulate a temporarily unavailable renderer, followed by its first paused
# picture with named passes (timings not yet available). No synthetic clock.
RENDERER_FIXTURE = """
local native = mp.get_property_native
local string_get = mp.get_property
local ready_at = mp.get_time() + 1.2
mp.get_property_native = function(name, default)
    if name == "osd-dimensions" then
        return {w=640,h=480,ml=0,mr=0,mt=0,mb=0}
    elseif name == "vo-passes" then
        local ready = mp.get_time() >= ready_at
        if not ready and native("pause") ~= true then
            error("playback started before renderer readiness")
        end
        if not ready then return nil end
        local last = native("pause") and 0 or 1000000
        return {fresh={
            {last=last,desc="base"},
            {last=last,desc="Chroma From Luma Prediction (Upscaling Chroma)"},
            {last=last,desc="ArtCNN C4F16 (Depth-To-Space)"},
        }}
    end
    return native(name, default)
end
mp.get_property = function(name, default)
    if name == "current-vo" then return "gpu-next" end
    if name == "gpu-api" then return "vulkan" end
    return string_get(name, default)
end
"""


def lua_string(value: Path) -> str:
    # Paths come from a temporary directory; long strings also handle any
    # literal path-list delimiter or backslash in the parent directory.
    text = str(value)
    eq = "="
    while f"]{eq}]" in text:
        eq += "="
    return f"[{eq}[{text}]{eq}]"


def main():
    with tempfile.TemporaryDirectory(prefix="neon-cal-probe-") as tmp:
        directory = Path(tmp)
        sample = directory / "sample.mkv"
        result = directory / "result.txt"
        script = directory / "probe.lua"
        cfl, art = directory / "CfL.glsl", directory / "ArtCNN.glsl"
        for shader in (cfl, art):
            shader.write_text("//!HOOK LUMA\n", encoding="utf-8")
        subprocess.run(
            [
                "ffmpeg", "-nostdin", "-v", "error", "-y",
                "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=6",
                "-an", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
                "-vf", "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
                "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709",
                str(sample),
            ],
            check=True,
            timeout=15,
        )
        header = f"""
local source_width,source_height=320,240
local renderer_formats={{yuv420p=true,nv12=true}}
local sample_duration=6
local workload_mode="standard"
local out_path={lua_string(result)}
local warmup,last_sample,min_samples,reject_samples,reject_ms=30,90,40,12,47.916666667
local phase_tier="balanced"
local phase_fps=24
local phase_shaders={{{lua_string(cfl)},{lua_string(art)}}}
"""
        script.write_text(
            header + RENDERER_FIXTURE
            + (ROOT / "crates/cli/src/calibration_probe.lua").read_text(encoding="utf-8"),
            encoding="utf-8",
        )
        process = subprocess.run(
            [
                "mpv", "--no-config", "--vo=null", "--audio=no", "--hwdec=no",
                "--pause=yes", "--linear-downscaling=yes",
                f"--glsl-shaders-append={cfl}", f"--glsl-shaders-append={art}",
                f"--script={script}", "--", str(sample),
            ],
            capture_output=True,
            text=True,
            timeout=18,
        )
        if process.returncode != 0 or not result.is_file():
            raise RuntimeError(f"Calibration phase did not finish: {process.stdout}\n{process.stderr}")
        raw = result.read_text(encoding="utf-8").strip()
        row = raw.split()
        if (
            len(row) != 17 or row[0] != "balanced"
            or not 40 <= int(row[3]) <= 60
            or row[12] != "0" or row[14] != "0" or row[15] != "1"
            or float(row[1]) != 3.0 or float(row[13]) != 3.0
            or not result.with_suffix(".txt.progress").is_file()
            or result.with_suffix(".txt.progress").read_text().strip() != "sampling"
        ):
            raise RuntimeError(f"Invalid paused-start calibration evidence: {raw}")
        print(f"Real mpv paused-start events and playback clock: {row[3]} observations (renderer fixture)")


if __name__ == "__main__":
    main()
