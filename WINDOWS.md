# Windows build

`packaging/build-windows.sh` makes `dist/dope-<version>-windows-x86_64.zip` on Linux, with the Rust target
`x86_64-pc-windows-gnu` and MinGW.

## Where it stands

| Part | State |
| --- | --- |
| All ten plugins, their windows and presets | Done |
| Tests | All pass under Wine, as does `minihost`; REAPER 6.83 for Windows plays all ten under Wine |
| Real Windows | One short try on one PC, mostly Dope Chain and without an audio interface; seemed okay |
| Installer | `install.cmd`, for the current user; nothing is signed |
| Dope Split window | Not ported |
| `dope-split` command | Python itself is portable; needs a launcher and paths for Windows |

## How it is put together

- `src/gui/canvas.rs` draws everything on every system, with tiny-skia and a built-in Roboto.
- `src/gui/mod.rs` holds what all windows share; `x11.rs`, `win32.rs` and `mac.rs` are only the system's side.
- The Windows window has its own timer, as many hosts there offer none. Messages wait in a queue until it
  comes round, so the plugin is never called back while it is at work.
- While something is typed, a hidden text box holds the keyboard. Hosts keep their shortcuts, such as
  space, from nothing else.

## Left to do

1. **Try it on more Windows PCs**, in at least REAPER and Bitwig. Wine does not prove DPI scaling (also with
   two monitors), focus or redraw behaviour.
2. **Dope Split window.** Port `splitter/`: the window and drag-and-drop (OLE), playback through WASAPI,
   positioned file reads (`seek_read`), the system file dialog.
3. **Drum splitter.** Ship `dope_split.py` with a `.cmd` launcher first. A one-click version means bundling
   Python and PyTorch, which is gigabytes; exporting the model to ONNX would be smaller. The DrumSep model's
   licence must be settled before any build includes it.
4. **Signing**, perhaps. Unsigned downloads trigger SmartScreen warnings; a certificate avoids most of them.
