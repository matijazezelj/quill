#!/usr/bin/env bash
# Linux: builds the release binary and installs it for this user: the binary
# in ~/.local/bin, a launcher entry (which also lets quill be picked as the
# default browser) and its icon under ~/.local/share, and the block lists
# pinned in blocklists.lock in quill's data folder.
set -euo pipefail
cd "$(dirname "$0")/.."

BIN="$HOME/.local/bin"
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}"

cargo build --release --locked
install -Dm755 target/release/quill "$BIN/quill"
install -Dm644 raycast/assets/icon.png "$SHARE/icons/hicolor/512x512/apps/quill.png"
mkdir -p "$SHARE/applications"
sed "s|^Exec=quill |Exec=$BIN/quill |" packaging/linux/quill.desktop > "$SHARE/applications/quill.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$SHARE/applications" || true
scripts/fetch-blocklists.sh
echo "installed $BIN/quill"
