import hashlib
import os
import platform
import subprocess
import tarfile
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).with_name("install.sh").resolve()
TARGET = {
    ("Linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("Darwin", "arm64"): "aarch64-apple-darwin",
    ("Darwin", "x86_64"): "x86_64-apple-darwin",
}[platform.system(), platform.machine()]
PLUGIN = "libneon.so" if platform.system() == "Linux" else "libneon.dylib"
ARCHIVE = f"neon-{TARGET}.tar.gz"


def run_case(name, manager_exit=0, bad_hash=False, failed_download=False, existing=False, update=False, no_path=False):
    with tempfile.TemporaryDirectory(prefix="neon-bootstrap-") as tmp:
        root = Path(tmp)
        home = root / "home"
        tools = root / "bin"
        bundle = root / "bundle"
        release = root / "release"
        for directory in (home, tools, bundle / "ui/neon_ui", release):
            directory.mkdir(parents=True)
        manager = bundle / "neon"
        manager.write_text(f"#!/bin/sh\nexit {manager_exit}\n")
        manager.chmod(0o755)
        (bundle / PLUGIN).write_text("plugin")
        (bundle / "ui/neon_ui/main.lua").write_text("ui")
        archive = release / ARCHIVE
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(bundle, arcname=".")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        (release / "SHA256SUMS.txt").write_text(f"{'0' * 64 if bad_hash else digest}  {ARCHIVE}\n")
        curl = tools / "curl"
        curl.write_text(
            '#!/bin/sh\n'
            'url=""\nout=""\n'
            'while [ "$#" -gt 0 ]; do\n'
            '  case "$1" in\n'
            '    https://*) url="$1"; shift;;\n'
            '    -o) out="$2"; shift 2;;\n'
            '    *) shift;;\n'
            '  esac\n'
            'done\n'
            'if [ "$FAIL_DOWNLOAD" = 1 ]; then exit 22; fi\n'
            'cp "$RELEASE/${url##*/}" "$out"\n'
        )
        curl.chmod(0o755)
        install_dir = home / "mpv"
        binary = home / ".local/bin/neon"
        profile = home / ".bashrc"
        if platform.system() == "Darwin":
            profile = home / ".bash_profile"
        if existing:
            binary.parent.mkdir(parents=True)
            binary.write_text(f"#!/bin/sh\nexit {manager_exit}\n" if update else "previous CLI")
            binary.chmod(0o755)
        if update:
            install_dir.mkdir()
            for config_name in ("neon.toml", "mpv.conf"):
                (install_dir / config_name).write_text("existing config")
        previous = binary.read_bytes() if existing else None
        env = dict(os.environ, HOME=str(home), XDG_CACHE_HOME=str(home / "cache"),
                   XDG_CONFIG_HOME=str(home / "config"), SHELL="/bin/bash",
                   PATH=f"{tools}:{os.environ['PATH']}", RELEASE=str(release),
                   FAIL_DOWNLOAD=str(int(failed_download)), NO_COLOR="1")
        env.pop("NEON_CHANNEL", None)
        env.pop("NEON_DIR", None)
        args = ["bash", SCRIPT, "--channel", "stable", "--dir", install_dir]
        if no_path:
            args.append("--no-path")
        result = subprocess.run(args, env=env, text=True, capture_output=True, timeout=15)
        success = not (manager_exit or bad_hash or failed_download)
        assert (result.returncode == 0) == success, (name, result)
        assert profile.exists() == (success and not no_path), (name, "unexpected PATH state", result)
        if success:
            assert binary.read_bytes() == manager.read_bytes(), name
        elif existing:
            assert binary.read_bytes() == previous, name
        else:
            assert not binary.exists(), (name, "failed installation published a CLI")
        assert not list((home / "cache").glob("neon-install.lock")), name
        assert not list(binary.parent.glob(".neon-install.*")), name
        print(f"{name}: passed")


if __name__ == "__main__":
    run_case("checksum mismatch", bad_hash=True)
    run_case("interrupted download", failed_download=True)
    run_case("first install failure", manager_exit=3)
    run_case("existing manager preserved", manager_exit=3, existing=True)
    run_case("successful install")
    run_case("successful install without PATH", no_path=True)
    run_case("failed update without PATH mutation", manager_exit=3, existing=True, update=True)
