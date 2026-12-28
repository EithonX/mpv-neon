import gzip
import hashlib
import io
import json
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


def run_case(
    name, *, manager_exit=0, bad_hash=False, failed_download=False,
    existing=False, update=False, no_path=False, beta=False, missing_ui=False,
    archive_fault=None, spaced_dir=False, foreign=False, unrelated=False,
    missing_handoff=False, foreign_update=False, symlinked_dir=False, stable_fault=None,
    tampered_manager=False, unrelated_root=False,
):
    with tempfile.TemporaryDirectory(prefix="neon-bootstrap-") as tmp:
        root = Path(tmp)
        home = root / "home"
        tools = root / "bin"
        bundle = root / "bundle"
        release = root / "release"
        for directory in (home, tools, bundle / "ui/neon_ui", release):
            directory.mkdir(parents=True)
        manager = bundle / "neon"
        handoff = (
            'printf "%s\\n" "$NEON_BUNDLE_TAG" > "$RELEASE/handoff-tag"\n'
            'mkdir -p "$2"\n'
            'cp "$0" "$2/neon"\n'
            'chmod +x "$2/neon"\n'
            'mkdir -p "$HOME/.local/bin"\n'
            'if [ ! -e "$HOME/.local/bin/neon" ]; then\n'
            '  cp "$0" "$HOME/.local/bin/neon"\n'
            '  chmod +x "$HOME/.local/bin/neon"\n'
            '  digest=$(sha256sum "$0" 2>/dev/null | cut -d" " -f1)\n'
            '  if [ -z "$digest" ]; then digest=$(shasum -a 256 "$0" | cut -d" " -f1); fi\n'
            '  printf "schema=1\\ninstall_root=%s\\nmanager_sha256=%s\\n" "$(cd "$2" && pwd -P)" "$digest" > "$HOME/.local/bin/.neon-manager-owner"\n'
            'fi\n'
        )
        manager.write_text("#!/bin/sh\n" + (handoff if manager_exit == 0 and not missing_handoff else "") + f"exit {manager_exit}\n")
        manager.chmod(0o755)
        (bundle / PLUGIN).write_text("plugin")
        (bundle / "manifest.json").write_text("{}")
        for ui_name in ("main.lua", "pages.lua", "renderer.lua", "widgets.lua", "neon_i18n.lua"):
            if missing_ui and ui_name == "pages.lua":
                continue
            (bundle / "ui/neon_ui" / ui_name).write_text("ui")
        archive = release / ARCHIVE
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(bundle, arcname=".")
            if archive_fault in ("symlink", "large_symlink"):
                external = root / "external"
                external.mkdir()
                link = tarfile.TarInfo("link")
                link.type = tarfile.SYMTYPE
                link.linkname = str(external)
                tar.addfile(link)
                payload = b"pwned"
                evil = tarfile.TarInfo("link/evil.txt")
                evil.size = len(payload)
                tar.addfile(evil, io.BytesIO(payload))
                if archive_fault == "large_symlink":
                    for index in range(8000):
                        tar.addfile(tarfile.TarInfo(f"filler/{index:04d}-{'x' * 40}.txt"))
            elif archive_fault == "hardlink":
                link = tarfile.TarInfo("linked-manager")
                link.type = tarfile.LNKTYPE
                link.linkname = "./neon"
                tar.addfile(link)
            elif archive_fault == "fifo":
                fifo = tarfile.TarInfo("unexpected-pipe")
                fifo.type = tarfile.FIFOTYPE
                tar.addfile(fifo)
            elif archive_fault == "traversal":
                payload = b"unexpected"
                entry = tarfile.TarInfo("../outside.txt")
                entry.size = len(payload)
                tar.addfile(entry, io.BytesIO(payload))
            elif archive_fault == "entry_limit":
                for index in range(1025):
                    tar.addfile(tarfile.TarInfo(f"ui/neon_ui/filler_{index:04d}.lua"))
            elif archive_fault == "duplicate":
                tar.add(bundle / "neon", arcname="neon")
        if archive_fault == "truncated":
            archive.write_bytes(archive.read_bytes()[:-8])
        elif archive_fault in ("header_checksum", "late_header_checksum"):
            raw = bytearray(gzip.decompress(archive.read_bytes()))
            if archive_fault == "late_header_checksum":
                with tarfile.open(archive, "r:gz") as valid:
                    offset = valid.getmembers()[-1].offset
                raw[offset] ^= 1
            else:
                raw[0] ^= 1
            archive.write_bytes(gzip.compress(raw))
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        (release / "SHA256SUMS.txt").write_text(f"{'0' * 64 if bad_hash else digest}  {ARCHIVE}\n")
        (release / "releases.json").write_text(json.dumps([
            {"tag_name": "v9.9.9-alpha.1", "draft": False, "prerelease": True},
            {"tag_name": "v9.9.9-beta.1-dev", "draft": False, "prerelease": True},
            {"tag_name": "v9.9.9-beta.2", "draft": True, "prerelease": True},
            {"tag_name": "v0.1.0-beta.9", "draft": False, "prerelease": True},
            {"tag_name": "v0.2.0-beta.1", "draft": False, "prerelease": True},
            {"tag_name": "v0.2.0-beta.10", "draft": False, "prerelease": True},
        ]))
        stable = {"tag_name": "v0.2.0", "draft": False, "prerelease": False}
        if stable_fault == "draft":
            stable["draft"] = True
        elif stable_fault == "prerelease":
            stable.update(tag_name="v0.2.0-beta.10", prerelease=True)
        elif stable_fault == "tag":
            stable["tag_name"] = "../wrong"
        (release / "stable.json").write_text(json.dumps(stable))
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
            'printf "%s\n" "$url" >> "$RELEASE/urls.log"\n'
            'case "$url" in *api.github.com*) case "$url" in\n'
            '  */releases/latest) [ "$STABLE_FAULT" != missing ] || exit 22; cat "$RELEASE/stable.json";;\n'
            '  *page=1) cat "$RELEASE/releases.json";; *) printf "[]";; esac; exit 0;; esac\n'
            'if [ "$FAIL_DOWNLOAD" = 1 ]; then exit 22; fi\n'
            'cp "$RELEASE/${url##*/}" "$out"\n'
        )
        curl.chmod(0o755)
        install_dir = home / ("mpv config ü's" if spaced_dir else "mpv")
        if symlinked_dir:
            alias = root / "home-alias"
            alias.symlink_to(home, target_is_directory=True)
            install_dir = alias / "mpv"
        binary = home / ".local/bin/neon"
        profile = home / ".bashrc"
        if platform.system() == "Darwin":
            profile = home / ".bash_profile"
        if existing:
            binary.parent.mkdir(parents=True)
            binary.write_text(f"#!/bin/sh\nexit {manager_exit}\n" if update else "previous CLI")
            binary.chmod(0o755)
        if update or foreign_update:
            install_dir.mkdir()
            for config_name in ("neon.toml", "mpv.conf"):
                (install_dir / config_name).write_text("existing config")
            if update:
                installed = install_dir / "neon"
                installed.write_text(f"#!/bin/sh\ntouch '{root / 'update-called'}'\nexit {manager_exit}\n")
                installed.chmod(0o755)
                (install_dir / "installed-versions.json").write_text(json.dumps({
                    "files": {"neon": ["legacy-version", hashlib.sha256(installed.read_bytes()).hexdigest()]}
                }))
                if tampered_manager:
                    installed.write_text(f"#!/bin/sh\ntouch '{root / 'invalid-manager-called'}'\nexit 0\n")
        if unrelated_root:
            install_dir.mkdir()
            (install_dir / "neon").write_bytes(b"unrelated root manager")
            (install_dir / "neon").chmod(0o755)
        if foreign or unrelated or foreign_update:
            binary.parent.mkdir(parents=True, exist_ok=True)
            binary.write_text(f"#!/bin/sh\ntouch '{root / 'foreign-called'}'\nexit 0\n")
            binary.chmod(0o755)
            if foreign:
                other = home / "other-install"
                other.mkdir()
                (binary.parent / ".neon-manager-owner").write_text(
                    f"schema=1\ninstall_root={other}\nmanager_sha256={hashlib.sha256(binary.read_bytes()).hexdigest()}\n")
        previous = binary.read_bytes() if binary.exists() else None
        marker = binary.parent / ".neon-manager-owner"
        previous_marker = marker.read_bytes() if marker.exists() else None
        env = dict(os.environ, HOME=str(home), XDG_CACHE_HOME=str(home / "cache"),
                   XDG_CONFIG_HOME=str(home / "config"), SHELL="/bin/bash",
                   PATH=f"{tools}:{os.environ['PATH']}", RELEASE=str(release),
                   FAIL_DOWNLOAD=str(int(failed_download)), NO_COLOR="1",
                   STABLE_FAULT=stable_fault or "")
        env.pop("NEON_CHANNEL", None)
        env.pop("NEON_DIR", None)
        args = ["bash", SCRIPT, "--channel", "beta" if beta else "stable", "--dir", install_dir]
        if no_path:
            args.append("--no-path")
        result = subprocess.run(args, env=env, text=True, capture_output=True, timeout=15)
        success = not (manager_exit or bad_hash or failed_download or missing_ui or archive_fault or missing_handoff or foreign_update or stable_fault or tampered_manager or unrelated_root)
        assert (result.returncode == 0) == success, (name, result)
        if success and not update:
            launch = subprocess.check_output(
                ["bash", "-c", 'printf "%q open" "$1"', "bash", str(install_dir.resolve() / "neon")],
                env=env, text=True,
            )
            assert f"Launch with:\n  {launch}" in result.stderr, (name, result)
            assert "app launcher" not in result.stderr, (name, result)
        assert profile.exists() == (success and not no_path and not foreign and not unrelated and not update), (name, "unexpected PATH state", result)
        marker = binary.parent / ".neon-manager-owner"
        if success and update:
            assert (root / "update-called").exists(), name
            assert binary.read_bytes() == previous, name
        elif success and (foreign or unrelated):
            assert binary.read_bytes() == previous, name
            assert (marker.read_bytes() if marker.exists() else None) == previous_marker, name
            assert (install_dir / "neon").read_bytes() == manager.read_bytes(), name
            assert "kept the existing shared manager" in result.stderr, (name, result)
        elif success:
            assert binary.read_bytes() == manager.read_bytes(), name
            assert marker.read_text() == (
                f"schema=1\ninstall_root={install_dir.resolve()}\n"
                f"manager_sha256={hashlib.sha256(binary.read_bytes()).hexdigest()}\n"
            ), (name, "PATH manager ownership marker missing or wrong")
        elif previous is not None:
            assert binary.read_bytes() == previous, name
            assert (marker.read_bytes() if marker.exists() else None) == previous_marker, (name, "failed installation modified ownership")
        else:
            assert not binary.exists(), (name, "failed installation published a CLI")
            assert not marker.exists(), (name, "failed installation recorded ownership")
        assert not list((home / "cache").glob("neon-install.lock")), name
        assert not list(binary.parent.glob(".neon-install.*")), name
        assert not list(install_dir.glob(".neon-install.*")), name
        assert not (root / "foreign-called").exists(), "Unrelated manager executed"
        if update and not tampered_manager:
            assert (root / "update-called").exists(), "Verified manager was not executed"
        if tampered_manager:
            assert not (root / "invalid-manager-called").exists(), "Tampered manager executed"
            assert "does not match the installed receipt" in result.stderr, (name, result)
        if unrelated_root:
            assert (install_dir / "neon").read_bytes() == b"unrelated root manager", name
            assert "unrelated manager" in result.stderr, (name, result)
            assert not (release / "urls.log").exists(), name
        if not update and not foreign_update and not unrelated_root:
            urls = (release / "urls.log").read_text()
            if stable_fault:
                assert "releases/latest" in urls and "releases/download" not in urls, (name, urls)
                assert "stable release" in result.stderr, (name, result)
                assert not (release / "handoff-tag").exists(), name
            else:
                tag = "v0.2.0-beta.10" if beta else "v0.2.0"
                assert f"download/{tag}/{ARCHIVE}" in urls, (name, urls)
                if not failed_download:
                    assert f"download/{tag}/SHA256SUMS.txt" in urls, (name, urls)
                assert "latest/download" not in urls, (name, urls)
                if success:
                    assert (release / "handoff-tag").read_text().strip() == tag, name
        if archive_fault:
            assert "release archive is invalid or exceeds extraction limits" in result.stderr, (name, result)
            assert not (release / "handoff-tag").exists(), (name, "unverified manager ran")
            if archive_fault == "entry_limit":
                assert "Too many archive entries" in result.stderr, (name, result)
            assert not (root / "external" / "evil.txt").exists(), name
        print(f"{name}: passed")


if __name__ == "__main__":
    run_case("checksum mismatch", bad_hash=True)
    run_case("interrupted download", failed_download=True)
    run_case("first install failure", manager_exit=3)
    run_case("cancelled setup leaves PATH unchanged", manager_exit=130)
    run_case("existing manager preserved", manager_exit=3, existing=True)
    run_case("successful install")
    run_case("successful install without PATH", no_path=True)
    run_case("failed update without PATH mutation", manager_exit=3, existing=True, update=True)
    run_case("verified legacy receipt update", existing=True, update=True)
    run_case("tampered root manager never executes", existing=True, update=True, tampered_manager=True)
    run_case("unrelated root manager is not overwritten", unrelated_root=True)
    run_case("beta picks highest version", beta=True)
    run_case("stable missing", stable_fault="missing")
    run_case("stable endpoint returns draft", stable_fault="draft")
    run_case("stable endpoint returns prerelease", stable_fault="prerelease")
    run_case("stable endpoint returns unsafe tag", stable_fault="tag")
    run_case("incomplete bundle rejected", missing_ui=True)
    run_case("unsafe tar link rejected", archive_fault="symlink")
    run_case("unsafe tar link in large archive rejected", archive_fault="large_symlink")
    run_case("hardlink rejected before extraction", archive_fault="hardlink")
    run_case("FIFO rejected before extraction", archive_fault="fifo")
    run_case("path traversal rejected before extraction", archive_fault="traversal")
    run_case("truncated archive rejected before extraction", archive_fault="truncated")
    run_case("bad tar header checksum rejected", archive_fault="header_checksum")
    run_case("bad later tar header rejected", archive_fault="late_header_checksum")
    run_case("too many tar entries rejected", archive_fault="entry_limit")
    run_case("duplicate tar entry rejected", archive_fault="duplicate")
    run_case("spaced non-ascii install dir", spaced_dir=True)
    run_case("symlinked install parent records the canonical root", symlinked_dir=True)
    run_case("foreign PATH manager preserved on current release", foreign=True)
    run_case("successful manager exit without a handoff fails", missing_handoff=True)
    run_case("unrelated manager never used for an update", foreign_update=True)
    run_case("unowned PATH manager preserved", unrelated=True)
