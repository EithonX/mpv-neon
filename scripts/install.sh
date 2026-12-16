#!/usr/bin/env bash
set -euo pipefail

REPO="EithonX/mpv-neon"
CHANNEL="${NEON_CHANNEL:-stable}"
INSTALL_DIR="${NEON_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/mpv}"
NO_PATH=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --beta) CHANNEL="beta"; shift ;;
        --channel) CHANNEL="$2"; shift 2 ;;
        --dir) INSTALL_DIR="$2"; shift 2 ;;
        --no-path) NO_PATH=1; shift ;;
        *) echo "Unknown option: $1" >&2; exit 1 ;;
    esac
done

case "$CHANNEL" in
    stable|beta) ;;
    *) echo "Invalid channel: $CHANNEL (expected stable or beta)" >&2; exit 1 ;;
esac

if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
    C_ACCENT=$'\033[33m'
    C_GREEN=$'\033[32m'
    C_DIM=$'\033[90m'
    C_BOLD=$'\033[1m'
    C_RESET=$'\033[0m'
else
    C_ACCENT="" C_GREEN="" C_DIM="" C_BOLD="" C_RESET=""
fi

header()  { printf "\n%s┌%s  %s%s%s\n%s│%s\n" "$C_ACCENT" "$C_RESET" "$C_BOLD" "$1" "$C_RESET" "$C_DIM" "$C_RESET"; }
section() { printf "%s│%s\n%s◇%s  %s%s%s\n" "$C_DIM" "$C_RESET" "$C_ACCENT" "$C_RESET" "$C_BOLD" "$1" "$C_RESET"; }
ok()      { printf "%s│%s  %s●%s %s\n" "$C_DIM" "$C_RESET" "$C_GREEN" "$C_RESET" "$1"; }
info()    { printf "%s│%s  %s○%s %s\n" "$C_DIM" "$C_RESET" "$C_DIM" "$C_RESET" "$1"; }

ensure_unix_path() {
    if [[ "$NO_PATH" -ne 0 ]]; then
        return
    fi
    case ":$PATH:" in
        *":$BIN_DIR:"*)
            info "PATH already contains ${BIN_DIR}"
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
                ok "Added ${BIN_DIR} to ${SHELL_RC} (run: source ${SHELL_RC})"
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
if [[ "$CHANNEL" == "beta" ]]; then
    BASE_URL="https://github.com/${REPO}/releases/download/beta"
else
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
fi

BIN_DIR="${HOME}/.local/bin"
header "Neon (${CHANNEL})"
info "target: ${TARGET}"
info "bin:    ${BIN_DIR}/neon"
info "config: ${INSTALL_DIR}"

if [[ -x "$BIN_DIR/neon" && -f "$INSTALL_DIR/neon.toml" && -f "$INSTALL_DIR/mpv.conf" ]]; then
    section "Existing installation"
    ensure_unix_path
    exec "$BIN_DIR/neon" --dir "$INSTALL_DIR" update --channel "$CHANNEL" --no-header
fi
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

section "Downloading release (${CHANNEL})"
info "fetching ${ARCHIVE}..."
curl -fsSL --retry 3 --connect-timeout 15 "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL --retry 3 --connect-timeout 15 "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"
ok "${ARCHIVE}"

EXPECTED="$(awk -v name="$ARCHIVE" '{sub(/\r$/, ""); sub(/^\*/, "", $2)} NF == 2 && $2 == name {print tolower($1)}' "$TMP_DIR/SHA256SUMS.txt")"
[[ "$EXPECTED" =~ ^[0-9a-f]{64}$ ]] || { echo "Invalid checksum entry for $ARCHIVE" >&2; exit 1; }

if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
    ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
fi

if [[ "$ACTUAL" != "$EXPECTED" ]]; then
    echo "SHA-256 mismatch: expected ${EXPECTED}, got ${ACTUAL}" >&2
    exit 1
fi
ok "SHA-256 verified (${ACTUAL:0:12})"

BUNDLE_DIR="${TMP_DIR}/bundle"
mkdir -p "$INSTALL_DIR"
mkdir -p "$BUNDLE_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$BUNDLE_DIR"
if [[ ! -f "${BUNDLE_DIR}/neon" || ! -f "${BUNDLE_DIR}/${PLUGIN}" || ! -f "${BUNDLE_DIR}/ui/neon_ui/main.lua" ]]; then
    echo "Incomplete release archive: missing neon, ${PLUGIN}, or ui/neon_ui/main.lua" >&2
    exit 1
fi
mkdir -p "$BIN_DIR"
install -m 0755 "${BUNDLE_DIR}/neon" "${BIN_DIR}/neon"
ok "Installed ${BIN_DIR}/neon"
ensure_unix_path

"${BIN_DIR}/neon" --dir "$INSTALL_DIR" install --channel "$CHANNEL" --bundle-dir "$BUNDLE_DIR" --no-header
