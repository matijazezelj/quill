#!/bin/zsh
# Downloads the content-blocking lists (EasyList & co., already converted to WebKit's
# JSON format by github.com/bnema/ublock-webkit-filters), checks them against the
# release's checksums and installs them for quill. quill compiles changed lists at
# its next start.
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
  rules=$(python3 -I -c 'import json, sys; d = json.load(open(sys.argv[1])); assert isinstance(d, list); print(len(d))' $TMP/$name.json)
  echo "$name: $rules rules"
done

mkdir -p $DEST
for name in $LISTS; do
  mv $TMP/$name.json $DEST/$name.json
done
echo "installed into $DEST; restart quill to apply"
