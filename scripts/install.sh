#!/usr/bin/env bash
set -euo pipefail

REPO="ml-rust/axp-browser"
VERSION=""
INSTALL_DIR="${HOME}/.local/bin"
HEADLESS=0
ASSUME_YES=0

usage() {
  cat <<'EOF'
Install axp-browser from GitHub Releases.

Usage:
  install.sh [options]

Options:
  --version <vX.Y.Z>  Install a specific release tag (default: latest)
  --dir <path>        Binary install directory (default: ~/.local/bin)
  --headless          Install the headless binary as axp-browser
  -y, --yes           Non-interactive mode (default behavior)
  -h, --help          Show this help message and exit
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      if [[ $# -lt 2 || -z "$2" ]]; then
        echo "error: --version requires a value (e.g. --version v0.1.0)" >&2
        exit 1
      fi
      VERSION="$2"
      shift 2
      ;;
    --version=*)
      VERSION="${1#*=}"
      if [[ -z "$VERSION" ]]; then
        echo "error: --version requires a non-empty value" >&2
        exit 1
      fi
      shift
      ;;
    --dir)
      if [[ $# -lt 2 || -z "$2" ]]; then
        echo "error: --dir requires a path" >&2
        exit 1
      fi
      INSTALL_DIR="$2"
      shift 2
      ;;
    --dir=*)
      INSTALL_DIR="${1#*=}"
      if [[ -z "$INSTALL_DIR" ]]; then
        echo "error: --dir requires a non-empty path" >&2
        exit 1
      fi
      shift
      ;;
    --headless)
      HEADLESS=1
      shift
      ;;
    -y|--yes)
      ASSUME_YES=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "error: required command not found: $1" >&2
    exit 1
  fi
}

need_cmd curl
need_cmd tar

if command -v sha256sum >/dev/null 2>&1; then
  SHA_TOOL="sha256sum"
elif command -v shasum >/dev/null 2>&1; then
  SHA_TOOL="shasum"
else
  echo "error: required command not found: sha256sum or shasum" >&2
  exit 1
fi

OS_RAW="$(uname -s)"
ARCH_RAW="$(uname -m)"

case "${OS_RAW}:${ARCH_RAW}" in
  Linux:x86_64|Linux:amd64)
    OS="linux"
    TARGET="x86_64-unknown-linux-gnu"
    ;;
  Darwin:arm64|Darwin:aarch64)
    OS="macos"
    TARGET="aarch64-apple-darwin"
    ;;
  *)
    echo "error: unsupported platform: ${OS_RAW} ${ARCH_RAW}" >&2
    echo "supported platforms: Linux x86_64, macOS arm64" >&2
    exit 1
    ;;
esac

if [[ -z "$VERSION" ]]; then
  RELEASE_JSON="$(curl -fsSL -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases/latest")"
  VERSION="$(printf '%s\n' "$RELEASE_JSON" | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  if [[ -z "$VERSION" ]]; then
    echo "error: could not determine latest release version for ${REPO}" >&2
    exit 1
  fi
fi

if [[ "$VERSION" == v* ]]; then
  TAG="$VERSION"
  VER="${VERSION#v}"
else
  TAG="v${VERSION}"
  VER="$VERSION"
fi

ARTIFACT="browsr-${VER}-${TARGET}.tar.gz"
CHECKSUM_FILE="${ARTIFACT}.sha256"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

if [[ "$ASSUME_YES" -eq 0 ]]; then
  echo "Installing axp-browser ${TAG} (${TARGET}) to ${INSTALL_DIR}..."
else
  echo "Installing axp-browser ${TAG} (${TARGET}) to ${INSTALL_DIR}..."
fi

curl -fsSL -o "${TMP_DIR}/${ARTIFACT}" "${BASE_URL}/${ARTIFACT}"
curl -fsSL -o "${TMP_DIR}/${CHECKSUM_FILE}" "${BASE_URL}/${CHECKSUM_FILE}"

EXPECTED_SHA="$(awk 'NR==1 { print tolower($1) }' "${TMP_DIR}/${CHECKSUM_FILE}")"
if [[ -z "$EXPECTED_SHA" ]]; then
  echo "error: checksum file ${CHECKSUM_FILE} is empty or invalid" >&2
  exit 1
fi

if [[ "$SHA_TOOL" == "sha256sum" ]]; then
  ACTUAL_SHA="$(sha256sum "${TMP_DIR}/${ARTIFACT}" | awk '{ print tolower($1) }')"
else
  ACTUAL_SHA="$(shasum -a 256 "${TMP_DIR}/${ARTIFACT}" | awk '{ print tolower($1) }')"
fi

if [[ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]]; then
  echo "error: SHA-256 verification failed for ${ARTIFACT}" >&2
  echo "  expected: ${EXPECTED_SHA}" >&2
  echo "  actual:   ${ACTUAL_SHA}" >&2
  exit 1
fi

tar -xzf "${TMP_DIR}/${ARTIFACT}" -C "${TMP_DIR}"
mkdir -p "$INSTALL_DIR"

if [[ "$OS" == "linux" ]]; then
  SRC_DIR="${TMP_DIR}/browsr-${VER}-${TARGET}"
  if [[ ! -d "$SRC_DIR" ]]; then
    echo "error: expected extracted directory not found: ${SRC_DIR}" >&2
    exit 1
  fi

  if [[ "$HEADLESS" -eq 1 ]]; then
    install -m 755 "${SRC_DIR}/axp-browser-headless" "${INSTALL_DIR}/axp-browser"
    install -m 755 "${SRC_DIR}/axp-browser-headless" "${INSTALL_DIR}/axp-browser-headless"
  else
    install -m 755 "${SRC_DIR}/axp-browser" "${INSTALL_DIR}/axp-browser"
    install -m 755 "${SRC_DIR}/axp-browser-headless" "${INSTALL_DIR}/axp-browser-headless"
  fi

  ln -sf axp-browser "${INSTALL_DIR}/browsr"

  if [[ -f "${SRC_DIR}/browsr.desktop" ]]; then
    DESKTOP_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/applications"
    mkdir -p "$DESKTOP_DIR"
    install -m 644 "${SRC_DIR}/browsr.desktop" "${DESKTOP_DIR}/browsr.desktop"
    if command -v update-desktop-database >/dev/null 2>&1; then
      update-desktop-database "$DESKTOP_DIR" >/dev/null 2>&1 || true
    fi
  fi
elif [[ "$OS" == "macos" ]]; then
  SRC_APP="${TMP_DIR}/Browsr.app"
  if [[ ! -d "$SRC_APP" ]]; then
    echo "error: expected app bundle not found: ${SRC_APP}" >&2
    exit 1
  fi

  if [[ -d "/Applications" && -w "/Applications" ]]; then
    APPS_DIR="/Applications"
  else
    APPS_DIR="${HOME}/Applications"
    mkdir -p "$APPS_DIR"
  fi

  rm -rf "${APPS_DIR}/Browsr.app"
  cp -R "$SRC_APP" "${APPS_DIR}/Browsr.app"

  if [[ "$HEADLESS" -eq 1 ]]; then
    ln -sf "${APPS_DIR}/Browsr.app/Contents/MacOS/axp-browser-headless" "${INSTALL_DIR}/axp-browser"
  else
    ln -sf "${APPS_DIR}/Browsr.app/Contents/MacOS/axp-browser" "${INSTALL_DIR}/axp-browser"
  fi
  ln -sf "${APPS_DIR}/Browsr.app/Contents/MacOS/axp-browser-headless" "${INSTALL_DIR}/axp-browser-headless"
  ln -sf axp-browser "${INSTALL_DIR}/browsr"
  echo "Installed Browsr.app to ${APPS_DIR}/Browsr.app"
fi

echo "Verifying installed binary:"
"${INSTALL_DIR}/axp-browser" --version

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*)
    ;;
  *)
    echo ""
    echo "Note: ${INSTALL_DIR} is not in your PATH."
    echo "Add it with:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac
