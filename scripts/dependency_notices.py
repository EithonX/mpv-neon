"""Generate notices for the locked Rust manager/plugin dependencies on supported targets.

Crates normally ship their own licenses. For workspace-member crates which omit
a root license, obtain it from the exact published VCS revision, never main.
The checked-in text is embedded in About and shipped in every release.
"""
import concurrent.futures
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "THIRD_PARTY_NOTICES.txt"
TARGETS = (
    "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc",
    "aarch64-apple-darwin", "x86_64-apple-darwin",
)
ROOTS = {"neon-cli", "neon-plugin"}
BACKPORT_NOTICE = "  Locally backported RUSTSEC-2026-0724; see SECURITY.md."
LICENSE_NAME = re.compile(r"^(license|licence|copying|copyright|notice|ofl|ufl)([._-]|$)", re.I)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def normalize(data):
    return data.decode("utf-8-sig", errors="replace").replace("\r\n", "\n").strip()


def packages():
    found = {}
    for target in TARGETS:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
            cwd=ROOT,
        ))
        nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
        crates = {crate["id"]: crate for crate in metadata["packages"]}
        todo = [i for i, crate in crates.items() if crate["name"] in ROOTS]
        seen = set()
        while todo:
            key = todo.pop()
            if key in seen:
                continue
            seen.add(key)
            crate = crates[key]
            if crate["source"]:
                found[key] = crate
            elif crate["name"] not in {"neon-core", *ROOTS}:
                if (crate["name"] != "zbus" or crate["version"] != "5.19.0"
                        or Path(crate["manifest_path"]).resolve()
                        != ROOT / "vendor/zbus-5.19.0/Cargo.toml"):
                    raise ValueError(f"Unexpected local dependency: {crate['name']}")
                found[key] = crate
            todo.extend(d["pkg"] for d in nodes[key]["deps"] if any(k["kind"] is None for k in d["dep_kinds"]))
    return sorted(found.values(), key=lambda crate: (crate["name"], crate["version"]))


def source_key(crate, root):
    repo = re.match(r"https?://github\.com/([^/]+/[^/]+)", crate.get("repository") or "")
    vcs = root / ".cargo_vcs_info.json"
    if repo and vcs.is_file():
        sha = json.loads(vcs.read_text())["git"]["sha1"]
        if re.fullmatch(r"[0-9a-f]{40}", sha):
            return repo.group(1).removesuffix(".git"), sha
    return None


def fetch_source(key):
    repo, sha = key
    # Exact revision, independent of the branch currently published by upstream.
    tree_url = f"https://api.github.com/repos/{repo}/git/trees/{sha}"
    req = urllib.request.Request(tree_url, headers={"User-Agent": "Neon-license-inventory"})
    try:
        with urllib.request.urlopen(req, timeout=15) as response:
            tree = json.load(response)["tree"]
        names = [entry["path"] for entry in tree
                 if entry["type"] == "blob" and LICENSE_NAME.match(entry["path"])]
    except (OSError, ValueError, KeyError):
        names = ["LICENSE", "LICENSE.md", "LICENSE-MIT", "LICENSE-APACHE", "LICENSE-ZLIB", "COPYING", "COPYING.md", "LICENSE.txt", "LICENSE-APACHE.txt", "LICENSE-MIT.txt"]
    result = {}
    for name in names:
        url = f"https://raw.githubusercontent.com/{repo}/{sha}/{name}"
        try:
            with urllib.request.urlopen(url, timeout=12) as response:
                text = normalize(response.read(1_000_001))
            if len(text) > 100 and len(text) < 1_000_000:
                result[url] = text
        except (urllib.error.HTTPError, urllib.error.URLError, TimeoutError):
            continue
    return result


def collect():
    crates = packages()
    local = {}
    needs = {}
    for crate in crates:
        root = Path(crate["manifest_path"]).parent
        files = {path for path in root.iterdir() if path.is_file() and LICENSE_NAME.match(path.name)}
        if crate.get("license_file"):
            path = root / crate["license_file"]
            if path.is_file():
                files.add(path)
        # Preserve notices for bundled fonts and native vendored libraries too.
        extra = set()
        for directory in ("fonts", "third_party", "third-party", "vendor", "thirdparty"):
            folder = root / directory
            if folder.is_dir():
                extra.update(p for p in folder.rglob("*") if p.is_file() and LICENSE_NAME.match(p.name))
        texts = {str(path.relative_to(root)): normalize(path.read_bytes()) for path in sorted(files | extra)
                 if path.stat().st_size < 1_000_000}
        local[crate["id"]] = texts
        if not files:
            key = source_key(crate, root)
            if key:
                needs[crate["id"]] = key
            elif not texts:
                raise RuntimeError(f"No license text or exact source for {crate['name']} {crate['version']}")
    keys = sorted(set(needs.values()))
    with concurrent.futures.ThreadPoolExecutor(max_workers=10) as pool:
        remote = dict(zip(keys, pool.map(fetch_source, keys)))
    for crate in crates:
        if crate["id"] in needs:
            sources = remote[needs[crate["id"]]]
            if not sources:
                # Some published crates declare a standard license but provide no
                # license file even in their published source revision (dispatch
                # 0.2.0 is one). Preserve the declared terms and named authors,
                # distinguishing this from a supplied copyright notice.
                expression = crate.get("license") or ""
                acceptable = {"MIT", "Apache-2.0", "CC0-1.0", "BSL-1.0", "Zlib"}
                licenses = set(re.findall(r"[A-Za-z0-9.-]+", expression)) - {"AND", "OR"}
                if not licenses or licenses - acceptable:
                    raise RuntimeError(f"Missing license at exact source revision for {crate['name']} {crate['version']}: {needs[crate['id']]}")
                sources = {}
                for license_id in sorted(licenses):
                    url = f"https://raw.githubusercontent.com/spdx/license-list-data/v3.26.0/json/details/{license_id}.json"
                    with urllib.request.urlopen(url, timeout=20) as response:
                        sources[url + " (standard declared terms; source did not supply a separate text)"] = json.load(response)["licenseText"]
                sources["Published package authors and declared license"] = "\n".join([f"Declared license: {expression}", "Authors: " + ", ".join(crate.get("authors") or ["not supplied"]), f"Source revision: {needs[crate['id']][1]}"])
            local[crate["id"]].update(sources)

    terms = {}
    lines = ["NEON · RUST DEPENDENCY NOTICES",
             "Generated from the normal dependency graphs for all supported release targets.",
             "This inventory includes platform-specific crates; a particular binary may use a subset.",
             "Upstream media binaries and downloaded assets retain their own upstream licenses.",
             "Embedded mpv artwork: https://github.com/mpv-player/mpv/tree/b0841e8c4d156b8403dc1876c4cbd9011eb583f3 (upstream GPLv2-or-later distribution; see Copyright).",
             f"Cargo.lock SHA-256: {digest((ROOT / 'Cargo.lock').read_bytes())}", "", "COMPONENTS", ""]
    for crate in crates:
        lines.append(f"{crate['name']} {crate['version']} : {crate.get('license') or 'see source license'}")
        if crate.get("repository"):
            lines.append(f"  {crate['repository']}")
        if crate["source"] is None:
            lines.append(BACKPORT_NOTICE)
        for source, text in sorted(local[crate["id"]].items()):
            if not text:
                continue
            text = "\n".join(line.rstrip() for line in text.splitlines()).strip()
            checksum = digest(text.encode())
            terms[checksum] = text
            lines.append(f"  [{checksum[:16]}] {source}")
        lines.append("")
    lines.extend(["LICENSE TEXTS", ""])
    for checksum, text in sorted(terms.items()):
        lines.extend([f"----- {checksum[:16]} -----", text, ""])
    return "\n".join(lines).rstrip() + "\n"


def verify(text, crates, lock_digest):
    header, sep, body = text.partition("\nCOMPONENTS\n")
    components, sep2, license_texts = body.partition("\nLICENSE TEXTS\n")
    if not sep or not sep2 or f"Cargo.lock SHA-256: {lock_digest}" not in header.splitlines():
        raise ValueError("Dependency notices do not match Cargo.lock")
    blocks = re.split(r"(?m)^----- ([0-9a-f]{16}) -----\n", license_texts)
    if blocks[0].strip() or len(blocks) < 3:
        raise ValueError("Missing license texts")
    hashes = {}
    for key, value in zip(blocks[1::2], blocks[2::2]):
        value = "\n".join(line.rstrip() for line in value.splitlines()).strip()
        if key in hashes or not value or digest(value.encode())[:16] != key:
            raise ValueError(f"Invalid license text: {key}")
        hashes[key] = value
    expected = [f"{crate['name']} {crate['version']} : {crate.get('license') or 'see source license'}"
                for crate in crates]
    actual = []
    referenced = set()
    for component, crate in zip(components.strip().split("\n\n"), crates, strict=True):
        lines = component.splitlines()
        actual.append(lines[0])
        local_backport = crate.get("source", "registry") is None
        if (BACKPORT_NOTICE in lines) != local_backport:
            raise ValueError(f"Missing or unexpected backport attribution for {lines[0]}")
        if local_backport:
            license_path = Path(crate["manifest_path"]).parent / "LICENSE"
            text = "\n".join(line.rstrip() for line in normalize(license_path.read_bytes()).splitlines()).strip()
            if f"  [{digest(text.encode())[:16]}] LICENSE" not in lines:
                raise ValueError("Vendored zbus MIT notice does not match the supplied license")
        refs = re.findall(r"(?m)^  \[([0-9a-f]{16})\] .+$", component)
        if not refs or any(ref not in hashes for ref in refs):
            raise ValueError(f"Missing license text for {lines[0]}")
        referenced.update(refs)
    if actual != expected:
        raise ValueError("Dependency notices do not match the release dependency graph")
    if referenced != set(hashes):
        raise ValueError("Unreferenced license texts")


def test_verify():
    lock = "a" * 64
    text = "License text"
    key = digest(text.encode())[:16]
    fixture = (f"Cargo.lock SHA-256: {lock}\n\nCOMPONENTS\n\n"
               f"sample 1.0.0 : MIT\n  [{key}] LICENSE\n\nLICENSE TEXTS\n\n"
               f"----- {key} -----\n{text}\n")
    crates = [{"name": "sample", "version": "1.0.0", "license": "MIT"}]
    verify(fixture, crates, lock)
    for bad in (
        fixture.replace("License text", "Changed text"),
        fixture.replace("sample 1.0.0", "sample 1.0.1"),
        fixture.replace(f"  [{key}] LICENSE\n", ""),
        fixture.replace(lock, "b" * 64),
    ):
        try:
            verify(bad, crates, lock)
        except ValueError:
            continue
        raise AssertionError("Accepted invalid notices")



def main():
    if sys.argv[1:] == ["--write"]:
        OUTPUT.write_text(collect(), encoding="utf-8", newline="\n")
        print(f"Generated {OUTPUT.name}")
    elif sys.argv[1:] == ["--check"]:
        text = OUTPUT.read_text(encoding="utf-8")
        test_verify()
        try:
            verify(text, packages(), digest((ROOT / "Cargo.lock").read_bytes()))
        except ValueError as error:
            raise SystemExit(f"{error}. Run python scripts/dependency_notices.py --write.") from error
        print("Locked dependency notices are current.")
    else:
        raise SystemExit("Use --write or --check")


if __name__ == "__main__":
    main()
