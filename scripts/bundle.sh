#!/bin/zsh
# Builds target/release/quill.app, with the block lists pinned in blocklists.lock
# inside it. With "install": copies it to ~/Applications,
# registers it with Launch Services and, once, carries over the WebKit logins of
# the unbundled binary.
set -euo pipefail
cd "${0:A:h}/.."

ID=dev.quill.browser
APP=target/release/quill.app
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

cargo build --release --locked
rm -rf $APP
mkdir -p $APP/Contents/MacOS $APP/Contents/Resources
cp target/release/quill $APP/Contents/MacOS/quill

ICONSET=$(mktemp -d)/quill.iconset
mkdir -p $ICONSET
for s in 16 32 128 256 512; do
  sips -z $s $s raycast/assets/icon.png --out $ICONSET/icon_${s}x${s}.png >/dev/null
  sips -z $((s * 2)) $((s * 2)) raycast/assets/icon.png --out $ICONSET/icon_${s}x${s}@2x.png >/dev/null
done
iconutil -c icns $ICONSET -o $APP/Contents/Resources/quill.icns
scripts/fetch-blocklists.sh $APP/Contents/Resources/blocklists

cat > $APP/Contents/Info.plist <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$ID</string>
  <key>CFBundleName</key><string>quill</string>
  <key>CFBundleExecutable</key><string>quill</string>
  <key>CFBundleIconFile</key><string>quill</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key><string>Web site URL</string>
      <key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array>
    </dict>
  </array>
</dict>
</plist>
PLIST
plutil -lint -s $APP/Contents/Info.plist
codesign --force --sign - $APP
echo "built $APP"

[[ ${1:-} == install ]] || exit 0

if pgrep -xq quill; then
  echo "quit quill first" >&2
  exit 1
fi
OLD=~/Library/WebKit/quill
NEW=~/Library/WebKit/$ID
if [[ -d $OLD/WebsiteDataStore && ! -e $NEW ]]; then
  mkdir -p $NEW
  cp -Rp $OLD/WebsiteDataStore $NEW/
  echo "copied logins from $OLD to $NEW"
fi
mkdir -p ~/Applications
rm -rf ~/Applications/quill.app
cp -R $APP ~/Applications/
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f ~/Applications/quill.app
echo "installed ~/Applications/quill.app"
