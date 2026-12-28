"""Prepare checksum-verified Lite assets for disposable native stress fixtures."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import zipfile

from sync_upstream import MAX_PAYLOAD_BYTES, VISUAL_FIXTURE_BYTES, asset_url_matches, fetch_pinned

ROOT = Path(__file__).resolve().parent.parent
EXPECTED = {
    "scripts/modernz.lua", "scripts/.pause-indicator-upstream.inc",
    "scripts/.thumbfast-upstream.inc", "fonts/modernz-icons.ttf",
    "fonts/Inter-Regular.ttf", "fonts/Inter-Medium.ttf", "fonts/Inter-SemiBold.ttf",
    "fonts/JetBrainsMono-Regular.ttf", "fonts/JetBrainsMono-Medium.ttf",
}


def prepare(output: Path, cache: Path) -> dict[str, str]:
    manifest = json.loads((ROOT / "manifest.json").read_text(encoding="utf-8"))
    assets = [a for a in manifest["assets"] if a["dest"] in EXPECTED and "lite" in a["tiers"]]
    if len(assets) != len(EXPECTED) or {a["dest"] for a in assets} != EXPECTED:
        raise RuntimeError("Stress assets no longer match the Lite manifest; review fixture mapping")
    output.mkdir(parents=True, exist_ok=True)
    if output.is_symlink() or any((output / name).is_symlink() for name in ("scripts", "fonts")):
        raise RuntimeError("Refusing linked stress asset directory")
    archives, hashes = {}, {}
    for asset in assets:
        if not asset_url_matches(asset):
            raise RuntimeError(f"{asset['id']}: asset URL is not pinned to its manifest repository/version")
        limit = MAX_PAYLOAD_BYTES if "archive_member" in asset else VISUAL_FIXTURE_BYTES
        key = (asset["url"], asset["sha256"], limit)
        if key not in archives:
            archives[key] = fetch_pinned(asset, limit, cache_dir=cache)
        data = archives[key]
        if "archive_member" in asset:
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                member = archive.getinfo(asset["archive_member"])
                if not 0 < member.file_size <= 8 * 1024 * 1024:
                    raise RuntimeError(f"{asset['id']}: invalid font size")
                data = archive.read(member)
        dest = output / asset["dest"]
        dest.parent.mkdir(parents=True, exist_ok=True)
        if dest.exists() or dest.is_symlink():
            raise RuntimeError(f"Refusing to replace existing stress asset: {dest}")
        dest.write_bytes(data)
        hashes[asset["dest"]] = hashlib.sha256(data).hexdigest()
    (output / "stress-assets.json").write_text(json.dumps(hashes, sort_keys=True, indent=2) + "\n")
    return hashes


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="Fresh disposable output directory")
    parser.add_argument("--cache-dir", type=Path, default=ROOT / ".neon-fixture-cache")
    args = parser.parse_args()
    print(f"Prepared {len(prepare(args.output, args.cache_dir))} verified native stress assets")
