#!/usr/bin/env bash
# Downloads the content-blocking lists pinned in blocklists.lock (EasyList & co.,
# converted to WebKit's JSON format by github.com/bnema/ublock-webkit-filters),
# checks each against the hash in the lock and installs them into DEST: by default
# quill's data folder, which takes precedence over the lists shipped in quill.app.
# bundle.sh uses it to put the lists into the app.
#
# Element-hiding rules that apply to every site are dropped: WebKit turns them into
# one big stylesheet in every tab's process, which cost about 50 MB per tab. Request
# blocking and per-site hiding rules are kept.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $OSTYPE == darwin* ]]; then
  DATA="$HOME/Library/Application Support/quill"
else
  DATA="${XDG_DATA_HOME:-$HOME/.local/share}/quill"
fi
DEST=${1:-"$DATA/blocklists"}
# macOS has shasum, a Linux system may only have sha256sum.
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi }
TAG=$(awk '$1 == "tag" {print $2}' blocklists.lock)
[[ $TAG =~ ^v[0-9.]+$ ]] || { echo "blocklists.lock: bad tag" >&2; exit 1; }
BASE=https://github.com/bnema/ublock-webkit-filters/releases/download/$TAG

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
LISTS=()
while read -r hash file; do
  [[ $file =~ ^[a-z0-9-]+\.json$ ]] || { echo "blocklists.lock: bad entry $file" >&2; exit 1; }
  name=${file%.json}
  LISTS+=("$name")
  curl -fsSL --proto '=https' -o "$TMP/$file" "$BASE/$file"
  if [[ $(sha256 "$TMP/$file" | cut -d' ' -f1) != "$hash" ]]; then
    echo "$file: doesn't match the hash in blocklists.lock" >&2
    exit 1
  fi
  python3 -I - "$TMP/$file" <<'PY'
import json, sys
path = sys.argv[1]
rules = json.load(open(path))
assert isinstance(rules, list)
scoped = ("if-domain", "unless-domain", "if-top-url", "unless-top-url")
def generic_hiding(r):
    t = r["trigger"]
    return r["action"]["type"] == "css-display-none" and t.get("url-filter") == ".*" and not any(k in t for k in scoped)
kept = [r for r in rules if not generic_hiding(r)]
json.dump(kept, open(path, "w"), separators=(",", ":"))
print(f"{path.rsplit('/', 1)[-1][:-5]}: {len(kept)} rules ({len(rules) - len(kept)} generic hiding rules dropped)")
PY
done < <(grep -E '^[0-9a-f]{64}  ' blocklists.lock)
(( ${#LISTS} )) || { echo "blocklists.lock: no lists" >&2; exit 1; }

mkdir -p "$DEST"
for name in "${LISTS[@]}"; do
  mv "$TMP/$name.json" "$DEST/$name.json"
done
echo "installed $TAG into $DEST"
