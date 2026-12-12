#!/bin/zsh
# Pins the block lists to another release of github.com/bnema/ublock-webkit-filters:
# downloads its lists, checks them against that release's checksums, prints how many
# rules each list gains and loses against the current pin, and rewrites
# blocklists.lock. Review the counts, then commit the lock.
set -euo pipefail
cd "${0:A:h}/.."

NEW=${1:?usage: bump-blocklists.sh <tag, e.g. v2026.12.12>}
[[ $NEW =~ '^v[0-9.]+$' ]] || { echo "bad tag $NEW" >&2; exit 1; }
LISTS=(easylist easyprivacy peter-lowe ublock-filters ublock-badware)
OLD=$(awk '$1 == "tag" {print $2}' blocklists.lock 2>/dev/null || true)
REPO=https://github.com/bnema/ublock-webkit-filters/releases/download

TMP=$(mktemp -d)
trap 'rm -rf $TMP' EXIT
fetch() { # tag dir
  mkdir -p $TMP/$2
  curl -fsSL --proto '=https' -o $TMP/$2/checksums.txt $REPO/$1/checksums.txt
  for name in $LISTS; do
    curl -fsSL --proto '=https' -o $TMP/$2/$name.json $REPO/$1/$name.json
    expected=$(awk -v f=$name.json '$2 == f {print $1}' $TMP/$2/checksums.txt)
    if [[ -z $expected || $expected != $(shasum -a 256 $TMP/$2/$name.json | cut -d' ' -f1) ]]; then
      echo "$1 $name.json: checksum mismatch" >&2
      exit 1
    fi
  done
}
fetch $NEW new
[[ -n $OLD ]] && fetch $OLD old

python3 -I - $TMP ${OLD:-none} $NEW $LISTS <<'PY'
import json, os, sys
from collections import Counter
tmp, old, new, names = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4:]
def rules(d, n):
    p = os.path.join(tmp, d, n + ".json")
    if not os.path.exists(p):
        return Counter()
    return Counter(json.dumps(r, sort_keys=True) for r in json.load(open(p)))
print(f"{old} -> {new}")
for n in names:
    a, b = rules("old", n), rules("new", n)
    print(f"  {n}: {sum(a.values())} -> {sum(b.values())} rules (+{sum((b - a).values())} -{sum((a - b).values())})")
PY

{
  echo "# Block lists pinned to one release of github.com/bnema/ublock-webkit-filters."
  echo "# scripts/fetch-blocklists.sh checks downloads against these hashes;"
  echo "# scripts/bump-blocklists.sh <tag> changes them."
  echo "tag $NEW"
  for name in $LISTS; do
    echo "$(shasum -a 256 $TMP/new/$name.json | cut -d' ' -f1)  $name.json"
  done
} > blocklists.lock
echo "wrote blocklists.lock; review the counts above, then commit it"
