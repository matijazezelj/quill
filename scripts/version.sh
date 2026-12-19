#!/bin/sh
# Cargo uses build metadata for the fourth component of a hotfix.
set -eu
cd "$(dirname "$0")/.."
sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1 | tr '+' '.'
