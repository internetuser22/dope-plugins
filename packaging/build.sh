#!/bin/sh
# Builds dist/dope-<version>-linux-x86_64.tar.gz
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name=dope-$version-linux-x86_64
# Keep the paths of the computer it is built on out of the files.
export RUSTFLAGS="--remap-path-prefix=$PWD=dope --remap-path-prefix=$HOME=~"
cargo build --release --locked --workspace
for f in libdope.so dope-split-window; do
    # Weak symbols are optional; every other one has to exist in Ubuntu 22.04's glibc.
    needs=$(objdump -T "target/release/$f" | grep -v ' w ' | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
    [ "$(printf '%s\nGLIBC_2.35\n' "$needs" | sort -V | tail -1)" = GLIBC_2.35 ] ||
        { echo "$f needs $needs; f32::log10 is a usual cause" >&2; exit 1; }
done
rm -rf "dist/$name"
mkdir -p "dist/$name/drumsplit"
cp -r docs "dist/$name/"
cp target/release/libdope.so "dist/$name/Dope.clap"
cp target/release/dope-split-window packaging/dope-split.svg "dist/$name/"
cp drumsplit/dope_split.py "dist/$name/drumsplit/"
cp README.md LICENSE THIRD-PARTY.txt packaging/install.sh "dist/$name/"
chmod +x "dist/$name/install.sh"
tar -C dist --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"
echo "dist/$name.tar.gz"
