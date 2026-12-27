#!/bin/sh
# 1-line macOS & Linux installer for agy-fast-mem (SHA-256 verified, zero Node/Python/Rust required).
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.sh | sh -s -- --replace-legacy
#   curl -fsSL https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.sh | sh -s -- --lazy

set -eu

REPO="VRVirtuosos/agy-fast-mem"
VERSION="${AGY_FAST_MEM_VERSION:-latest}"
INSTALL_ARGS=""

for arg in "$@"; do
  case "$arg" in
    --version=*)
      VERSION="${arg#--version=}"
      ;;
    --replace-legacy|--lazy|--skip-doctor)
      INSTALL_ARGS="$INSTALL_ARGS $arg"
      ;;
    --tools=*)
      TOOLS_VAL="${arg#--tools=}"
      case "$TOOLS_VAL" in
        ""|*[!A-Za-z0-9_,]*)
          echo "Invalid --tools value: $TOOLS_VAL" >&2
          exit 1
          ;;
      esac
      INSTALL_ARGS="$INSTALL_ARGS --tools $TOOLS_VAL"
      ;;
    *)
      echo "Unknown option: $arg" >&2
      echo "Supported options: --replace-legacy --lazy --skip-doctor --tools=a,b --version=vX.Y.Z" >&2
      exit 1
      ;;
  esac
done

OS="$(uname -s)"
ARCH="$(uname -m)"

ASSET=""
case "$OS/$ARCH" in
  Darwin/arm64|Darwin/aarch64)
    ASSET="agy-fast-mem-macos-arm64"
    ;;
  Linux/x86_64|Linux/amd64)
    ASSET="agy-fast-mem-linux-x64"
    ;;
  *)
    echo "No prebuilt release binary for $OS/$ARCH yet." >&2
    echo "Build natively from source (Rust 1.80+):" >&2
    echo "  git clone https://github.com/$REPO.git && cd agy-fast-mem && cargo build --release && ./target/release/agy-fast-mem install" >&2
    exit 1
    ;;
esac

if [ "$VERSION" = "latest" ]; then
  BASE_URL="https://github.com/$REPO/releases/latest/download"
else
  BASE_URL="https://github.com/$REPO/releases/download/$VERSION"
fi

TMP_DIR="$(mktemp -d 2>/dev/null || mktemp -d -t agy-fast-mem-install)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

download() {
  url="$1"
  out="$2"
  if command -v curl >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -fsSL --connect-timeout 10 --max-time 120 "$url" -o "$out"
  elif command -v wget >/dev/null 2>&1; then
    wget --https-only -qO "$out" "$url"
  else
    echo "ERROR: Neither curl nor wget is installed." >&2
    exit 1
  fi
}

BIN_PATH="$TMP_DIR/agy-fast-mem"
SUMS_PATH="$TMP_DIR/SHA256SUMS.txt"

echo "Downloading $ASSET from $BASE_URL ..."
download "$BASE_URL/$ASSET" "$BIN_PATH"
download "$BASE_URL/SHA256SUMS.txt" "$SUMS_PATH"

EXPECTED="$(awk -v target="$ASSET" '{ f=$2; sub(/^\*/, "", f); if (f == target && $1 ~ /^[0-9a-fA-F]{64}$/) { print $1; exit } }' "$SUMS_PATH")"
if [ -z "$EXPECTED" ]; then
  echo "ERROR: Could not find valid SHA-256 entry for $ASSET in SHA256SUMS.txt" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "$BIN_PATH" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL="$(shasum -a 256 "$BIN_PATH" | awk '{print $1}')"
else
  echo "ERROR: Neither sha256sum nor shasum is installed to verify download integrity." >&2
  exit 1
fi

EXPECTED_LC="$(printf '%s' "$EXPECTED" | tr 'A-F' 'a-f')"
ACTUAL_LC="$(printf '%s' "$ACTUAL" | tr 'A-F' 'a-f')"
if [ "$ACTUAL_LC" != "$EXPECTED_LC" ]; then
  echo "ERROR: SHA-256 mismatch for $ASSET! Expected $EXPECTED_LC, got $ACTUAL_LC" >&2
  exit 1
fi
echo "SHA-256 verified: $ACTUAL_LC"

chmod +x "$BIN_PATH"
if [ "$OS" = "Darwin" ] && command -v xattr >/dev/null 2>&1; then
  xattr -d com.apple.quarantine "$BIN_PATH" 2>/dev/null || true
fi

# shellcheck disable=SC2086
"$BIN_PATH" install $INSTALL_ARGS
