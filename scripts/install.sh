#!/usr/bin/env bash
set -euo pipefail

REPO="EithonX/mpv-neon"
CHANNEL="stable"
INSTALL_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/mpv"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --beta) CHANNEL="beta"; shift ;;
        --dir) INSTALL_DIR="$2"; shift 2 ;;
        *) echo "Unknown option: $1" >&2; exit 1 ;;
    esac
done

OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS:$ARCH" in
    Linux:x86_64)   TARGET="x86_64-unknown-linux-gnu" ;;
    Darwin:arm64)   TARGET="aarch64-apple-darwin" ;;
    Darwin:x86_64)  TARGET="x86_64-apple-darwin" ;;
    *) echo "Unsupported platform: $OS/$ARCH" >&2; exit 1 ;;
esac

ARCHIVE="neon-${TARGET}.tar.gz"
if [[ "$CHANNEL" == "beta" ]]; then
    BASE_URL="https://github.com/${REPO}/releases/download/beta"
else
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
fi

BIN_DIR="${HOME}/.local/bin"
if [[ -x "$BIN_DIR/neon" && -f "$INSTALL_DIR/neon.toml" && -f "$INSTALL_DIR/mpv.conf" ]]; then
    exec "$BIN_DIR/neon" --dir "$INSTALL_DIR" update --channel "$CHANNEL"
fi
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading ${ARCHIVE} (${CHANNEL})..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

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

mkdir -p "$INSTALL_DIR"
mkdir -p "$TMP_DIR/ui/neon_ui"
case "$OS" in
    Darwin) PLUGIN=libneon.dylib ;;
    Linux) PLUGIN=libneon.so ;;
esac
for member in neon "$PLUGIN" ui/neon_ui/{main,pages,renderer,widgets}.lua; do
    tar -xOzf "$TMP_DIR/$ARCHIVE" "./$member" > "$TMP_DIR/$member"
    [[ -s "$TMP_DIR/$member" ]] || { echo "Missing $member" >&2; exit 1; }
done
mkdir -p "$BIN_DIR"
install -m 0755 "${TMP_DIR}/neon" "${BIN_DIR}/neon"
"${BIN_DIR}/neon" --dir "$INSTALL_DIR" install --bundle-dir "$TMP_DIR"
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "Add $BIN_DIR to PATH to run neon." ;;
esac
