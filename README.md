# Dope plugins

Audio tools for Linux, Windows and Mac, in one CLAP file, plus a drum splitter with its own window (Linux only
for now).

> **This is a beta.** On Linux it has been used in REAPER. The Windows version is new: it passes its
> tests under Wine, and on a real Windows PC it has had one short try so far, mostly Dope Chain and
> without an audio interface, and seemed okay. **The Mac version is a prerelease:** automatic tests have
> loaded it and worked its windows on Apple Silicon and Intel Macs, but nobody has used it in a DAW there
> yet. Bitwig is untested everywhere. Save your project first, and keep the volume down the first time.
> If something is wrong, please open an issue with your DAW and its version, your system, on Windows the
> display scaling (Settings > System > Display), and a screenshot.

- **Dope Gate**: gate, expander and ducker. Six styles (Classic, Clean, Vocal, Guitar, Upward,
  Ducking), up to 10 ms lookahead, hysteresis, a filtered internal or external sidechain,
  mid/side, dry/wet mix, 2x/4x oversampling, and live history and transfer displays.
- **Dope Align**: put it on each drum track with a reference (overheads, or the kick) on the
  sidechain, press *Align* and play. It finds the delay, polarity and phase rotation that make
  the two add up best, and sets its own controls so you can adjust them.
- **Dope Comp**: compressor with five characters (Clean, Punch, Glue, Opto, Vari), lookahead,
  auto release, auto gain, dry/wet mix and a filtered internal or external sidechain.
- **Dope EQ**: eight bands (bell, shelves, 24 dB/octave high and low pass, notch) over a live spectrum. Each
  works on stereo, mid or side, and bells and shelves can move with the level of their own range.
- **Dope Smooth**: spectral de-esser and harshness remover. *De-ess* turns the sibilant range down
  while it sticks out; *Harshness* finds and lowers piercing peaks as they come and go.
- **Dope Pop**: de-plosive for voices. Ducks the lows for the instant a "p" or "b" hits the microphone.
- **Dope Tape**: tape saturation at 7.5, 15 or 30 ips, with bias, head bump, wear, wow and hiss.
  *Smooth* is gentle, *Classic* has more grit.
- **Dope Limiter**: *Clean* looks ahead and stays transparent; *Diode* is a diode bridge, which thickens
  the sound the harder it works. A ceiling behind them holds true peaks.
- **Dope Clip**: clipper with an adjustable knee, a true-peak ceiling and a true-peak meter.
- **Dope Chain**: Gate, Pop, Smooth, EQ, Comp, Tape, Limiter and Clip in one plugin, in any order.
- **Dope Split**: splits a drum stem into kick, snare, toms, hi-hat, ride and crash. A window,
  and the `dope-split` command behind it.

## Install

### Linux

    ./install.sh

This copies `Dope.clap` to `~/.clap` and `dope-split` to `~/.local/bin`. Rescan plugins in your
DAW afterwards. `./install.sh --uninstall` removes both.

Needs 64-bit Linux with glibc 2.35 or newer (Ubuntu 22.04 or later) and libX11. The
plugin window uses X11 (XWayland on Wayland) and needs a host with CLAP timer support, such as
Bitwig or REAPER.

### Windows

Unzip everything, then double-click `install.cmd`. It copies `Dope.clap` to
`%LOCALAPPDATA%\Programs\Common\CLAP`, one of the two folders where hosts look for CLAP plugins, and
needs no administrator. `install.cmd /uninstall` removes it. To install for everyone on the computer, copy
`Dope.clap` to `C:\Program Files\Common Files\CLAP` yourself instead.

Needs 64-bit Windows 10 or newer. The files are not signed, so Windows may ask whether to trust them.

### Mac

Unzip everything, open Terminal, type `sh` and a space, drag `install.sh` into the window and press Enter. It
copies `Dope.clap` to `~/Library/Audio/Plug-Ins/CLAP` and needs no administrator. The plugins are not signed with
an Apple account, so it also takes the "downloaded" mark off them, without which macOS would refuse them.
`sh install.sh --uninstall` removes them.

Needs macOS 11 or newer, on Apple Silicon or Intel.

## Using the plugins

Drag a knob, or scroll over it. Shift makes it finer (drag or scroll) and a double-click resets
it. To type a value, click the number, type and press Enter: `-18`, `2.5k` or `1.5 s` all work.
Escape leaves it as it was. In Dope Gate you can also drag in the history to move the threshold, in the transfer curve
to set threshold and ratio, and the two dots in the sidechain screen to filter the key.

### Presets

The bar along the top of every plugin holds its presets. Click the name for the list, or step through
it with the arrows. *Save* writes over the preset you are on (a * means you have changed it), or asks
for a name if there is none; *Save as* always asks. To delete one, point at it in the list and click
*Delete* twice.

Presets are small text files in `~/.local/share/dope/presets` (Windows: `%APPDATA%\Dope\Presets`), in a folder for each plugin. To share
some, copy the files; they appear the next time the list is opened. They keep working in newer versions. Bypass,
Delta and the listen switches are not part of a preset, so loading one leaves them alone.

### The controls

In Dope EQ, double-click the display to add a band or remove one, drag its point for frequency
and gain, and scroll over it for Q. For a dynamic band, turn *Dynamic* to how far it may move and
*Threshold* to where it starts. Levels are measured within the band itself.

In Dope Smooth, drag the dots to set where each half works: the upper pair for sibilance, the lower
for harsh peaks. *Hear what is removed* plays only the difference, which is the quickest way to set
it: if you hear words or notes instead of hiss and whistle, back off.

*Realtime* takes its latency from 21 ms to none, for recording and playing live. Sibilance then has a
faster detector of its own, which catches an "s" within a millisecond or so and turns the whole range
down together. Harsh peaks are still noticed some 10 ms late, so leave it off for mixing. Switching
it makes the host restart the plugin briefly.

Dope Pop listens below the voice, and cuts when that sticks out from both the voice above it and what
usually lies down there. The detector shows how far it does: raise *Sensitivity* until pops cross the line
and words do not. *Frequency* is where the cut begins, *Max Cut* how deep it may go. *Realtime* takes its 20 ms of
latency away, but lets the start of each pop through. It is made for voices; on drums and bass it takes
the hits for pops.

In Dope Chain, click a module to see its panel, drag modules to reorder them, and use On/Off to
switch them. Only EQ and Comp start switched on. Pop, Smooth, Tape, Limiter and Clip add their latency only while on, so
switching them makes the host restart the plugin briefly. The total is shown under the name: none to begin
with, 33 ms with everything on. Next to each other, Pop and Smooth share one delay, so Pop comes free;
moved apart, or with either in *Realtime*, they do not. The sidechain input feeds Gate and Comp.

| | |
| --- | --- |
| ![Dope Comp](docs/dope-comp.png) | ![Dope EQ](docs/dope-eq.png) |
| ![Dope Smooth](docs/dope-smooth.png) | ![Dope Chain](docs/dope-chain.png) |
| ![Dope Tape](docs/dope-tape.png) | ![Dope Limiter](docs/dope-limiter.png) |
| ![Dope Clip](docs/dope-clip.png) | ![Dope Pop](docs/dope-pop.png) |

*Delta* plays only what a plugin changes, lined up with the input and with plain volume left out, so
that makeup gain does not drown it. Dope Smooth calls it *Hear what is removed*; Dope Align has none,
as moving a track in time leaves nothing useful to subtract. Dope Chain has one for the whole chain, and
each module keeps its own, which the chain's replaces while it is on.

Dope EQ's dynamic bands each have an *Attack* and *Release*.

In Dope Limiter, *Drive* pushes into the limiter and *Makeup* into the ceiling. *Clean* turns down before
a peak arrives, so it has no *Attack* or *Colour* to set. In *Diode*, *Colour* sets how much the diodes
bend the sound, and fast peaks get through, as in the real circuit; *Hold ceiling* catches them, for
2.5 ms of extra latency. Switching between the two makes the host restart the plugin briefly.

In Dope Clip, *Knee* sets how far below the ceiling the bend begins: 0 dB clips hard, 18 dB rounds peaks
off gradually. Clipping makes the wave swing a little past the ceiling between samples; *Hold true peak*
trims that, for 2.5 ms of extra latency. With ordinary recordings the result stays within 0.1 dB of
the ceiling; sound that is loud right up to the edge of the spectrum can pass it by a few tenths, and
converting to MP3 or similar moves peaks again, so leave some room. The meter shows what leaves Dope
Clip; click the figures to start over.

In Dope Tape, *Smooth* gets most of the tape's squash by easing the level down, lows and highs apart;
*Classic* bends the wave itself and adds more overtones. Slower speeds are rounder and saturate sooner, highs first. Negative *Bias* is grittier,
positive is darker. *Match level* takes out the loudness that *Drive* adds.

*Lookahead* and *Oversample* change the plugin's latency, so the host restarts it briefly.
Upward never boosts more than 24 dB, or past 0 dBFS.

Dope Align adds a constant latency of about 10 ms (compensated by the host), which is what lets
it move a track earlier as well as later. Leave the reference track itself unprocessed.

## Splitting drums

Open **Dope Split** from your app menu and drop in a drum stem (or click to choose one). When it is
done, click the waveforms to move, press Play (or Space), and use Solo and Mute (or keys 1-7) to
hear the pieces. *Drag out* puts one piece into your DAW, *Drag all* every piece. Opening a file that
was split before shows its earlier pieces; *Split again* replaces them. Playback needs PulseAudio or
PipeWire, the file chooser needs `zenity` or `kdialog`.

![Dope Split](docs/dope-split.png)

The same from a terminal:

    dope-split "drums.wav"

The pieces go into `drums pieces/`, sample-aligned with the source, along with a `rest` file:
all of them together add up to the original. Use them as tracks, or as a clean sidechain key.
For a full mix, extract the drum stem first (with UVR, for example).

It needs FFmpeg, a Python with `torch` and `numpy` (run `DOPE_PYTHON=/path/to/python ./install.sh` to choose which), and the MDX23C
DrumSep checkpoint by aufr33 and jarredou, `MDX23C-DrumSep-aufr33-jarredou.ckpt`. The model is
not included. Put it in `~/.local/share/dope/models`, or link an existing copy:

    ./install.sh --model /path/to/MDX23C-DrumSep-aufr33-jarredou.ckpt

## Building

    cargo test --release
    packaging/build.sh
    packaging/build-windows.sh
    packaging/build-mac.sh

This needs Rust and a C linker. The Windows package is made on Linux too, with MinGW and
`rustup target add x86_64-pc-windows-gnu`; `WINDOWS.md` has the details.
So is the Mac one, with LLVM (`ld64.lld`, `llvm-lipo`, `llvm-otool`) and the targets `aarch64-apple-darwin` and
`x86_64-apple-darwin`; see `MAC.md`.

`examples/minihost.rs` drives every plugin window on a (virtual) X display and takes screenshots.
`examples/dopewav.rs` renders a WAV through any of the plugins offline.

## Licence

MIT, see `LICENSE` (`LICENSE.txt` on Windows and Mac). The work of others in it keeps its own licences, listed in `THIRD-PARTY.txt`.
