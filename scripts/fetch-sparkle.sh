#!/bin/zsh
set -euo pipefail
cd "${0:A:h}/.."
mkdir -p target/sparkle
cd target/sparkle
curl -fsSL --proto '=https' -o archive https://github.com/sparkle-project/Sparkle/releases/download/2.11.0/Sparkle-2.11.0.tar.xz
echo '34940e60a4f8a0b1c3bcbb8a6ecc15a0708b55d0b667e9a3bfc732df354bb89e  archive' | shasum -a 256 -c -
tar xf archive Sparkle.framework bin LICENSE
