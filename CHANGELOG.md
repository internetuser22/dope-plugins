# Changes

## 0.7.0 beta

The first public version: ten audio plugins in one CLAP file, and a drum splitter for Linux.

**The Windows version is new.** It passes its tests under Wine. On a real Windows PC it has had one short try so
far, mostly Dope Chain and without an audio interface, and seemed okay. Reports are very welcome.

**The Mac version is a prerelease.** Automatic tests have loaded it and worked its windows on Apple Silicon and
Intel Macs, but nobody has used it in a DAW there yet. If you try it, please say how it went, even if it just works.

For any report, open an issue with your DAW and its version, your system, the display scaling and a screenshot.

### What is in it

- **Dope Gate**: gate, expander and ducker
- **Dope Align**: lines drum tracks up in time and phase
- **Dope Comp**: compressor with five characters
- **Dope EQ**: eight bands, which can be dynamic
- **Dope Smooth**: de-esser and harshness remover
- **Dope Pop**: de-plosive for voices
- **Dope Tape**: tape saturation
- **Dope Limiter**: clean, or a diode bridge
- **Dope Clip**: clipper with a true-peak ceiling and meter
- **Dope Chain**: eight of them in one plugin, in any order
- **Dope Split** (Linux): splits a drum stem into its pieces. Its model is not included; the README says
  what it needs.

### Installing

- **Windows** (64-bit, 10 or newer): unzip `dope-0.7.0-windows-x86_64.zip` and double-click `install.cmd`. It is
  not signed, so Windows may warn about an unknown publisher: *More info*, then *Run anyway*.
- **Mac** (macOS 11 or newer, Apple Silicon or Intel): unzip `dope-0.7.0-macos-universal.zip`, open Terminal, type
  `sh` and a space, drag `install.sh` into the window and press Enter. The plugins are not signed with an Apple
  account, so the script also takes the "downloaded" mark off them, without which macOS would refuse them.
- **Linux** (64-bit, glibc 2.35 or newer): unpack `dope-0.7.0-linux-x86_64.tar.gz` and run `./install.sh`.

Then rescan plugins in your DAW, which has to support CLAP, as REAPER and Bitwig do.

### Known gaps

- Bitwig has not been tried on any system.
- Dope Split is only for Linux so far.
