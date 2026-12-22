#!/bin/sh
set -eu
bytes=$(wc -c < "$1" | tr -d ' ')
echo "$1 is $bytes bytes (must be under 8000000)"
test "$bytes" -lt 8000000
