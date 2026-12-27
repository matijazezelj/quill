#!/bin/zsh
# Builds target/release/quill.app, with the block lists pinned in blocklists.lock
# inside it. With "install": copies it to ~/Applications,
# registers it with Launch Services and, once, carries over the WebKit logins of
# the unbundled binary.
set -euo pipefail
cd "${0:A:h}/.."

ID=dev.quill.browser
APP=target/release/quill.app
VERSION=$(scripts/version.sh)

scripts/build-libfido2.sh
if [[ ${1:-} == release ]]; then
  scripts/fetch-sparkle.sh
  # Cargo doesn't track changes to object files passed to the linker.
  obj=target/sparkle/updates-$(shasum -a 256 src/updates.m | cut -d' ' -f1).o
  clang -arch arm64 -mmacosx-version-min=15.0 -fobjc-arc -Wall -Werror -Ftarget/sparkle -c src/updates.m -o $obj
  cargo rustc --release --locked --target aarch64-apple-darwin -- \
    -L framework=target/sparkle -C link-arg=$obj -C link-arg=-framework -C link-arg=Sparkle \
    -C link-arg=-Wl,-rpath,@executable_path/../Frameworks
  BIN=target/aarch64-apple-darwin/release/quill
else
  cargo build --release --locked
  BIN=target/release/quill
fi
# The passkey helper is its own crate with its own lock file.
cargo build --release --locked --manifest-path passkey-helper/Cargo.toml \
  --bin quill-passkey --target aarch64-apple-darwin --target-dir target/passkey-helper
rm -rf $APP
mkdir -p $APP/Contents/MacOS $APP/Contents/Helpers $APP/Contents/Resources
cp $BIN $APP/Contents/MacOS/quill
cp target/passkey-helper/aarch64-apple-darwin/release/quill-passkey $APP/Contents/Helpers/

ICONSET=$(mktemp -d)/quill.iconset
mkdir -p $ICONSET
for s in 16 32 128 256 512; do
  sips -z $s $s raycast/assets/icon.png --out $ICONSET/icon_${s}x${s}.png >/dev/null
  sips -z $((s * 2)) $((s * 2)) raycast/assets/icon.png --out $ICONSET/icon_${s}x${s}@2x.png >/dev/null
done
iconutil -c icns $ICONSET -o $APP/Contents/Resources/quill.icns
scripts/fetch-blocklists.sh $APP/Contents/Resources/blocklists
python3 -I scripts/licenses.py $APP/Contents/Resources/licenses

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
  <key>LSMinimumSystemVersion</key><string>15.0</string>
  <key>NSBluetoothAlwaysUsageDescription</key><string>quill uses Bluetooth to check that your phone is nearby when you use a passkey on it.</string>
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
if [[ ${1:-} == release ]]; then
  mkdir -p $APP/Contents/Frameworks
  cp -R target/sparkle/Sparkle.framework $APP/Contents/Frameworks/
  cp target/sparkle/LICENSE $APP/Contents/Resources/Sparkle-LICENSE
  plist=$APP/Contents/Info.plist
  plutil -insert SUFeedURL -string https://github.com/matijazezelj/quill/releases/latest/download/appcast.xml $plist
  plutil -insert SUPublicEDKey -string 'XhmXsoSjfnXDUPrfItAbOcFuFl+W2vwSYmnI0HN4fsw=' $plist
  plutil -insert SUVerifyUpdateBeforeExtraction -bool YES $plist
  plutil -insert SURequireSignedFeed -bool YES $plist
  plutil -insert SURequireFeedBundleIdentifier -bool YES $plist
  plutil -insert SUSignedFeedFailureExpirationInterval -integer 0 $plist
  plutil -insert SUEnableAutomaticChecks -bool YES $plist
  plutil -insert SUAllowsAutomaticUpdates -bool NO $plist
fi
plutil -lint -s $APP/Contents/Info.plist
codesign --force --sign - $APP/Contents/Helpers/quill-passkey
codesign --force --sign - $APP
scripts/check-size.sh $APP/Contents/MacOS/quill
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
