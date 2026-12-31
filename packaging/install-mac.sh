#!/bin/sh
# Installs the Dope plugins for the current user on a Mac. No administrator needed.
#   sh install.sh [--uninstall]
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
to=$HOME/Library/Audio/Plug-Ins/CLAP
case "${1:-}" in
--uninstall)
    rm -rf "$to/Dope.clap"
    echo "Removed the Dope plugins. Your presets are still in $HOME/Library/Application Support/Dope"
    exit 0 ;;
"") ;;
*)  sed -n '2,3p' "$0"; exit 1 ;;
esac
[ -f "$here/Dope.clap/Contents/MacOS/Dope" ] || { echo "Dope.clap is not next to this file." >&2; exit 1; }
mkdir -p "$to"
rm -rf "$to/.Dope.clap.new"
cp -R "$here/Dope.clap" "$to/.Dope.clap.new"
# The plugins are not signed with an Apple account, so macOS refuses the downloaded copy while it is marked as
# such. This takes the mark off this one plugin and changes no setting of the Mac.
xattr -dr com.apple.quarantine "$to/.Dope.clap.new" 2>/dev/null || true
# The file inside is signed already, as Apple Silicon insists; only a Mac can seal the folder around it as well.
# The plugins load without that, so carry on if it fails.
codesign --force --sign - "$to/.Dope.clap.new" 2>/dev/null || echo "Note: could not sign the plugins again; carrying on."
rm -rf "$to/Dope.clap"
mv "$to/.Dope.clap.new" "$to/Dope.clap"
echo "Installed $to/Dope.clap (rescan plugins in your DAW)"
