#!/bin/zsh
# Downloads the content-blocking lists (EasyList & co., already converted to WebKit's
# JSON format by github.com/bnema/ublock-webkit-filters), checks them against the
# release's checksums and installs them for quill. quill compiles changed lists at
# its next start.
#
# Element-hiding rules that apply to every site are dropped: WebKit turns them into
# one big stylesheet in every tab's process, which cost about 50 MB per tab. Request
# blocking and per-site hiding rules are kept.
set -euo pipefail

LISTS=(easylist easyprivacy peter-lowe ublock-filters ublock-badware)
BASE=https://github.com/bnema/ublock-webkit-filters/releases/latest/download
DEST="$HOME/Library/Application Support/quill/blocklists"

TMP=$(mktemp -d)
trap 'rm -rf $TMP' EXIT
curl -fsSL --proto '=https' -o $TMP/checksums.txt $BASE/checksums.txt
for name in $LISTS; do
  curl -fsSL --proto '=https' -o $TMP/$name.json $BASE/$name.json
  expected=$(awk -v f=$name.json '$2 == f {print $1}' $TMP/checksums.txt)
  actual=$(shasum -a 256 $TMP/$name.json | cut -d' ' -f1)
  if [[ -z $expected || $expected != $actual ]]; then
    echo "$name.json: checksum mismatch" >&2
    exit 1
  fi
  python3 -I - $TMP/$name.json <<'PY'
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
done

mkdir -p $DEST
for name in $LISTS; do
  mv $TMP/$name.json $DEST/$name.json
done
echo "installed into $DEST; restart quill to apply"
