#!/bin/zsh
# Linux: builds the release binary and installs it for this user: the binary
# in ~/.local/bin, a launcher entry (which also lets quill be picked as the
# default browser) and its icon under ~/.local/share, and the block lists
# pinned in blocklists.lock in quill's data folder.
set -euo pipefail
cd "${0:A:h}/.."

BIN="$HOME/.local/bin"
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}"

cargo build --release --locked
install -Dm755 target/release/quill "$BIN/quill"
install -Dm644 raycast/assets/icon.png "$SHARE/icons/hicolor/512x512/apps/quill.png"
mkdir -p "$SHARE/applications"
# Named after the window's app id, so the desktop matches windows to it.
cat > "$SHARE/applications/quill.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=quill
GenericName=Web Browser
Comment=Minimal keyboard-driven browser
Exec=$BIN/quill %u
Icon=quill
Terminal=false
Categories=Network;WebBrowser;
MimeType=x-scheme-handler/http;x-scheme-handler/https;
StartupWMClass=quill
DESKTOP
(( $+commands[update-desktop-database] )) && update-desktop-database -q "$SHARE/applications" || true
scripts/fetch-blocklists.sh
echo "installed $BIN/quill"
