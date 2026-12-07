#!/bin/sh
# Build the Rust engine as a static library, generate its Swift bindings, and
# package both as MenoEngineFFI.xcframework for the Swift package to link.
#
#   scripts/build-engine.sh            macOS, the host architecture
#   scripts/build-engine.sh --apple    also iOS and the iOS simulator, for iPadOS
#
# --apple needs Xcode and the Rust targets:
#   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
out="$here/Frameworks/MenoEngineFFI.xcframework"
gen="$here/.build/engine-bindings"
lib=libmeno_ffi.a
apple=false
[ "${1:-}" = "--apple" ] && apple=true

cd "$root"
export MACOSX_DEPLOYMENT_TARGET=14.0
export IPHONEOS_DEPLOYMENT_TARGET=17.0

echo "Building the engine (release)…"
cargo build --locked --release -p meno-ffi

echo "Generating Swift bindings…"
rm -rf "$gen"
mkdir -p "$gen"
cargo run --locked --quiet --release -p meno-ffi --features bindgen --bin uniffi-bindgen-swift -- \
  "target/release/$lib" "$gen" --swift-sources --headers --modulemap --module-name MenoEngineFFI --modulemap-filename module.modulemap

mkdir -p "$here/Sources/MenoEngine"
cp "$gen/MenoEngine.swift" "$here/Sources/MenoEngine/MenoEngine.swift"

# Headers go in a folder of their own, so this module map cannot collide with
# another framework's.
headers="$gen/Headers/MenoEngineFFI"
mkdir -p "$headers"
cp "$gen/MenoEngineFFI.h" "$gen/module.modulemap" "$headers/"

rm -rf "$out"
if $apple; then
  for target in aarch64-apple-ios aarch64-apple-ios-sim; do
    echo "Building the engine for $target…"
    cargo build --locked --release -p meno-ffi --target "$target"
  done
  xcodebuild -create-xcframework \
    -library "target/release/$lib" -headers "$gen/Headers" \
    -library "target/aarch64-apple-ios/release/$lib" -headers "$gen/Headers" \
    -library "target/aarch64-apple-ios-sim/release/$lib" -headers "$gen/Headers" \
    -output "$out"
else
  # One slice, laid out the way xcodebuild -create-xcframework would, so this
  # works with the Command Line Tools alone.
  arch=$(uname -m)
  slice="$out/macos-$arch"
  mkdir -p "$slice"
  cp "target/release/$lib" "$slice/$lib"
  cp -R "$gen/Headers" "$slice/Headers"
  cat > "$out/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>AvailableLibraries</key>
  <array>
    <dict>
      <key>BinaryPath</key>
      <string>$lib</string>
      <key>HeadersPath</key>
      <string>Headers</string>
      <key>LibraryIdentifier</key>
      <string>macos-$arch</string>
      <key>LibraryPath</key>
      <string>$lib</string>
      <key>SupportedArchitectures</key>
      <array>
        <string>$arch</string>
      </array>
      <key>SupportedPlatform</key>
      <string>macos</string>
    </dict>
  </array>
  <key>CFBundlePackageType</key>
  <string>XFWK</string>
  <key>XCFrameworkFormatVersion</key>
  <string>1.0</string>
</dict>
</plist>
PLIST
fi

echo "Wrote $out"
echo "Wrote $here/Sources/MenoEngine/MenoEngine.swift"
