#!/usr/bin/env bash
# macOS only: builds libfido2, for USB security keys, with the libcbor and LibreSSL's
# libcrypto it needs, into target/libfido2. build.rs links them into quill, so nothing has to be installed.
# Yubico's own Windows builds use LibreSSL too; OpenSSL's libcrypto adds 4 MB.
# Does nothing when that was done already. Needs cmake and pkg-config.
set -euo pipefail
cd "$(dirname "$0")/.."
script=$PWD/scripts/$(basename "$0")
out=$PWD/target/libfido2
stamp=$(shasum -a 256 "$script" | cut -d' ' -f1)
[[ "$(cat "$out/stamp" 2>/dev/null)" == "$stamp" ]] && exit 0

export MACOSX_DEPLOYMENT_TARGET=15.0
# Keeps the path of this folder out of the messages built into quill.
export CFLAGS="-ffile-prefix-map=$out/src/="
rm -rf "$out"
mkdir -p "$out"/{src,build,licenses,lib/pkgconfig}
fetch() { # name, SHA-256, URL
  curl -fsSL --proto '=https' -o "$out/src/$1.tar.gz" "$3"
  echo "$2  $out/src/$1.tar.gz" | shasum -a 256 -c -
  mkdir "$out/src/$1"
  tar xzf "$out/src/$1.tar.gz" -C "$out/src/$1" --strip-components 1
}
fetch libcbor e11834e757f856d28a4a576611cf6fc3c8cdbcc8be0398900bebe700dbf17008 \
  https://github.com/PJK/libcbor/archive/refs/tags/v0.15.2.tar.gz
fetch libressl 290cdf1b53c086255dc302f118b98602a444e9ae6d11e9bfdd8c9b1b60aa3a22 \
  https://ftp.openbsd.org/pub/OpenBSD/LibreSSL/libressl-4.4.1.tar.gz
fetch libfido2 ace062d14a482ff9325410ff63d06c8b5fe87e79ebc18dda07add2bc0188c77f \
  https://github.com/Yubico/libfido2/archive/refs/tags/1.17.0.tar.gz

jobs=$(sysctl -n hw.ncpu)
log=$out/build.log
quietly() { "$@" >> "$log" 2>&1 || { tail -40 "$log" >&2; exit 1; }; }

# zlib is macOS's own.
printf 'Name: zlib\nDescription: zlib\nVersion: 1.2.12\nLibs: -lz\n' > "$out/lib/pkgconfig/zlib.pc"

cd "$out"
common=(-DCMAKE_BUILD_TYPE=Release -DCMAKE_OSX_ARCHITECTURES=arm64 -DBUILD_SHARED_LIBS=OFF
  "-DCMAKE_INSTALL_PREFIX=$out" -DCMAKE_INSTALL_LIBDIR=lib)
quietly cmake -S src/libcbor -B build/libcbor "${common[@]}" -DWITH_EXAMPLES=OFF \
  -DWITH_TESTS=OFF -DCMAKE_INTERPROCEDURAL_OPTIMIZATION_RELEASE=OFF
quietly cmake --build build/libcbor -j "$jobs"
quietly cmake --install build/libcbor
quietly cmake -S src/libressl -B build/libressl "${common[@]}" -DLIBRESSL_APPS=OFF \
  -DLIBRESSL_TESTS=OFF -DOPENSSLDIR=/var/empty
quietly cmake --build build/libressl -j "$jobs" --target crypto
cp build/libressl/crypto/libcrypto.a lib/
cp -R src/libressl/include/openssl include/
printf 'Name: libcrypto\nDescription: LibreSSL\nVersion: 4.4.1\nLibs: -L%s/lib -lcrypto\nCflags: -I%s/include\n' \
  "$out" "$out" > lib/pkgconfig/libcrypto.pc
export PKG_CONFIG_PATH= PKG_CONFIG_LIBDIR=$out/lib/pkgconfig
quietly cmake -S src/libfido2 -B build/libfido2 "${common[@]}" -DBUILD_EXAMPLES=OFF \
  -DBUILD_MANPAGES=OFF -DBUILD_TESTS=OFF -DBUILD_TOOLS=OFF
quietly cmake --build build/libfido2 -j "$jobs"
quietly cmake --install build/libfido2

cp src/libfido2/LICENSE licenses/libfido2
cp src/libcbor/LICENSE.md licenses/libcbor
cp src/libressl/COPYING licenses/LibreSSL
rm -rf src build
echo "$stamp" > stamp
ls -l lib/*.a
