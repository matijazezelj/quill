#!/usr/bin/env bash
# Run on x86-64 Ubuntu 24.04. Each format uses the host's GTK and WebKitGTK.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(scripts/version.sh)
out=$PWD/target/linux
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/AppDir
mkdir -p "$out"

cargo build --release --locked
install -Dm755 target/release/quill "$app/usr/bin/quill"
strip "$app/usr/bin/quill"
scripts/check-size.sh "$app/usr/bin/quill"
# The passkey helper is its own crate with its own lock file.
cargo build --release --locked --manifest-path passkey-helper/Cargo.toml --target-dir target/passkey-helper
install -Dm755 target/passkey-helper/release/quill-passkey "$app/usr/lib/quill/quill-passkey"
install -Dm644 packaging/linux/quill.desktop "$app/usr/share/applications/quill.desktop"
install -Dm644 raycast/assets/icon.png "$app/usr/share/icons/hicolor/512x512/apps/quill.png"
scripts/fetch-blocklists.sh "$app/usr/share/quill/blocklists"
python3 -I scripts/licenses.py "$app/usr/share/licenses/quill"
desktop-file-validate "$app/usr/share/applications/quill.desktop"

rpmbuild -bb --define "_topdir $work/rpm" --define "staging $app" \
  --define "quill_version $version" packaging/linux/quill.spec
cp "$work"/rpm/RPMS/x86_64/quill-*.rpm "$out/"

deb="$out/quill_${version}-1_amd64.deb"
mkdir "$app/DEBIAN"
cat > "$app/DEBIAN/control" <<CONTROL
Package: quill
Version: $version-1
Architecture: amd64
Maintainer: Matija Zezelj <matijazezelj@users.noreply.github.com>
Homepage: https://github.com/matijazezelj/quill
Depends: libc6 (>= 2.34), libgcc-s1, libgtk-3-0t64 | libgtk-3-0, libwebkit2gtk-4.1-0 (>= 2.40), gstreamer1.0-plugins-good, libfido2-1, libdbus-1-3
Description: Keyboard-driven WebKit browser
CONTROL
dpkg-deb --root-owner-group -Zzstd --build "$app" "$deb"
mv "$app/DEBIAN" "$work/"
sed -e "s/@VERSION@/$version/" -e "s/@SHA256@/$(sha256sum "$deb" | cut -d' ' -f1)/" \
  packaging/linux/PKGBUILD.in > "$out/PKGBUILD"

# A type 2 AppImage is a runtime followed by the SquashFS filesystem.
image="$out/quill-$version-x86_64.AppImage"
curl -fsSL --proto '=https' -o "$work/runtime" \
  https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
echo "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  $work/runtime" | sha256sum -c -
ln -s usr/bin/quill "$app/AppRun"
ln -s usr/share/applications/quill.desktop "$app/quill.desktop"
ln -s usr/share/icons/hicolor/512x512/apps/quill.png "$app/quill.png"
ln -s quill.png "$app/.DirIcon"
mksquashfs "$app" "$work/image" -noappend -all-root -comp gzip -no-progress
cat "$work/runtime" "$work/image" > "$image"
chmod +x "$image"
