# Windows build plan

## Where it stands

| Part | State |
| --- | --- |
| DSP of Gate and Align, parameters | Cross-compiles with `x86_64-pc-windows-gnu`; tests pass under Wine |
| DSP of Comp, EQ, Smooth, Tape, Limiter, Clip, Pop and Chain | Plain Rust like the above; not yet built for Windows |
| CLAP glue (`plugin.rs`) | Portable except the GUI calls, which name X11 |
| CRT and LCD effects (`tube.rs`, `lcd.rs`) | Portable: they only need pixels and rectangles |
| Layouts and mouse handling (`view.rs`, `align.rs`, `spectrum.rs`, `chain.rs`, `bar.rs`) | Portable: they only use `Canvas` |
| Drawing (`cairo.rs`) | Needs a replacement |
| Window (`gui/mod.rs`) | Needs a Win32 version |
| `dope-split` | Python itself is portable; needs a launcher and paths for Windows |

The toolchain (Rust target, MinGW, Wine) is already installed on the development machine, and
the crates named below are in its cargo cache.

## Steps

1. **Drawing without Cairo.** Reimplement `Canvas` on `tiny-skia`, with text through `ab_glyph`
   and an embedded font. Same public functions, so no layout code changes. Use it on Linux too:
   that drops the Cairo dependency, and one renderer means one set of screenshots to check.
   *Done when* all windows match the current screenshots on Linux.
2. **Win32 window.** Split `gui/mod.rs` into a shared part and `x11.rs` / `win32.rs`. The Win32
   side (`windows-sys`): a child window, `StretchDIBits` to show the canvas, mouse capture while
   dragging, wheel messages, and `SetTimer` rather than the CLAP timer extension, which Windows
   hosts often lack. Offer the `win32` API in `plugin.rs`. Handle per-monitor DPI via `set_scale`.
3. **Self-contained DLL.** Link the MinGW runtime statically and check that only system DLLs
   are imported. Rename the DLL to `Dope.clap`.
4. **Testing.** Run the existing tests and a Win32 version of `minihost` under Wine, then REAPER
   for Windows under Wine. *Then on real Windows*, in at least REAPER and Bitwig: Wine does not
   prove DPI scaling, focus or redraw behaviour.
5. **Packaging.** A zip with `Dope.clap` (goes to `%COMMONPROGRAMFILES%\CLAP`), then an installer.
   Unsigned downloads trigger SmartScreen warnings; a code-signing certificate avoids most of them.
6. **Dope Split window.** Port `splitter/`: the window and drag-and-drop (OLE) as for the plugins,
   playback through WASAPI, positioned file reads (`seek_read`), the system file dialog.
7. **Drum splitter.** Ship `dope_split.py` with a `.cmd` launcher first. A one-click version means
   bundling Python and PyTorch, which is gigabytes; exporting the model to ONNX would be smaller.

Step 1 is the largest and carries the main risk (matching text and line quality). Steps 2 and 3
are well understood. The DrumSep model's licence must be settled before any build includes it.

Presets: `src/presets.rs` looks for `XDG_DATA_HOME` and `HOME`; on Windows it needs `%APPDATA%`. Typing a
name needs `WM_CHAR`, and keyboard focus while the name is open.
