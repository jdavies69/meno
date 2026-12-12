#!/bin/sh
# Build Meno.app from the Swift package. Works with the Command Line Tools
# alone; the result is ad-hoc signed, for running on this Mac.
#
#   scripts/bundle.sh            builds build/Meno.app
#   scripts/bundle.sh --engine   rebuilds the Rust engine first
#
# macOS ties a keychain item to the exact build that saved it unless the app
# is signed by an Apple developer team, so an ad-hoc build asks once for the
# saved API key after every rebuild. To sign with a team identity instead:
#
#   MENO_SIGN_IDENTITY="Apple Development: Your Name (TEAMID)" scripts/bundle.sh
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
app="$here/build/Meno.app"
cd "$here"

if [ "${MENO_CLOUDKIT:-0}" = 1 ]; then
  : "${MENO_SIGN_IDENTITY:?CloudKit needs a signing identity}"
  : "${MENO_PROFILE:?CloudKit needs a matching macOS provisioning profile}"
fi

if [ "${1:-}" = "--engine" ] || [ ! -L Frameworks/Current ]; then
  scripts/build-engine.sh
fi

# The checked build holds the generation lock through SwiftPM selection.
# Its last line names a generation-specific executable, safe across a later switch.
result=$(scripts/build-engine.sh --mac-release)
binary=$(printf '%s\n' "$result" | tail -n 1)
test -x "$binary"
version=$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/Meno"
cp "$root/assets/icon/Meno.icns" "$app/Contents/Resources/Meno.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>Meno</string>
  <key>CFBundleIconFile</key><string>Meno</string>
  <key>CFBundleIdentifier</key><string>app.meno.Meno</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Meno</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version:-0.1.0}</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.education</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
if [ "${MENO_CLOUDKIT:-0}" = 1 ]; then
  cp "$MENO_PROFILE" "$app/Contents/embedded.provisionprofile"
  codesign --force --sign "$MENO_SIGN_IDENTITY" --entitlements "$root/apps/ipad/Meno.entitlements" "$app"
else
  codesign --force --sign "${MENO_SIGN_IDENTITY:--}" "$app"
fi
echo "Built $app"
echo "Open it with: open \"$app\"        (add --args --demo for the offline sample)"
