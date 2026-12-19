#!/usr/bin/env bash
# Build + install OpenBot Alt from this checkout into ~/.local (no root).
# For downloading a published release instead, use scripts/install-release.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release -p ob-server -p ob-gui
mkdir -p ~/.local/bin ~/.local/share/applications \
  ~/.local/share/icons/hicolor/64x64/apps \
  ~/.local/share/icons/hicolor/256x256/apps \
  ~/.local/share/icons/hicolor/512x512/apps
install -m755 target/release/openbotd ~/.local/bin/openbotd
install -m755 target/release/openbot-gui ~/.local/bin/openbot-gui
install -m644 crates/ob-gui/assets/icon-256.png ~/.local/share/icons/hicolor/256x256/apps/openbot-alt.png
[ -f crates/ob-gui/assets/icon-512.png ] && install -m644 crates/ob-gui/assets/icon-512.png ~/.local/share/icons/hicolor/512x512/apps/openbot-alt.png
[ -f crates/ob-gui/assets/icon-64.png ] && install -m644 crates/ob-gui/assets/icon-64.png ~/.local/share/icons/hicolor/64x64/apps/openbot-alt.png
cat > ~/.local/share/applications/openbot-alt.desktop <<DESKTOP
[Desktop Entry]
Type=Application
Name=OpenBot Alt
GenericName=AI Agent Workspace
Comment=Local-first persistent AI teammates with T3-style model routing and OpenTunnel pairing
Exec=${HOME}/.local/bin/openbot-gui %U
Icon=openbot-alt
Terminal=false
Categories=Development;Network;Utility;
Keywords=ai;agent;opencode;codex;claude;t3;openbot;pairing;
StartupNotify=true
StartupWMClass=openbot-gui
DESKTOP
chmod 644 ~/.local/share/applications/openbot-alt.desktop
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q "$HOME/.local/share/icons/hicolor" >/dev/null 2>&1 || true
echo "Installed: ~/.local/bin/openbotd, ~/.local/bin/openbot-gui, menu entry openbot-alt.desktop"
sleep 0.1
