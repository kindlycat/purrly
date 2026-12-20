#!/bin/sh
# Builds Purrly.app (a macOS application bundle with the app icon) from the
# release binary: cargo build --release, then run scripts/make-app.sh.
set -e
cd "$(dirname "$0")/.."

APP="${1:-target/Purrly.app}"
BIN="target/release/purrly"
if [ ! -x "$BIN" ]; then
    echo "missing $BIN — run 'cargo build --release' first" >&2
    exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/purrly"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Purrly</string>
  <key>CFBundleDisplayName</key><string>Purrly</string>
  <key>CFBundleIdentifier</key><string>com.purrly.app</string>
  <key>CFBundleExecutable</key><string>purrly</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>0.1.0</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST

echo "built $APP"
