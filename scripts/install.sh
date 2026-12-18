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
if ! command -v tar >/dev/null 2>&1; then
    die "tar is required but was not found on PATH"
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

write_path_manager_marker() {
    local digest tmp
    if command -v sha256sum >/dev/null 2>&1; then
        digest="$(sha256sum "${BIN_DIR}/neon" | awk '{print $1}')"
    elif command -v shasum >/dev/null 2>&1; then
        digest="$(shasum -a 256 "${BIN_DIR}/neon" | awk '{print $1}')"
    else
        printf 'neon install: warning: could not record PATH manager ownership (no SHA-256 tool)\n' >&2
        return
    fi
    case "$digest" in
        *[!0-9a-f]*|'')
            printf 'neon install: warning: could not record PATH manager ownership\n' >&2
            return
            ;;
    esac
    if [[ "${#digest}" -ne 64 ]]; then
        printf 'neon install: warning: could not record PATH manager ownership\n' >&2
        return
    fi
    tmp="$(mktemp "${BIN_DIR}/.neon-manager-owner.XXXXXX")" || {
        printf 'neon install: warning: could not record PATH manager ownership\n' >&2
        return
    }
    if ! printf 'schema=1\ninstall_root=%s\nmanager_sha256=%s\n' "$INSTALL_DIR" "$digest" > "$tmp" \
        || ! chmod 0644 "$tmp" \
        || ! mv -f "$tmp" "${BIN_DIR}/.neon-manager-owner"; then
        rm -f "$tmp"
        printf 'neon install: warning: could not record PATH manager ownership\n' >&2
    fi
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
    if python_usable; then
        python3 -c '
import json, re, sys
try:
    items = json.load(sys.stdin)
except Exception:
    sys.exit(2)
if not isinstance(items, list):
    sys.exit(2)
def key(tag):
    core = tag[1:] if tag.startswith("v") else tag
    version, _, prerelease = core.partition("-")
    parts = []
    for part in version.split("."):
        parts.append(int(part) if part.isdigit() else 0)
    while len(parts) < 3:
        parts.append(0)
    beta = 0
    if prerelease.startswith("beta.") and prerelease[5:].isdigit():
        beta = int(prerelease[5:])
    return (parts[0], parts[1], parts[2], beta, tag)
beta = ""
fallback = ""
for rel in items:
    if not isinstance(rel, dict) or rel.get("draft") or not rel.get("prerelease"):
        continue
    tag = rel.get("tag_name") or ""
    if not re.fullmatch(r"[A-Za-z0-9._-]{1,64}", tag):
        continue
    if "-beta." in tag:
        if not beta or key(tag) > key(beta):
            beta = tag
    elif not fallback or key(tag) > key(fallback):
        fallback = tag
if beta:
    print("beta:" + beta)
if fallback:
    print("fallback:" + fallback)
'
    else
        tr '{' '\n' | awk '
            function version_key(tag,    core, n, parts, pre, beta) {
                core = tag
                sub(/^v/, "", core)
                pre = ""
                if (match(core, /-/)) {
                    pre = substr(core, RSTART + 1)
                    core = substr(core, 1, RSTART - 1)
                }
                n = split(core, parts, ".")
                beta = 0
                if (pre ~ /^beta\.[0-9]+$/) {
                    beta = substr(pre, 6) + 0
                }
                return sprintf("%010d.%010d.%010d.%010d.%s", parts[1] + 0, parts[2] + 0, parts[3] + 0, beta, tag)
            }
            /"draft"[[:space:]]*:[[:space:]]*false/ && /"prerelease"[[:space:]]*:[[:space:]]*true/ {
                if (match($0, /"tag_name"[[:space:]]*:[[:space:]]*"[A-Za-z0-9._-]+"/)) {
                    tag = substr($0, RSTART, RLENGTH)
                    sub(/^"tag_name"[[:space:]]*:[[:space:]]*"/, "", tag)
                    sub(/"$/, "", tag)
                    if (tag ~ /-beta\./) {
                        if (beta == "" || version_key(tag) > version_key(beta)) beta = tag
                    } else if (fallback == "" || version_key(tag) > version_key(fallback)) {
                        fallback = tag
                    }
                }
            }
            END {
                if (beta != "") print "beta:" beta
                if (fallback != "") print "fallback:" fallback
            }
        '
    fi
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

resolve_beta_tag() {
    local page api_json parsed line beta="" fallback=""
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
                fallback:*)
                    if tag_is_newer "${line#fallback:}" "$fallback"; then fallback="${line#fallback:}"; fi
                    ;;
            esac
        done <<< "$parsed"
        if [[ "$api_json" == "[]" ]]; then
            break
        fi
    done
    if [[ -n "$beta" ]]; then
        printf '%s' "$beta"
    else
        printf '%s' "$fallback"
    fi
}

download() {
    local url="$1" out="$2"
    curl -fsSL --retry 3 --connect-timeout 15 --max-time 120 --retry-max-time 180 "$url" -o "$out" \
        || die "download failed: $url"
}

acquire_lock

if [[ -x "$BIN_DIR/neon" && -f "$INSTALL_DIR/neon.toml" && -f "$INSTALL_DIR/mpv.conf" ]]; then
    if [[ "$CHANNEL_EXPLICIT" -eq 1 ]]; then
        "$BIN_DIR/neon" --dir "$INSTALL_DIR" update --channel "$CHANNEL"
    else
        "$BIN_DIR/neon" --dir "$INSTALL_DIR" update
    fi
    ensure_unix_path
    write_path_manager_marker
    if [[ -n "$PATH_SUMMARY" ]]; then printf 'PATH  %s\n' "$PATH_SUMMARY" >&2; fi
    exit 0
fi

if [[ "$CHANNEL" == "beta" ]]; then
    BETA_TAG="$(resolve_beta_tag)"
    if [[ -z "$BETA_TAG" ]]; then
        die "no published beta prerelease found for ${REPO}"
    fi
    BASE_URL="https://github.com/${REPO}/releases/download/${BETA_TAG}"
else
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
fi

TMP_DIR="$(mktemp -d)" || die "could not create a temporary directory"

if [[ "$IS_TTY" -eq 1 ]]; then printf 'Downloading Neon...' >&2; DOWNLOADING=1; fi
download "${BASE_URL}/${ARCHIVE}" "${TMP_DIR}/${ARCHIVE}"
download "${BASE_URL}/SHA256SUMS.txt" "${TMP_DIR}/SHA256SUMS.txt"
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
mkdir -p "$INSTALL_DIR" || die "cannot create install directory $INSTALL_DIR"
mkdir -p "$BUNDLE_DIR"
while IFS= read -r entry; do
    case "$entry" in
        /*|../*|*/../*|*/..)
            die "unsafe path in release archive: $entry" ;;
    esac
done < <(tar -tzf "${TMP_DIR}/${ARCHIVE}") || die "could not list ${ARCHIVE}"
if grep -q '^[lh]' < <(tar -tvzf "${TMP_DIR}/${ARCHIVE}"); then
    die "release archive contains a link entry; refusing to extract"
fi
tar --no-same-owner -xzf "${TMP_DIR}/${ARCHIVE}" -C "$BUNDLE_DIR" || { die "could not extract ${ARCHIVE}"; }
for required in neon "$PLUGIN" manifest.json ui/neon_ui/main.lua ui/neon_ui/pages.lua ui/neon_ui/renderer.lua ui/neon_ui/widgets.lua; do
    if [[ ! -s "${BUNDLE_DIR}/${required}" ]]; then
        die "incomplete release archive: missing or empty ${required}"
    fi
done
mkdir -p "$BIN_DIR" || die "cannot create $BIN_DIR"
[[ ! -d "$BIN_DIR/neon" ]] || die "a directory already exists at $BIN_DIR/neon"
MANAGER_STAGE="$(mktemp -d "$BIN_DIR/.neon-install.XXXXXX")" || die "cannot stage Neon in $BIN_DIR"
install -m 0755 "${BUNDLE_DIR}/neon" "${MANAGER_STAGE}/neon" || die "could not stage neon in $BIN_DIR"
export NEON_RELEASE_SUMMARY="${ARCHIVE} (sha256 ${ACTUAL:0:12})"
if [[ "$IS_TTY" -eq 1 ]]; then printf '\r\033[2K' >&2; DOWNLOADING=0; fi
"${MANAGER_STAGE}/neon" --dir "$INSTALL_DIR" install --channel "$CHANNEL" --bundle-dir "$BUNDLE_DIR" \
    || die "setup failed; the existing CLI and PATH were not changed"
mv -f "${MANAGER_STAGE}/neon" "${BIN_DIR}/neon" || die "setup completed, but Neon could not be placed on PATH; re-run the installer"
ensure_unix_path
write_path_manager_marker
if [[ -n "$PATH_SUMMARY" ]]; then printf 'PATH  %s\n' "$PATH_SUMMARY" >&2; fi
