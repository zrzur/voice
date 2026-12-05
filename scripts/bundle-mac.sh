#!/bin/zsh
# Wrap the release build in a macOS .app (for local runs; the installers
# come from cargo-packager). Ad-hoc signed so macOS remembers permissions.
set -e
cd "${0:A:h}/.."
app="target/Zrzur Voice.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/zrzur-voice "$app/Contents/MacOS/zrzur-voice"
cp assets/icon.icns "$app/Contents/Resources/icon.icns"
version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Zrzur Voice</string>
  <key>CFBundleDisplayName</key><string>Zrzur Voice</string>
  <key>CFBundleIdentifier</key><string>com.zrzur.voice</string>
  <key>CFBundleExecutable</key><string>zrzur-voice</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Zrzur Voice uses the microphone so your friends can hear you in voice rooms and calls.</string>
</dict></plist>
PLIST
codesign --force --deep -s - "$app" >/dev/null 2>&1
echo "$app"
