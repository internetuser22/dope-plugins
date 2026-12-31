#!/bin/sh
# Installs the Dope plugins for the current user. No root needed.
#   ./install.sh [--model /path/to/MDX23C-DrumSep-aufr33-jarredou.ckpt]
#   ./install.sh --uninstall
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}/dope
bin=$HOME/.local/bin
clap=$HOME/.clap
# The Python given at install time becomes the default for dope-split.
# A reinstall keeps the earlier choice.
earlier=$(sed -n 's/^exec "${DOPE_PYTHON:-\(.*\)}" .*/\1/p' "$bin/dope-split" 2>/dev/null || true)
python=${DOPE_PYTHON:-${earlier:-python3}}
menu=${XDG_DATA_HOME:-$HOME/.local/share}/applications/dope-split.desktop
icon=${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/dope-split.svg
model_name=MDX23C-DrumSep-aufr33-jarredou.ckpt

case "${1:-}" in
--uninstall)
    rm -f "$clap/Dope.clap" "$bin/dope-split" "$data/dope_split.py" \
        "$bin/dope-split-window" "$menu" "$icon"
    echo "Removed the Dope plugins. Your presets and models, if any, are still in $data"
    exit 0 ;;
--model)
    [ -f "${2:-}" ] || { echo "No such model file: ${2:-}" >&2; exit 1; }
    model=$(CDPATH= cd -- "$(dirname -- "$2")" && pwd)/$(basename -- "$2") ;;
"") model= ;;
*)  sed -n '2,4p' "$0"; exit 1 ;;
esac

mkdir -p "$clap" "$bin" "$data/models" "${menu%/*}" "${icon%/*}"
# Replace by rename: a host may have the old file mapped.
cp "$here/Dope.clap" "$clap/.Dope.clap.new"
mv -f "$clap/.Dope.clap.new" "$clap/Dope.clap"
cp "$here/drumsplit/dope_split.py" "$data/"
cat > "$bin/dope-split" <<EOF
#!/bin/sh
exec "\${DOPE_PYTHON:-$python}" "$data/dope_split.py" "\$@"
EOF
chmod +x "$bin/dope-split"
cp "$here/dope-split-window" "$bin/.dope-split-window.new"
mv -f "$bin/.dope-split-window.new" "$bin/dope-split-window"
cp "$here/dope-split.svg" "$icon"
cat > "$menu" <<EOF
[Desktop Entry]
Type=Application
Name=Dope Split
Comment=Split a drum stem into kick, snare, toms, hi-hat and cymbals
Exec="$bin/dope-split-window" %f
Icon=dope-split
StartupWMClass=dope-split
Categories=AudioVideo;Audio;
MimeType=audio/wav;audio/x-wav;audio/flac;audio/aiff;audio/mpeg;
EOF
[ -z "$model" ] || ln -sfn "$model" "$data/models/$model_name"

echo "Installed $clap/Dope.clap (rescan plugins in your DAW)"
echo "Installed $bin/dope-split"
echo "Installed Dope Split (in your app menu, or run dope-split-window)"
command -v ffmpeg >/dev/null || echo "Note: dope-split needs FFmpeg."
"$python" -c 'import torch, numpy' 2>/dev/null ||
    echo "Note: dope-split needs a Python with torch and numpy; run DOPE_PYTHON=/path/to/python ./install.sh"
[ -e "$data/models/$model_name" ] || echo "Note: dope-split needs $model_name in $data/models"
