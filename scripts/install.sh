#!/usr/bin/env bash
set -euo pipefail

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
        --channel) CHANNEL="$2"; CHANNEL_EXPLICIT=1; shift 2 ;;
        --dir) INSTALL_DIR="$2"; shift 2 ;;
        --no-path) NO_PATH=1; shift ;;
        *) echo "Unknown option: $1" >&2; exit 1 ;;
    esac
done

case "$CHANNEL" in
    stable|beta) ;;
    *) echo "Invalid channel: $CHANNEL (expected stable or beta)" >&2; exit 1 ;;
esac

IS_TTY=0
if [[ -t 1 ]]; then
    IS_TTY=1
fi

if [[ "$IS_TTY" -eq 1 && -z "${NO_COLOR:-}" ]]; then
    C_ACCENT=$'\033[33m'
    C_GREEN=$'\033[32m'
    C_DIM=$'\033[90m'
    C_BOLD=$'\033[1m'
    C_RESET=$'\033[0m'
else
    C_ACCENT="" C_GREEN="" C_DIM="" C_BOLD="" C_RESET=""
fi

header() {
    printf "\n%s┌%s  %s%s%s\n%s│%s  %s%s%s\n" \
        "$C_ACCENT" "$C_RESET" "$C_BOLD" "$1" "$C_RESET" \
        "$C_DIM" "$C_RESET" "$C_DIM" "$2" "$C_RESET"
}

status_live() {
    if [[ "$IS_TTY" -eq 1 ]]; then
        printf "\r\033[2K%s◇%s  %-13s %s" "$C_ACCENT" "$C_RESET" "$1" "$2"
    fi
}

clear_live() {
    if [[ "$IS_TTY" -eq 1 ]]; then
        printf "\r\033[2K"
    fi
}

phase_done() {
    clear_live
    printf "%s●%s  %-13s %s\n" "$C_GREEN" "$C_RESET" "$1" "$2"
}

phase_info() {
    clear_live
    printf "%s○%s  %-13s %s\n" "$C_DIM" "$C_RESET" "$1" "$2"
}

ensure_unix_path() {
    if [[ "$NO_PATH" -ne 0 ]]; then
        return
    fi
    case ":$PATH:" in
        *":$BIN_DIR:"*)
            ;;
        *)
            SHELL_RC="${HOME}/.profile"
            case "${SHELL:-}" in
                */zsh) SHELL_RC="${HOME}/.zshrc" ;;
                */bash) SHELL_RC="${HOME}/.bashrc" ;;
            esac
            LINE='export PATH="$HOME/.local/bin:$PATH"'
            if [[ ! -f "$SHELL_RC" ]] || ! grep -Fq '.local/bin' "$SHELL_RC"; then
                printf '\n%s\n' "$LINE" >> "$SHELL_RC"
                phase_done "PATH" "added ${BIN_DIR} to ${SHELL_RC} (run: source ${SHELL_RC})"
            fi
            ;;
    esac
}

OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS:$ARCH" in
    Linux:x86_64)   TARGET="x86_64-unknown-linux-gnu"; PLUGIN="libneon.so" ;;
    Darwin:arm64)   TARGET="aarch64-apple-darwin"; PLUGIN="libneon.dylib" ;;
    Darwin:x86_64)  TARGET="x86_64-apple-darwin"; PLUGIN="libneon.dylib" ;;
    *) echo "Unsupported platform: $OS/$ARCH" >&2; exit 1 ;;
esac

ARCHIVE="neon-${TARGET}.tar.gz"
resolve_beta_tag() {
    local api_json
    api_json="$(curl -fsSL --retry 3 --connect-timeout 15 -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases?per_page=20")"
    if command -v python3 >/dev/null 2>&1; then
        printf '%s' "$api_json" | python3 -c '
import json, re, sys
items = json.load(sys.stdin)
fallback = ""
for rel in items:
    if rel.get("draft") or not rel.get("prerelease"):
        continue
    tag = rel.get("tag_name") or ""
    if not re.fullmatch(r"[A-Za-z0-9._-]{1,64}", tag):
        continue
    if "-beta." in tag:
        print(tag)
        sys.exit(0)
    if not fallback:
        fallback = tag
if fallback:
    print(fallback)
    sys.exit(0)
sys.exit(1)
'
    else
        printf '%s' "$api_json" | tr '{' '\n' | awk '
            /"draft"[[:space:]]*:[[:space:]]*false/ && /"prerelease"[[:space:]]*:[[:space:]]*true/ {
                if (match($0, /"tag_name"[[:space:]]*:[[:space:]]*"([A-Za-z0-9._-]+)"/, m)) {
                    print m[1]
                    exit 0
                }
            }
        '
    fi
}


BIN_DIR="${HOME}/.local/bin"
header "Neon (${CHANNEL})" "${TARGET} · ${INSTALL_DIR}"

if [[ -x "$BIN_DIR/neon" && -f "$INSTALL_DIR/neon.toml" && -f "$INSTALL_DIR/mpv.conf" ]]; then
    ensure_unix_path
    if [[ "$CHANNEL_EXPLICIT" -eq 1 ]]; then
        NEON_NO_HEADER=1 exec "$BIN_DIR/neon" --dir "$INSTALL_DIR" update --channel "$CHANNEL"
    else
        NEON_NO_HEADER=1 exec "$BIN_DIR/neon" --dir "$INSTALL_DIR" update
    fi
fi

if [[ "$CHANNEL" == "beta" ]]; then
    BETA_TAG="$(resolve_beta_tag)"
    if [[ -z "$BETA_TAG" ]]; then
        echo "No published beta prerelease found for ${REPO}" >&2
        exit 1
    fi
    BASE_URL="https://github.com/${REPO}/releases/download/${BETA_TAG}"
else
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

status_live "Release" "downloading ${ARCHIVE}..."
curl -fsSL --retry 3 --connect-timeout 15 "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL --retry 3 --connect-timeout 15 "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

EXPECTED="$(awk -v name="$ARCHIVE" '{sub(/\r$/, ""); sub(/^\*/, "", $2)} NF == 2 && $2 == name {print tolower($1)}' "$TMP_DIR/SHA256SUMS.txt")"
[[ "$EXPECTED" =~ ^[0-9a-f]{64}$ ]] || { clear_live; echo "Invalid checksum entry for $ARCHIVE" >&2; exit 1; }

if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
    ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
fi

if [[ "$ACTUAL" != "$EXPECTED" ]]; then
    clear_live
    echo "SHA-256 mismatch: expected ${EXPECTED}, got ${ACTUAL}" >&2
    exit 1
fi

BUNDLE_DIR="${TMP_DIR}/bundle"
mkdir -p "$INSTALL_DIR"
mkdir -p "$BUNDLE_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$BUNDLE_DIR"
if [[ ! -f "${BUNDLE_DIR}/neon" || ! -f "${BUNDLE_DIR}/${PLUGIN}" || ! -f "${BUNDLE_DIR}/ui/neon_ui/main.lua" ]]; then
    clear_live
    echo "Incomplete release archive: missing neon, ${PLUGIN}, or ui/neon_ui/main.lua" >&2
    exit 1
fi
mkdir -p "$BIN_DIR"
install -m 0755 "${BUNDLE_DIR}/neon" "${BIN_DIR}/neon"
phase_done "Release" "${ARCHIVE} (sha256 ${ACTUAL:0:12})"
ensure_unix_path

NEON_NO_HEADER=1 "${BIN_DIR}/neon" --dir "$INSTALL_DIR" install --channel "$CHANNEL" --bundle-dir "$BUNDLE_DIR"
