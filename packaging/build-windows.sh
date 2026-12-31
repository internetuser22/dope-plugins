#!/bin/sh
# Builds dist/dope-<version>-windows-x86_64.zip on Linux, with MinGW
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name=dope-$version-windows-x86_64
target=x86_64-pc-windows-gnu
# Keep the paths of the computer it is built on out of the files.
export RUSTFLAGS="--remap-path-prefix=$PWD=dope --remap-path-prefix=$HOME=~"
cargo build --release --locked --lib --target $target
dll=target/$target/release/dope.dll
# Nothing but what comes with Windows 10; a MinGW library here would be missing elsewhere.
extra=$(x86_64-w64-mingw32-objdump -p "$dll" | sed -n 's/.*DLL Name: //p' |
    grep -viE '^(api-ms-win-.*|kernel32|user32|gdi32|ntdll|bcryptprimitives|userenv|ws2_32)\.dll$' || true)
[ -z "$extra" ] || { echo "$dll needs $extra" >&2; exit 1; }
rm -rf "dist/$name" "dist/$name.zip"
mkdir -p "dist/$name"
cp "$dll" "dist/$name/Dope.clap"
cp packaging/install.cmd "dist/$name/"
cp -r docs "dist/$name/"
for f in README.md THIRD-PARTY.txt; do sed 's/$/\r/' "$f" >"dist/$name/$f"; done
sed 's/$/\r/' LICENSE >"dist/$name/LICENSE.txt"
(cd dist && zip -qrX "$name.zip" "$name")
echo "dist/$name.zip"
