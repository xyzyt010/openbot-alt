#!/usr/bin/env bash
# Download, verify and install a published OpenBot Alt release (Linux x86_64)
# into the current user's ~/.local tree (no root required).
#
#   scripts/install-release.sh [version]       # default: latest GitHub release
#
# Installs openbotd + openbot-gui into ~/.local/bin, the Bloub app icon into
# ~/.local/share/icons/hicolor, and ~/.local/share/applications/openbot-alt.desktop.
set -euo pipefail
REPO="xyzyt010/openbot-alt"
VERSION="${1:-${OPENBOT_VERSION:-}}"
if [ -z "$VERSION" ]; then
  VERSION="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["tag_name"].lstrip("v"))')"
fi
VERSION="${VERSION#v}"
BASE="https://github.com/$REPO/releases/download/v${VERSION}"
ARCH="x86_64"
BIN_DIR="${OPENBOT_BIN_DIR:-$HOME/.local/bin}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_HOME/applications"
ICON_ROOT="$DATA_HOME/icons/hicolor"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Downloading OpenBot Alt v${VERSION} (${ARCH})…"
DAEMON_ASSET="openbotd-${VERSION}-linux-${ARCH}"
GUI_ASSET="openbot-gui-${VERSION}-linux-${ARCH}"
curl -fsSL -o "$TMP/$DAEMON_ASSET" "$BASE/$DAEMON_ASSET"
curl -fsSL -o "$TMP/$GUI_ASSET" "$BASE/$GUI_ASSET"
curl -fsSL -o "$TMP/SHA256SUMS" "$BASE/SHA256SUMS"
( cd "$TMP" && grep -E "(openbotd|openbot-gui)-${VERSION}-linux-${ARCH}$" SHA256SUMS | sha256sum -c - )

install -d "$BIN_DIR" "$APP_DIR" \
  "$ICON_ROOT/64x64/apps" "$ICON_ROOT/256x256/apps" "$ICON_ROOT/512x512/apps"
install -m755 "$TMP/$DAEMON_ASSET" "$BIN_DIR/openbotd"
install -m755 "$TMP/$GUI_ASSET" "$BIN_DIR/openbot-gui"

ICON256="$REPO_ROOT/crates/ob-gui/assets/icon-256.png"
ICON512="$REPO_ROOT/crates/ob-gui/assets/icon-512.png"
if [ -f "$ICON256" ]; then
  install -m644 "$ICON256" "$ICON_ROOT/256x256/apps/openbot-alt.png"
else
  curl -fsSL -o "$ICON_ROOT/256x256/apps/openbot-alt.png" \
    "https://raw.githubusercontent.com/$REPO/v${VERSION}/crates/ob-gui/assets/icon-256.png"
fi
if [ -f "$ICON512" ]; then
  install -m644 "$ICON512" "$ICON_ROOT/512x512/apps/openbot-alt.png"
fi
if command -v convert >/dev/null 2>&1; then
  convert "$ICON_ROOT/256x256/apps/openbot-alt.png" -resize 64x64 "$ICON_ROOT/64x64/apps/openbot-alt.png" 2>/dev/null || true
fi

cat > "$APP_DIR/openbot-alt.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=OpenBot Alt
GenericName=AI Agent Workspace
Comment=Local-first persistent AI teammates with T3-style model routing and OpenTunnel pairing
Exec=${BIN_DIR}/openbot-gui %U
Icon=openbot-alt
Terminal=false
Categories=Development;Network;Utility;
Keywords=ai;agent;opencode;codex;claude;t3;openbot;pairing;
StartupNotify=true
StartupWMClass=openbot-gui
DESKTOP
chmod 644 "$APP_DIR/openbot-alt.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q "$ICON_ROOT" >/dev/null 2>&1 || true

echo "Installed OpenBot Alt v${VERSION}:"
echo "  daemon:  $BIN_DIR/openbotd"
echo "  desktop: $BIN_DIR/openbot-gui"
echo "  menu:    $APP_DIR/openbot-alt.desktop"
echo "  icon:    $ICON_ROOT/256x256/apps/openbot-alt.png"
