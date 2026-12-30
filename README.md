# Stratum

Stratum is a polyphonic wavetable and granular synth by cListen4: a CLAP
instrument built on [AURA](https://github.com/LX-Audiolabs/aura) with a Slint
UI. Each note plays two oscillators that can read their wavetables either as
waves or as clouds of grains, through two filters, shaped by envelopes, LFOs
and a mod matrix, with a delay and a reverb on the way out.

![Stratum faceplate](docs/faceplate.png)

Agents: read [vision.md](vision.md) before any autonomous work.

- **Two oscillators, Osc A and Osc B,** each with 16 factory wavetables, a
  Position through the table's frames, a Level, and a Warp (Bend, Sync,
  Formant, FM, Quantize or Spectral) with its amount. Each can also play in
  unison, 1 to 8 detuned copies spread across the stereo field, and either can
  play a wavetable imported from a WAV file.
- **Granular.** Either oscillator can play its wavetable, or a loaded WAV
  sample, as a cloud of up to 32 grains a note, with size, density, position,
  spray, pitch, four grain windows and Freeze. A project keeps the samples its
  slots hold, so it reloads with them even if the files have moved.
- **Sub and noise:** a sine sub an octave down and white noise.
- **Two filters.** Filter 1 is a state-variable low, high, band pass or notch
  with drive. Filter 2 is a ladder-style low pass with drive, in series after
  filter 1 or in parallel with it.
- **Modulation.** The amp envelope plus two more envelopes, three LFOs, a
  per-note random value, velocity, key, mod wheel, aftertouch and four macros,
  routed through a 16-slot mod matrix to 46 destinations.
- **Voices.** Up to 16 notes at once, in Poly, Mono or Legato mode.
- **Effects:** a stereo delay with feedback and tone, then a plate reverb with
  size, decay and tone, each with its own mix and power switch.
- **Presets.** Twenty-one factory presets that CLAP hosts list in their preset
  browsers. Loading one leaves the master Level where it was.

## Identity

| | |
|---|---|
| Plugin name | Stratum |
| Installed bundle | `Stratum.clap` |
| CLAP ID | `net.clisten4.stratum` |
| Crate / `bundle_id` | `stratum-aura` |
| Vendor | cListen4 (`aura.toml` vendor id `clisten4`) |
| Category | instrument |
| Bus layouts | note input (MIDI), stereo out, no audio input |

These are part of every saved project; they change only with Paul's say (see
"Identity" in [vision.md](vision.md)).

## Faceplate

The faceplate is black and grey machined metal lit by red LEDs, drawn in Slint
(`ui/main.slint`, widgets in `ui/widgets.slint`). The enclosure texture
`ui/enclosure.jpg` is original and procedural: `tools/enclosure_texture.py`
regenerates it.

It carries the Osc A and Osc B panels, each with a screen that draws its table
as a stack of frames with the current wave lit, its Table, FACTORY and
IMPORTED table source keys, a LOAD key that imports a WAV file as its
wavetable, and Position, Warp, Unison and Level controls, and Sub and Noise
beside them. Below are the GRAIN
section, whose screen shows the grains sounding now over the table or sample
they read; FILTER 1 and FILTER 2, whose screens draw each filter's response;
the ENV and LFO sections; the MOD MATRIX, where a source key can be dragged
onto a knob to route it; REVERB, DELAY and MACROS; and MASTER, with the Level
knob, the voice mode keys and a peak meter. Each control is the plugin
parameter itself, so host automation and preset loads move it too.

The editor opens at 1100 x 700, and the host can resize it from 550 x 350 to
2200 x 1400; the faceplate scales as one piece inside the window.

CI renders the faceplate headless with the official `slint-viewer`
`--screenshot` of the pinned Slint version and uploads the PNGs as the
`faceplate-screenshots` artifact of each run. To render locally:

```bash
tools/render-faceplate.sh /tmp/faceplate   # needs slint-viewer 1.18.1 on PATH and ../aura
```

## Build

`Cargo.toml` finds AURA by relative path, so AURA must be checked out next to
this repo at `../aura`, at the commit CI pins in `.github/workflows/ci.yml`
(`1e7a78a`).

```bash
# one-time: clone AURA at the pinned commit + install the CLI
git clone https://github.com/LX-Audiolabs/aura.git ../aura
git -C ../aura checkout 1e7a78a1ebf50d24b0af4c91398d0c1aa4b42948
cargo install --path ../aura/tools/cargo-aura --locked
export AURA_PATH="$(cd ../aura && pwd)"

# build / test
cargo aura build --clap --release
cargo test --features clap
```

CI does the same on every pull request and validates the built plugin with
clap-validator on Linux and on both architectures of the macOS bundle. It skips
two validator tests, `preset-discovery-crawl` and `preset-discovery-load`: the
pinned clap-validator build deadlocks on any plugin with more than one built-in
preset (fixed upstream, not yet released). `cargo test presets` lists every
factory preset through the CLAP discovery factory and loads each instead.

## Install

Pre-compiled builds are available on [Gumroad](https://clisten4.gumroad.com);
the source stays here under GPL-3.0-or-later. Each build has:

- `stratum-<version>-linux-x86_64.zip`: Linux, x86_64.
- `stratum-<version>-macos-universal.zip`: macOS, Apple Silicon and Intel.
- `SHA256SUMS`: checksums of both zips (`sha256sum -c SHA256SUMS
  --ignore-missing` on Linux, `shasum -a 256 -c SHA256SUMS --ignore-missing`
  on macOS).

Each zip holds `Stratum.clap`. Stratum is a CLAP plugin only, so it loads in
CLAP hosts such as REAPER and Bitwig. After installing, rescan plugins in the
host.

**Linux.** Unzip `Stratum.clap` into `~/.clap` (just for you) or
`/usr/lib/clap` (all users):

```bash
mkdir -p ~/.clap
unzip stratum-<version>-linux-x86_64.zip -d ~/.clap
```

**macOS.** Unzip `Stratum.clap` into `~/Library/Audio/Plug-Ins/CLAP` (Safari
may already have unzipped it into Downloads; then move the bundle there
instead):

```bash
mkdir -p ~/Library/Audio/Plug-Ins/CLAP
ditto -x -k stratum-<version>-macos-universal.zip ~/Library/Audio/Plug-Ins/CLAP/
```

**macOS Gatekeeper.** The macOS build is ad-hoc signed and not notarized by
Apple, so macOS quarantines a downloaded copy and may block it the first time
a host loads it. Clear the quarantine flag once after installing:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/Stratum.clap
```

or allow it under System Settings → Privacy & Security, or right-click → Open
on it in Finder.

**From source.** See [Build](#build) and [macOS](#macos). `cargo aura
install` packages the plugin as `Stratum.clap`. `aura.toml` has a Windows
install directory, so on Linux point the install at `~/.clap`:

```bash
CLAPINS="$HOME/.clap" cargo aura install --clap --release
```

**Release builds** come from `.github/workflows/release.yml`: pushing a `v*`
tag, or running the workflow by hand, builds both zips and keeps them with
`SHA256SUMS` as a workflow artifact for 90 days. It does not create a GitHub
Release; compiled builds are published on
[Gumroad](https://clisten4.gumroad.com) only.

## Linux editor

On Linux the editor is wrapped in a small guard (`src/first_frame.rs`),
because the baseview version under the pinned AURA can leave a newly opened
editor blank in REAPER. `cargo test` lists its X11 tests as ignored, because
they need an X server. CI runs them under Xvfb; locally:

```bash
xvfb-run -a cargo test --features clap first_frame -- --ignored
```

## macOS

CI builds `Stratum.clap` for macOS on every run. It is a universal binary
(Apple Silicon and Intel) and comes as the `Stratum-macos-universal` artifact
of the `macos` job. GitHub wraps the artifact in a zip of its own; inside it
is `Stratum.clap.zip`, which holds the bundle with its permissions and
signature intact. Released builds are available on Gumroad; see
[Install](#install).

To build it on a Mac instead (Rust with both Apple targets, cargo-aura and
AURA at `../aura` as above, plus the Xcode command line tools):

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
tools/package-macos.sh /tmp/stratum-mac   # writes /tmp/stratum-mac/Stratum.clap
```

`tools/package-macos.sh` lets `cargo aura install` lay out the bundle, merges
both architectures into one binary, sets the bundle's `CFBundleIdentifier` to
the CLAP ID `net.clisten4.stratum`, and signs it ad hoc.

To install it, copy the bundle to `~/Library/Audio/Plug-Ins/CLAP/Stratum.clap`
and rescan plugins in the DAW. From the CI artifact:

```bash
mkdir -p ~/Library/Audio/Plug-Ins/CLAP
ditto -x -k Stratum.clap.zip ~/Library/Audio/Plug-Ins/CLAP/
```

A copy downloaded through a browser is quarantined; clear the flag as
described in [Install](#install).

## License

GPL-3.0-or-later (whole combined work with AURA). See [LICENSE](LICENSE).
