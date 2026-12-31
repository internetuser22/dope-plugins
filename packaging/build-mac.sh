#!/bin/sh
# Builds dist/dope-<version>-macos-universal.zip on Linux, with LLVM's linker: Apple Silicon and Intel in one
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name=dope-$version-macos-universal
export SDKROOT="$PWD/packaging/mac-stubs"
# The linker strips and signs (ad hoc, which Apple Silicon insists on); stripping later would break the signature.
export CARGO_PROFILE_RELEASE_STRIP=none
export RUSTFLAGS="-Clinker=ld64.lld -Clinker-flavor=ld64.lld -Clink-arg=-S -Clink-arg=-x -Clink-arg=-adhoc_codesign -Clink-arg=-install_name -Clink-arg=@rpath/Dope --remap-path-prefix=$PWD=dope --remap-path-prefix=$HOME=~"
for t in aarch64 x86_64; do
    cargo build --release --locked --lib --target $t-apple-darwin
done
rm -rf "dist/$name" "dist/$name.zip"
bundle=dist/$name/Dope.clap/Contents
mkdir -p "$bundle/MacOS"
llvm-lipo -create -output "$bundle/MacOS/Dope" \
    target/aarch64-apple-darwin/release/libdope.dylib target/x86_64-apple-darwin/release/libdope.dylib
chmod +x "$bundle/MacOS/Dope"
# Nothing but what comes with macOS
extra=$(llvm-otool -L "$bundle/MacOS/Dope" | sed -n 's/^[[:space:]]\(.*\) (compat.*/\1/p' |
    grep -vE '^(/usr/lib/lib(System\.B|objc\.A)\.dylib|/System/Library/Frameworks/.*|@rpath/Dope)$' || true)
[ -z "$extra" ] || { echo "The plugin needs $extra" >&2; exit 1; }
cat >"$bundle/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>Dope</string>
    <key>CFBundleIdentifier</key><string>dope.plugins</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Dope</string>
    <key>CFBundlePackageType</key><string>BNDL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
printf 'BNDL????' >"$bundle/PkgInfo"
cp packaging/install-mac.sh "dist/$name/install.sh"
chmod +x "dist/$name/install.sh"
cp -r docs "dist/$name/"
cp README.md THIRD-PARTY.txt "dist/$name/"
cp LICENSE "dist/$name/LICENSE.txt"
(cd dist && zip -qrX "$name.zip" "$name")
echo "dist/$name.zip"
