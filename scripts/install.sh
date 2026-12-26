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

path_manager_usable() {
    local recorded
    [[ -f "$BIN_DIR/neon" && ! -L "$BIN_DIR/neon" ]] || return 1
    path_marker_matches_root || return 1
    recorded="$(sed -n 's/^manager_sha256=//p' "$BIN_DIR/.neon-manager-owner" | tr 'A-F' 'a-f')"
    [[ "$recorded" == "$(file_sha256 "$BIN_DIR/neon")" ]] || return 1
    cmp -s "$MANAGER_STAGE/neon" "$BIN_DIR/neon"
}

write_path_manager_marker() {
    local digest tmp owner
    digest="$(file_sha256 "$BIN_DIR/neon")"
    [[ "$digest" =~ ^[0-9a-f]{64}$ ]] || return 1
    owner="$(cd -P "$INSTALL_DIR" && pwd -P)" || return 1
    tmp="$(mktemp "$BIN_DIR/.neon-manager-owner.XXXXXX")" || return 1
    if ! printf 'schema=1\ninstall_root=%s\nmanager_sha256=%s\n' "$owner" "$digest" > "$tmp" \
        || ! chmod 0644 "$tmp" \
        || ! mv -f "$tmp" "$BIN_DIR/.neon-manager-owner"; then
        rm -f "$tmp"
        return 1
    fi
}

# Legacy releases did not publish a root-local manager. Preserve an occupied
# shared manager rather than replacing an unrelated program or installation.
legacy_publish_allowed() {
    [[ ! -L "$BIN_DIR" && ! -L "$HOME/.local" ]] || return 1
    [[ ! -L "$BIN_DIR/neon" && ! -d "$BIN_DIR/neon" ]] || return 1
    [[ ! -L "$BIN_DIR/.neon-manager-owner" ]] || return 1
    if [[ -e "$BIN_DIR/.neon-manager-owner" ]]; then
        path_marker_matches_root || return 1
    else
        [[ ! -e "$BIN_DIR/neon" ]] || return 1
    fi
    for swap in "$BIN_DIR"/.neon-swap-*; do
        [[ ! -e "$swap" ]] || return 1
    done
    # A current manager uses a cross-install lock; never publish outside its
    # transaction protocol if that lock has already been created.
    [[ ! -e "$BIN_DIR/.neon-path-manager.lock" ]]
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
items = json.load(sys.stdin)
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

download() {
    local url="$1" out="$2"
    curl -fsSL --retry 3 --connect-timeout 15 --max-time 120 --retry-max-time 180 "$url" -o "$out" \
        || die "download failed: $url"
}

acquire_lock

if [[ -x "$BIN_DIR/neon" && -f "$INSTALL_DIR/neon.toml" && -f "$INSTALL_DIR/mpv.conf" ]]; then
    update_args=(--dir "$INSTALL_DIR" update)
    if [[ "$CHANNEL_EXPLICIT" -eq 1 ]]; then update_args+=(--channel "$CHANNEL"); fi
    if [[ -t 1 && -t 2 && -z "${CI:-}" && -z "${NEON_NONINTERACTIVE:-}" ]] && { exec 3</dev/tty; } 2>/dev/null; then
        "$BIN_DIR/neon" "${update_args[@]}" <&3 3<&-
        exec 3<&-
    else
        "$BIN_DIR/neon" "${update_args[@]}" </dev/null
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

if [[ "$IS_TTY" -eq 1 ]]; then printf 'Preparing Neon...' >&2; DOWNLOADING=1; fi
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
for required in neon "$PLUGIN" manifest.json ui/neon_ui/main.lua ui/neon_ui/pages.lua ui/neon_ui/renderer.lua ui/neon_ui/widgets.lua ui/neon_ui/neon_i18n.lua; do
    if [[ ! -s "${BUNDLE_DIR}/${required}" ]]; then
        die "incomplete release archive: missing or empty ${required}"
    fi
done
MANAGER_STAGE="$(mktemp -d "$TMP_DIR/.neon-install.XXXXXX")" || die "cannot stage Neon in temporary storage"
install -m 0755 "$BUNDLE_DIR/neon" "$MANAGER_STAGE/neon" || die "could not stage neon in $INSTALL_DIR"
export NEON_BUNDLE_SHA256="$ACTUAL"
export NEON_BUNDLE_TAG="${BETA_TAG:-}"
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

mkdir -p "$INSTALL_DIR" || die "cannot create install directory $INSTALL_DIR"

if path_manager_usable; then
    # The release manager installed both the executable and marker atomically.
    ensure_unix_path
elif [[ -f "$INSTALL_DIR/neon" && ! -L "$INSTALL_DIR/neon" ]] && cmp -s "$MANAGER_STAGE/neon" "$INSTALL_DIR/neon"; then
    printf 'PATH  kept the existing shared manager; use %s/neon for this installation\n' "$INSTALL_DIR" >&2
elif legacy_publish_allowed; then
    mkdir -p "$BIN_DIR" || die "cannot create $BIN_DIR"
    legacy_stage="$(mktemp "$BIN_DIR/.neon-install.XXXXXX")" || die "cannot stage legacy PATH manager"
    if ! install -m 0755 "$MANAGER_STAGE/neon" "$legacy_stage" || ! mv -f "$legacy_stage" "$BIN_DIR/neon"; then
        rm -f "$legacy_stage"
        die "setup completed, but Neon could not be placed on PATH; re-run the installer"
    fi
    write_path_manager_marker || die "setup completed, but could not record legacy PATH manager ownership"
    ensure_unix_path
else
    if [[ -e "$INSTALL_DIR/neon" || -L "$INSTALL_DIR/neon" ]]; then
        die "legacy setup completed, but the root-local manager and shared PATH manager are occupied; choose a different installation directory"
    fi
    install -m 0755 "$MANAGER_STAGE/neon" "$INSTALL_DIR/neon" || die "could not place legacy manager in $INSTALL_DIR"
    printf 'PATH  kept the existing shared manager; use %s/neon --dir %s for this legacy installation\n' "$INSTALL_DIR" "$INSTALL_DIR" >&2
fi
if [[ -n "$PATH_SUMMARY" ]]; then printf 'PATH  %s\n' "$PATH_SUMMARY" >&2; fi

printf "\nNeon is installed. Open Neon from your app launcher or run the installed manager.\n" >&2
