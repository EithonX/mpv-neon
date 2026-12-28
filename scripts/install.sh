#!/usr/bin/env bash
set -euo pipefail

die() {
    printf 'neon install: %s\n' "$1" >&2
    exit 1
}

if [[ -z "${HOME:-}" ]]; then
    die "HOME is not set; cannot choose an install directory"
fi
case "$HOME" in
    /*) ;;
    *) die "HOME must be an absolute path: $HOME" ;;
esac
case "${XDG_CONFIG_HOME:-}" in
    /*) ;;
    *) XDG_CONFIG_HOME="" ;;
esac
case "${XDG_CACHE_HOME:-}" in
    /*) ;;
    *) XDG_CACHE_HOME="" ;;
esac
if ! command -v curl >/dev/null 2>&1; then
    die "curl is required but was not found on PATH"
fi

REPO="EithonX/mpv-neon"
CHANNEL="${NEON_CHANNEL:-stable}"
CHANNEL_EXPLICIT=0
if [[ -n "${NEON_CHANNEL:-}" ]]; then
    CHANNEL_EXPLICIT=1
fi
INSTALL_DIR="${NEON_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/mpv}"
NO_PATH=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --beta) CHANNEL="beta"; CHANNEL_EXPLICIT=1; shift ;;
        --channel)
            [[ $# -ge 2 ]] || die "--channel requires a value (stable or beta)"
            CHANNEL="$2"; CHANNEL_EXPLICIT=1; shift 2 ;;
        --channel=*) CHANNEL="${1#--channel=}"; CHANNEL_EXPLICIT=1; shift ;;
        --dir)
            [[ $# -ge 2 ]] || die "--dir requires a directory value"
            INSTALL_DIR="$2"; shift 2 ;;
        --dir=*) INSTALL_DIR="${1#--dir=}"; shift ;;
        --no-path) NO_PATH=1; shift ;;
        -h|--help)
            printf 'Usage: install.sh [--beta] [--channel stable|beta] [--dir /absolute/path] [--no-path]\n'
            exit 0 ;;
        *) die "unknown option: $1 (expected --beta, --channel, --dir, or --no-path)" ;;
    esac
done

case "$CHANNEL" in
    stable|beta) ;;
    *) die "invalid channel: $CHANNEL (expected stable or beta)" ;;
esac
case "$INSTALL_DIR" in
    /*) ;;
    *) die "install directory must be an absolute path: $INSTALL_DIR" ;;
esac

IS_TTY=0
if [[ -t 1 && -t 2 && -n "${TERM:-}" && "$TERM" != "dumb" && -z "${NO_COLOR+x}" && "${CLICOLOR:-1}" != "0" ]]; then
    IS_TTY=1
fi

BIN_DIR="${HOME}/.local/bin"
LOCK_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/neon-install.lock"
LOCK_HELD=0
TMP_DIR=""
MANAGER_STAGE=""
PATH_SUMMARY=""
DOWNLOADING=0

cleanup() {
    if [[ "$DOWNLOADING" -eq 1 && "${IS_TTY:-0}" -eq 1 ]]; then
        printf '\r\033[2K' >&2
    fi
    if [[ -n "$TMP_DIR" ]]; then
        rm -rf "$TMP_DIR"
    fi
    if [[ -n "$MANAGER_STAGE" ]]; then
        rm -rf "$MANAGER_STAGE"
    fi
    if [[ "$LOCK_HELD" -eq 1 ]]; then
        rmdir "$LOCK_DIR" 2>/dev/null || true
    fi
}
trap cleanup EXIT

acquire_lock() {
    mkdir -p "$(dirname "$LOCK_DIR")" || die "cannot create $(dirname "$LOCK_DIR")"
    if ! mkdir "$LOCK_DIR" 2>/dev/null; then
        die "another neon install appears to be running (lock: $LOCK_DIR); if none is, remove that directory and retry"
    fi
    LOCK_HELD=1
}

ensure_unix_path() {
    if [[ "$NO_PATH" -ne 0 ]]; then
        return
    fi
    local shell_rc line
    case "${SHELL:-}" in
        */fish)
            shell_rc="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"
            line="fish_add_path \"\$HOME/.local/bin\""
            ;;
        */zsh)
            shell_rc="${HOME}/.zshrc"
            line="export PATH=\"\$HOME/.local/bin:\$PATH\""
            ;;
        */bash)
            if [[ "$(uname -s)" == "Darwin" ]]; then
                shell_rc="${HOME}/.bash_profile"
            else
                shell_rc="${HOME}/.bashrc"
            fi
            line="export PATH=\"\$HOME/.local/bin:\$PATH\""
            ;;
        *)
            shell_rc="${HOME}/.profile"
            line="export PATH=\"\$HOME/.local/bin:\$PATH\""
            ;;
    esac
    if [[ -f "$shell_rc" ]] && grep -Fxq "$line" "$shell_rc"; then
        return
    fi
    mkdir -p "$(dirname "$shell_rc")" || die "cannot create $(dirname "$shell_rc") for PATH setup"
    printf '\n%s\n' "$line" >> "$shell_rc" || die "cannot write PATH entry to $shell_rc"
    PATH_SUMMARY="added ${BIN_DIR} to ${shell_rc} (open a new shell to pick it up)"
}

file_sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

path_marker_matches_root() {
    local marker="$BIN_DIR/.neon-manager-owner" owner
    [[ -f "$marker" && ! -L "$marker" ]] || return 1
    [[ "$(wc -c < "$marker")" -le 8192 ]] || return 1
    [[ "$(grep -cx 'schema=1' "$marker")" -eq 1 ]] || return 1
    owner="$(sed -n 's/^install_root=//p' "$marker")"
    [[ "$owner" == /* && -d "$owner" ]] || return 1
    [[ "$(cd -P "$owner" && pwd -P)" == "$(cd -P "$INSTALL_DIR" && pwd -P)" ]] || return 1
    [[ "$(grep -Ec '^manager_sha256=[0-9a-fA-F]{64}$' "$marker")" -eq 1 ]] || return 1
}

owned_path_manager() {
    local recorded
    [[ -f "$BIN_DIR/neon" && ! -L "$BIN_DIR/neon" ]] || return 1
    path_marker_matches_root || return 1
    recorded="$(sed -n 's/^manager_sha256=//p' "$BIN_DIR/.neon-manager-owner" | tr 'A-F' 'a-f')"
    [[ "$recorded" == "$(file_sha256 "$BIN_DIR/neon")" ]]
}

OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS:$ARCH" in
    Linux:x86_64)   TARGET="x86_64-unknown-linux-gnu"; PLUGIN="libneon.so" ;;
    Darwin:arm64)   TARGET="aarch64-apple-darwin"; PLUGIN="libneon.dylib" ;;
    Darwin:x86_64)  TARGET="x86_64-apple-darwin"; PLUGIN="libneon.dylib" ;;
    *) die "unsupported platform: $OS/$ARCH" ;;
esac

ARCHIVE="neon-${TARGET}.tar.gz"

python_usable() {
    command -v python3 >/dev/null 2>&1 && python3 -c 'import json, re, sys' >/dev/null 2>&1
}

beta_tag_from_json() {
    python3 -c '
import json, re, sys
try:
    items = json.load(sys.stdin)
except ValueError:
    sys.exit(2)
if not isinstance(items, list):
    sys.exit(2)
tags = []
for rel in items:
    if not isinstance(rel, dict) or rel.get("draft") is not False or rel.get("prerelease") is not True:
        continue
    tag = rel.get("tag_name")
    if isinstance(tag, str) and re.fullmatch(r"^v(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})-beta\.[1-9][0-9]{0,8}$", tag):
        tags.append(tag)
for tag in tags:
    print("beta:" + tag)
if len(items) < 100:
    print("last")
'
}

tag_key() {
    local core="${1#v}" version prerelease beta=0 major=0 minor=0 patch=0
    version="${core%%-*}"
    if [[ "$core" == *-* ]]; then
        prerelease="${core#*-}"
        if [[ "$prerelease" =~ ^beta\.([0-9]+)$ ]]; then
            beta="${BASH_REMATCH[1]}"
        fi
    fi
    IFS=. read -r major minor patch <<< "$version"
    printf '%010d.%010d.%010d.%010d.%s' "${major:-0}" "${minor:-0}" "${patch:-0}" "$beta" "$1"
}

tag_is_newer() {
    if [[ -z "$2" ]]; then
        return 0
    fi
    [[ "$(tag_key "$1")" > "$(tag_key "$2")" ]]
}

verified_install_manager() {
    local manager="$1" receipt="$INSTALL_DIR/installed-versions.json" expected
    [[ -f "$manager" && -x "$manager" && ! -L "$manager" ]] || return 1
    [[ -f "$receipt" && ! -L "$receipt" ]] || return 1
    python_usable || return 1
    expected="$(python3 -c '
import json, re, sys
try:
    with open(sys.argv[1], "rb") as receipt:
        data = receipt.read(1048577)
    if len(data) > 1048576:
        sys.exit(2)
    row = json.loads(data)["files"]["neon"]
    if not isinstance(row, list) or len(row) != 2 or not isinstance(row[1], str) or not re.fullmatch(r"[0-9a-fA-F]{64}", row[1]):
        sys.exit(2)
    print(row[1].lower())
except (OSError, ValueError, TypeError, KeyError, IndexError):
    sys.exit(2)
' "$receipt")" || return 1
    [[ "$(file_sha256 "$manager")" == "$expected" ]]
}

resolve_beta_tag() {
    local page api_json parsed line beta=""
    python_usable || die "Beta release selection needs Python 3"
    for page in 1 2 3; do
        api_json="$(curl -fsSL --retry 3 --connect-timeout 15 --max-time 120 --retry-max-time 180 -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases?per_page=100&page=${page}")" \
            || die "could not query GitHub releases for ${REPO} (network or rate limit)"
        parsed="$(printf '%s' "$api_json" | beta_tag_from_json)" \
            || die "could not parse the GitHub releases response for ${REPO}"
        while IFS= read -r line; do
            case "$line" in
                beta:*)
                    if tag_is_newer "${line#beta:}" "$beta"; then beta="${line#beta:}"; fi
                    ;;
                last) break 2 ;;
            esac
        done <<< "$parsed"
    done
    printf '%s' "$beta"
}

resolve_stable_tag() {
    local api_json tag
    python_usable || die "Stable release selection needs Python 3"
    api_json="$(curl -fsSL --retry 3 --connect-timeout 15 --max-time 120 --retry-max-time 180 -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases/latest")" \
        || die "could not resolve the stable release; if only betas are published, use --beta"
    tag="$(printf '%s' "$api_json" | python3 -c '
import json, re, sys
try:
    release = json.load(sys.stdin)
except ValueError:
    sys.exit(2)
if not isinstance(release, dict) or release.get("draft") is not False or release.get("prerelease") is not False:
    sys.exit(2)
tag = release.get("tag_name")
if not isinstance(tag, str) or not re.fullmatch(r"v(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})", tag):
    sys.exit(2)
print(tag)
')" || die "no valid published stable release; use --beta if desired"
    printf '%s' "$tag"
}

download() {
    local url="$1" out="$2" limit="$3"
    curl -fsSL --proto "=https" --proto-redir "=https" --max-redirs 5 --max-filesize "$limit" --retry 3 --connect-timeout 15 --max-time 120 --retry-max-time 180 "$url" -o "$out" \
        || die "download failed: $url"
}

acquire_lock

if [[ -e "$INSTALL_DIR/installed-versions.json" || -L "$INSTALL_DIR/installed-versions.json" ||
      -e "$INSTALL_DIR/.neon-ownership.json" || -L "$INSTALL_DIR/.neon-ownership.json" ||
      ( -f "$INSTALL_DIR/neon.toml" && -f "$INSTALL_DIR/mpv.conf" ) ]]; then
    manager=""
    if [[ -e "$INSTALL_DIR/neon" || -L "$INSTALL_DIR/neon" ]]; then
        verified_install_manager "$INSTALL_DIR/neon" && manager="$INSTALL_DIR/neon"
    elif owned_path_manager && verified_install_manager "$BIN_DIR/neon"; then
        manager="$BIN_DIR/neon"
        printf 'PATH  using the verified shared manager for this installation\n' >&2
    fi
    [[ -n "$manager" ]] || die "existing manager does not match the installed receipt; run the manager from a verified release bundle with --dir <installation> repair, or choose a new directory if the receipt is missing"
    update_args=(--dir "$INSTALL_DIR" update)
    if [[ "$CHANNEL_EXPLICIT" -eq 1 ]]; then update_args+=(--channel "$CHANNEL"); fi
    if [[ -t 1 && -t 2 && -z "${CI:-}" && -z "${NEON_NONINTERACTIVE:-}" ]] && { exec 3</dev/tty; } 2>/dev/null; then
        "$manager" "${update_args[@]}" <&3 3<&-
        exec 3<&-
    else
        "$manager" "${update_args[@]}" </dev/null
    fi
    if owned_path_manager; then
        ensure_unix_path
    else
        [[ -x "$INSTALL_DIR/neon" && ! -L "$INSTALL_DIR/neon" ]] || die "update finished without an available manager"
        printf 'PATH  use %s/neon for this installation\n' "$INSTALL_DIR" >&2
    fi
    if [[ -n "$PATH_SUMMARY" ]]; then printf 'PATH  %s\n' "$PATH_SUMMARY" >&2; fi
    exit 0
fi

if [[ -e "$INSTALL_DIR/neon" || -L "$INSTALL_DIR/neon" ]]; then
    die "existing unrelated manager in $INSTALL_DIR; choose another install directory"
fi
if [[ "$CHANNEL" == "beta" ]]; then
    RELEASE_TAG="$(resolve_beta_tag)"
    if [[ -z "$RELEASE_TAG" ]]; then
        die "no published beta prerelease found for ${REPO}"
    fi
else
    RELEASE_TAG="$(resolve_stable_tag)"
fi
BASE_URL="https://github.com/${REPO}/releases/download/${RELEASE_TAG}"

TMP_DIR="$(mktemp -d)" || die "could not create a temporary directory"

if [[ "$IS_TTY" -eq 1 ]]; then printf 'Preparing Neon...' >&2; DOWNLOADING=1; fi
download "${BASE_URL}/${ARCHIVE}" "${TMP_DIR}/${ARCHIVE}" 536870912
download "${BASE_URL}/SHA256SUMS.txt" "${TMP_DIR}/SHA256SUMS.txt" 262144
[[ -s "${TMP_DIR}/${ARCHIVE}" ]] || { die "downloaded ${ARCHIVE} is empty"; }
[[ -s "${TMP_DIR}/SHA256SUMS.txt" ]] || { die "downloaded SHA256SUMS.txt is empty; refusing to install unverified bytes"; }

EXPECTED="$(awk -v name="$ARCHIVE" '{sub(/\r$/, ""); sub(/^\*/, "", $2)} NF == 2 && $2 == name {print tolower($1)}' "$TMP_DIR/SHA256SUMS.txt")"
if [[ "$(printf '%s\n' "$EXPECTED" | grep -c .)" -ne 1 || ! "$EXPECTED" =~ ^[0-9a-f]{64}$ ]]; then
    die "SHA256SUMS.txt must contain exactly one valid checksum for $ARCHIVE; refusing to install"
fi

if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
    ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
    die "neither sha256sum nor shasum is available; refusing to install unverified bytes"
fi

if [[ "$ACTUAL" != "$EXPECTED" ]]; then
    die "SHA-256 mismatch for ${ARCHIVE}: expected ${EXPECTED}, got ${ACTUAL}; refusing to install"
fi

BUNDLE_DIR="${TMP_DIR}/bundle"
mkdir -p "$BUNDLE_DIR"
python3 - "${TMP_DIR}/${ARCHIVE}" "$BUNDLE_DIR" "$PLUGIN" <<'PYTHON' || die "release archive is invalid or exceeds extraction limits"
import gzip
import pathlib
import re
import sys

limit = 512 * 1024 * 1024
archive, bundle, plugin = sys.argv[1:]
bundle = pathlib.Path(bundle)
allowed = {"neon", plugin, "manifest.json", "LICENSE", "THIRD_PARTY_NOTICES.txt"}
directories = {".", "ui", "ui/neon_ui"}

def pax_path(payload):
    path = None
    while payload:
        prefix, _, _ = payload.partition(b" ")
        if not prefix.isdigit():
            raise ValueError("Invalid PAX length")
        length = int(prefix)
        if not len(prefix) + 2 < length <= len(payload) or payload[length - 1] != 10:
            raise ValueError("Invalid PAX record")
        key, sep, value = payload[len(prefix) + 1:length - 1].partition(b"=")
        if not sep:
            raise ValueError("Invalid PAX record")
        if key == b"path":
            path = value.decode("utf-8")
        elif key not in (b"mtime", b"atime", b"ctime", b"uid", b"gid", b"uname", b"gname"):
            raise ValueError("Unsupported PAX record")
        payload = payload[length:]
    return path

def field(data):
    return data.split(b"\0", 1)[0].decode("utf-8")

try:
    seen = set()
    override = None
    remaining = limit
    with gzip.open(archive, "rb") as compressed:
        def read(count, exact=True):
            global remaining
            if not 0 <= count <= remaining + 1:
                raise ValueError("Decompressed archive exceeds limit")
            data = compressed.read(count)
            remaining -= len(data)
            if remaining < 0:
                raise ValueError("Decompressed archive exceeds limit")
            if exact and len(data) != count:
                raise ValueError("Truncated archive")
            return data

        for _ in range(1024):
            header = read(512)
            if header == bytes(512):
                if override is not None or read(512) != bytes(512):
                    raise ValueError("Missing tar end marker")
                while True:
                    padding = read(min(64 * 1024, remaining + 1), False)
                    if not padding:
                        break
                    if any(padding):
                        raise ValueError("Unexpected data after tar end marker")
                break
            checksum = sum(header[:148]) + 8 * 32 + sum(header[156:])
            if int(field(header[148:156]).strip(), 8) != checksum:
                raise ValueError("Invalid tar header checksum")
            size = int(field(header[124:136]).strip(), 8)
            kind = header[156:157]
            if not 0 <= size <= remaining:
                raise ValueError("Invalid archive entry size")
            if kind in (b"x", b"g"):
                if size > 64 * 1024 or override is not None:
                    raise ValueError("Invalid PAX entry")
                override = pax_path(read(size))
                read(-size % 512)
                if kind == b"g" and override is not None:
                    raise ValueError("Unsupported global PAX path")
                continue
            prefix = field(header[345:500])
            name = override if override is not None else (
                prefix + "/" + field(header[:100]) if prefix else field(header[:100])
            )
            override = None
            name = name[2:] if name.startswith("./") else name
            if kind == b"5" and size == 0:
                name = name.rstrip("/") or "."
                if name not in directories or name in seen:
                    raise ValueError("Unsupported or duplicate directory")
                seen.add(name)
                continue
            if (
                name in seen or kind not in (b"0", b"\0")
                or not (name in allowed or re.fullmatch(r"ui/neon_ui/[A-Za-z0-9_]+\.lua", name))
            ):
                raise ValueError("Unsupported or duplicate release entry")
            seen.add(name)
            target = bundle / name
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as output:
                left = size
                while left:
                    data = read(min(left, 64 * 1024))
                    output.write(data)
                    left -= len(data)
            read(-size % 512)
            target.chmod(0o755 if name in {"neon", plugin} else 0o644)
        else:
            raise ValueError("Too many archive entries")
except (OSError, EOFError, ValueError) as exc:
    print("Invalid release archive:", str(exc) if isinstance(exc, ValueError) else type(exc).__name__, file=sys.stderr)
    sys.exit(1)
PYTHON
for required in neon "$PLUGIN" manifest.json ui/neon_ui/main.lua ui/neon_ui/pages.lua ui/neon_ui/renderer.lua ui/neon_ui/widgets.lua ui/neon_ui/neon_i18n.lua; do
    if [[ ! -s "${BUNDLE_DIR}/${required}" ]]; then
        die "incomplete release archive: missing or empty ${required}"
    fi
done
MANAGER_STAGE="$(mktemp -d "$TMP_DIR/.neon-install.XXXXXX")" || die "cannot stage Neon in temporary storage"
install -m 0755 "$BUNDLE_DIR/neon" "$MANAGER_STAGE/neon" || die "could not stage neon in $INSTALL_DIR"
export NEON_BUNDLE_SHA256="$ACTUAL"
export NEON_BUNDLE_TAG="$RELEASE_TAG"
export NEON_RELEASE_SUMMARY="$ARCHIVE (sha256 ${ACTUAL:0:12})"
export NEON_BOOTSTRAP_PATH_MANAGER=1
export NEON_BOOTSTRAP_HANDOFF=1
if [[ "$IS_TTY" -eq 1 ]]; then printf '\r\033[2K' >&2; DOWNLOADING=0; fi
install_args=(--dir "$INSTALL_DIR" install --channel "$CHANNEL" --bundle-dir "$BUNDLE_DIR")
if [[ -t 1 && -z "${CI:-}" && -z "${NEON_NONINTERACTIVE:-}" ]] && { exec 3</dev/tty; } 2>/dev/null; then
    if "$MANAGER_STAGE/neon" "${install_args[@]}" <&3 3<&-; then
        :
    else
        status=$?
        [[ "$status" -ne 130 ]] || exit 130
        die "setup stopped; review the output before retrying (shell PATH unchanged)"
    fi
    exec 3<&-
else
    if "$MANAGER_STAGE/neon" "${install_args[@]}" </dev/null; then
        :
    else
        status=$?
        [[ "$status" -ne 130 ]] || exit 130
        die "setup failed; review the output before retrying (shell PATH unchanged)"
    fi
fi

if [[ ! -f "$INSTALL_DIR/neon" || -L "$INSTALL_DIR/neon" ]] || ! cmp -s "$MANAGER_STAGE/neon" "$INSTALL_DIR/neon"; then
    die "setup returned without installing the expected manager; PATH was not changed"
fi
if owned_path_manager && cmp -s "$MANAGER_STAGE/neon" "$BIN_DIR/neon"; then
    ensure_unix_path
else
    printf 'PATH  kept the existing shared manager; use %s/neon for this installation\n' "$INSTALL_DIR" >&2
fi
if [[ -n "$PATH_SUMMARY" ]]; then printf 'PATH  %s\n' "$PATH_SUMMARY" >&2; fi

installed_root="$(cd -- "$INSTALL_DIR" && pwd -P)" || die "cannot locate the installed manager"
printf '\nNeon installed. Launch with:\n  %q open\n' "$installed_root/neon" >&2
