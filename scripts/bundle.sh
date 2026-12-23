#!/bin/sh
# Builds target/release/Ringmaster.app (release binary + icon + Info.plist).
# Usage: scripts/bundle.sh
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=target/release/Ringmaster.app

cargo build --release

# Icon: render the PNG if missing, then build an .icns from it.
[ -f assets/icon.png ] || swift scripts/make_icon.swift assets/icon.png 1024
ICONSET=target/Ringmaster.iconset
rm -rf "$ICONSET"
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z $size $size assets/icon.png --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double assets/icon.png --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Ringmaster.icns"
cp target/release/ring "$APP/Contents/MacOS/ring"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Ringmaster</string>
  <key>CFBundleDisplayName</key><string>Ringmaster</string>
  <key>CFBundleIdentifier</key><string>dev.ringmaster.terminal</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleExecutable</key><string>ring</string>
  <key>CFBundleIconFile</key><string>Ringmaster</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Dictation turns what you say into text on this Mac. Nothing is recorded or sent.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>Dictation turns what you say into text on this Mac. Nothing is recorded or sent.</string>
  <!-- Browser panes load pages over http too (a server on this network). -->
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsArbitraryLoadsInWebContent</key><true/>
    <key>NSAllowsLocalNetworking</key><true/>
  </dict>
</dict>
</plist>
PLIST

# Ad-hoc sign the whole bundle so its signature carries the bundle id:
# macOS refuses notifications to an app signed only by the linker.
# Without the hardened runtime (--options runtime) the microphone needs no
# entitlement; with it, dictation also needs com.apple.security.device.audio-input.
codesign --force --sign - "$APP"

echo "Built $APP"
# Never cp over an installed copy: overwriting the signed binary in place
# keeps the kernel's cached signature for that file, and the next launch
# dies in dyld with "Code Signature Invalid" (Invalid Page).
echo "Install: rm -rf /Applications/Ringmaster.app && ditto $APP /Applications/Ringmaster.app"
