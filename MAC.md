# Mac build

`packaging/build-mac.sh` makes `dist/dope-<version>-macos-universal.zip` on Linux, with LLVM's linker and the Rust
targets `aarch64-apple-darwin` and `x86_64-apple-darwin`. It needs neither a Mac nor Apple's SDK: the few names
the plugin uses from macOS are listed in `packaging/mac-stubs`.

## Where it stands

| Part | State |
| --- | --- |
| All ten plugins, their windows and presets | Load and respond in `minihost` on GitHub's Macs, Apple Silicon and Intel. **Never tried in a DAW** |
| The file | Both processors; needs only what comes with macOS; its ad hoc signature is intact |
| Tests | Pass on GitHub's Macs, Apple Silicon and Intel |
| Speed | Everything in the chain switched on: about 8 % of one core on Apple Silicon, 25 to 28 % on GitHub's shared Intel Mac from 2018 |
| Installer | `install.sh`, for the current user; not signed with an Apple account or notarized |
| Dope Split | Not ported |

## How it is put together

- `src/gui/mac.rs` is the system's side of the window: a view whose layer shows the canvas, with a timer of its
  own. Sizes are in points; the canvas has as many pixels to a point as the screen.
- While something is typed, a hidden text view holds the keyboard, so hosts keep their shortcuts to themselves.
- Presets are in `~/Library/Application Support/Dope/Presets`.

## Trying it without a Mac

`.github/workflows/mac.yml` runs on GitHub's Macs, Apple Silicon and Intel: it installs the package made on Linux, runs
the tests, drives every plugin's window and keeps pictures of them with the run, under *Artifacts*. It starts with a
push to `master`, or by hand under *Actions*. It says nothing about real hosts, a real mouse or a real screen.

## Left to do

1. **Run it on a real Mac.** `cargo test --release` there runs the tests, and

       cargo build --release --lib --examples
       target/release/examples/minihost target/release/libdope.dylib /tmp comp

   drives a window and takes pictures of it. Then REAPER and Bitwig: do the windows show up the right way
   round, sharp and in the right place, do the mouse, trackpad and typing work, and does moving to another
   screen?
2. **Signing**, perhaps. It needs a paid Apple developer account, and does away with the Terminal step.
