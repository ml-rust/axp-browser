#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: install-desktop-entry.sh [--uninstall]

Install or remove the Browsr Linux desktop entry in:
  ${XDG_DATA_HOME:-$HOME/.local/share}/applications/browsr.desktop
EOF
}

MODE="install"
case "${1:-}" in
  "")
    ;;
  --uninstall)
    MODE="uninstall"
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

if [ "$#" -gt 1 ]; then
  echo "error: expected at most one argument" >&2
  usage >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
SOURCE_DESKTOP="$REPO_ROOT/packaging/linux/browsr.desktop"

if [ -n "${XDG_DATA_HOME:-}" ] && [[ "${XDG_DATA_HOME}" == /* ]]; then
  DATA_HOME="$XDG_DATA_HOME"
else
  DATA_HOME="$HOME/.local/share"
fi
APPS_DIR="$DATA_HOME/applications"
TARGET_DESKTOP="$APPS_DIR/browsr.desktop"

refresh_desktop_db() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR"
    echo "Updated desktop database in $APPS_DIR"
  else
    echo "Skipped desktop database refresh (update-desktop-database not installed)"
  fi
}

if [ "$MODE" = "uninstall" ]; then
  if [ -e "$TARGET_DESKTOP" ] || [ -L "$TARGET_DESKTOP" ]; then
    rm -f "$TARGET_DESKTOP"
    echo "Removed $TARGET_DESKTOP"
  else
    echo "No desktop entry found at $TARGET_DESKTOP"
  fi
  refresh_desktop_db
  exit 0
fi

if [ ! -f "$SOURCE_DESKTOP" ]; then
  echo "error: desktop entry source not found: $SOURCE_DESKTOP" >&2
  exit 1
fi

if [ -L "$TARGET_DESKTOP" ]; then
  echo "error: refusing to overwrite symlink at $TARGET_DESKTOP" >&2
  exit 1
fi

mkdir -p "$APPS_DIR"
install -m 0644 "$SOURCE_DESKTOP" "$TARGET_DESKTOP"
echo "Installed $TARGET_DESKTOP"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$TARGET_DESKTOP"
  echo "Validated desktop entry syntax"
fi

refresh_desktop_db
echo "Verification: $(test -f "$TARGET_DESKTOP" && echo "OK ($TARGET_DESKTOP)" || echo "MISSING")"
