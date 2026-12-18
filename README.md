# Stratum

Stratum will be a polyphonic wavetable and granular synth by cListen4: a CLAP
instrument built on [AURA](https://github.com/LX-Audiolabs/aura) with a Slint
UI. It is the next plugin after Sustainer and Spaces and uses the same stack.

Agents: read [vision.md](vision.md) before any autonomous work. It sets what
may change, how changes are tested, and what must be escalated to Paul. The
plan is [docs/stratum-plan.md](docs/stratum-plan.md).

## Status

Phase 1 (wavetable MVP) has begun. Each voice mixes two wavetable oscillators
(Osc A and Osc B, with 16 factory tables), a sine sub an octave down and white
noise, from MIDI, up to 16 notes at once; a note past that takes over a released
voice if there is one, or else the oldest held note. The mix goes through filter
1 (a state-variable low, high, band pass or notch, with drive) and an ADSR amp
envelope. A new instance plays Osc A alone through the filter open, a low pass
at 20 kHz: Osc B, the sub and the noise start turned off. The faceplate drives
these seventeen parameters: Osc A Table (ID 100), Osc A Position (110), Osc A
Level (120), Osc B Table (150), Osc B Position (160), Osc B Level (170), Filter
1 Cutoff (300), Resonance (310), Drive (320) and Type (330), Sub Level (400),
Noise Level (410), Amp Attack (500), Decay (510), Sustain (520) and Release
(530), and Level (1000).
Twenty-one factory presets (`src/presets.rs`) are a starter set for Paul to
replace: CLAP hosts list them in their preset browsers. Each sets every
parameter but Level, so loading one leaves the master volume as it was. The
first ten play both slots as wavetables; the next five (Frame Spray Shimmer,
Frozen Vowel Cloud, Scattered Bell Grains, Drifting Comb Texture and Grain
Grit Bass) play granular clouds read from the wavetables, with frame spray.
Those fifteen leave the warps, the unison, the voice mode, filter 2, the
modulation sources and the mod matrix at their defaults, and sound as they
did before them. The last six show those off, each warping an oscillator by a
mode of its own: Wide Bend Stack (Bend, unison on both oscillators), Stepped
Acid Line (Quantize, Legato, filter 2 in series), Sync Sweep Lead (Sync,
Mono), Formant Vowel Morph (Formant, filter 2 in parallel, Macros 1 and 2),
FM Glass Keys (FM) and Spectral Stretch Drift (Spectral). Each routes some
of the envelopes, LFOs, random, velocity, key, the mod wheel, aftertouch and
the macros through the mod matrix. They play both slots as wavetables and
leave the delay and the reverb off.
Paul signed off the faceplate mockup by merging
its pull request on Dec 10, 2026 (see
"Faceplate").

Phase 2 (granular) has begun. Osc A and Osc B can each play its wavetable as a
cloud of grains (`src/granular.rs`): every voice has a cloud of up to 32 grains
in each slot, read from the slot's table, with size, density, position, spray,
frame spray, pitch and scatter, four windows (Hann, Gaussian, Tukey and
percussive) and freeze. Twenty parameters in the granular block set them, ten
for each slot: Osc A's at IDs 200 to 290 and Osc B's five above each (Mode,
Grain Size, Grain Density, Grain Position, Grain Spray, Frame Spray, Grain
Pitch, Pitch Scatter, Grain Window and Freeze). Both slots start in wavetable
mode, so a new instance, the first ten factory presets and earlier projects
sound as they did; a mode change under a held note crossfades over 20 ms.
The faceplate's WAVETABLE and GRANULAR keys set each slot's mode, and its
GRAIN section edits one slot's grains at a time (see "Faceplate"). Each slot's
Frame Spray and Pitch Scatter have no knob yet: hosts can automate them, and
presets set them.

Each slot can also hold a sample for its grains to read
(`src/sample.rs`): an uncompressed WAV file (8-, 16-, 24- or 32-bit integer,
or 32-bit float, any channel count, mixed to mono) read by a small reader in
the repo (`src/wav.rs`, no new dependency) on a worker thread, cut to its
first 2^20 frames (about 22 s at 48 kHz), and handed to the audio thread with
an atomic swap. Middle C plays it at its own speed. Each slot's Grain Source
(IDs 201 and 206: Wavetable or Sample) picks the table or the sample; with no
sample loaded, the grains read the table either way. A new sample comes in
grain by grain while notes play: grains already sounding finish on the old
one. The GRAIN section's LOAD key loads one into the slot it shows. It opens
the system's own file chooser as a separate program (`src/file_chooser.rs`):
`osascript` on macOS, and `zenity`, or else `kdialog`, on Linux. So it needs
no new dependency, but a Linux desktop with neither says NO FILE CHOOSER.
Once the file has loaded, the slot's Grain Source is set to Sample, as one
host gesture, so its grains read it.

A project keeps the samples its slots hold. The plugin state carries each one
whole, as the grains read it (`src/saved_sample.rs`): its frames as 32-bit
floats in base64 under a short header with a checksum, in an AURA `#[persist]`
field, so the project reloads with the same sample even if the file has moved.
A slot's sample adds at most about 5.6 MB to the state, and a longer or damaged
one is not read back. A project saved before this loads with no sample. AURA
(at 1e7a78a) tells the plugin nothing after a state loads, so the sample comes
back when the host activates the plugin, as hosts do after loading a project,
or after a preset file loads. A state loaded while the plugin is active (a
host's preset or A/B switch, an undo of plugin state, or a host that restores
a project after activating the plugin) brings its sample in within a frame
while the faceplate is open, which checks for it each frame and decodes it on
a thread of its own. With the faceplate closed, the old sample keeps playing
until the host next activates the plugin; closing that gap fully needs a
change in AURA.

Phase 3 has begun with warps (`src/warp.rs`). Each wavetable oscillator has a
Warp Mode (Off, Bend, Sync, Formant, FM, Quantize or Spectral; Osc A's at ID
112, Osc B's at 162) and a Warp Amount from 0 to 1 (113 and 163), which bend
the way it reads its cycle: Bend reads it along a curve, Sync is hard sync up
to 16 times as fast, Formant squeezes the cycle into part of the note's, FM
moves the read by the other oscillator's plain wave (Osc A by Osc B's, Osc B
by Osc A's, whatever that one's level or mode), and Quantize reads it in
steps. Spectral stretches the spectrum instead, moving harmonic k to k^(1 +
amount) at the same pitch: each voice makes its own stretched cycle from the
table's spectra (`src/spectral.rs`), remade and crossfaded every 10 ms while
the amount, position or table moves. Both
start off, so a new instance, the first fifteen factory presets and earlier
projects sound exactly as they did; a mode change under a held note crossfades over 20 ms.
A warp that reads the cycle faster reads a table level with fewer harmonics,
so it aliases less. Sync's jump, with the bend in its slope, is smoothed
over four samples, and on high notes its sped-up read is slowed smoothly
before it nears the Nyquist frequency. Grains
ignore the warp. On the faceplate, each oscillator's WARP knob sets its Warp
Amount, and a click on the mode name above the knob steps its Warp Mode on to
the next, round past the last.

Each wavetable oscillator can also play in unison (`src/synth.rs`): Osc A's
Unison (ID 130) and Osc B's (180) play 1 to 8 copies of the oscillator in
each note, inside the note, so the 16 voices and voice stealing are
unchanged. The copies are detuned and panned by fixed curves of the count:
the outermost copies sit 6 cents below and above the note at 2 copies, 3
cents further at each copy more, up to 24 cents at 8, and are panned to 30 %
of hard left and right at 2 copies, up to 90 % at 8, with the copies between
spread evenly. Each copy's gain is set so that, detuned, the copies together
are about as loud as one. A count change under a held note fades the copies
in and out over 20 ms. Both start at 1, which plays exactly as before, the
same on both sides, so a new instance, the first fifteen factory presets and
earlier projects sound as they did. Warps apply to every copy; for FM, each copy reads
the other slot's wave at that copy's own pitch, so FM stays harmonic and the
other slot's unison never changes it.
Grains ignore the unison. Each oscillator's UNISON knob on the faceplate sets
its Unison, 1 to 8 copies (VOICES).

The Voice Mode (ID 1010, text key `voice.mode`: Poly, Mono or Legato) sets
how notes share the voices (`src/synth.rs`). Poly, the default, plays each
note in a voice of its own, as before, so a new instance, every factory
preset and earlier projects sound as they did. Mono and Legato play one note
at a time, the newest held; letting it go goes back to the newest note still
held, and only the last note let go fades out through the release. Mono
starts the envelope again for every note it moves to, as a new note does in
Poly. Legato only changes the pitch, at once, while a note is held, so the
envelope, the filter and each oscillator's place in its cycle run on through
a phrase of overlapping notes; a note played once every note is let go
starts the envelope again. There is no glide. Each slot's unison copies
follow the one note. Changed from Poly under held notes, the newest plays on
and the others fade out but stay held, to go back to. The host is told a note
ended once it stops sounding: in Mono and Legato, a held note the one note
moved on from ends when it is let go. The POLY, MONO and LEGATO keys in the
faceplate's MASTER section set it.

Filter 2 (`src/filter.rs`) is a ladder-style low pass: the textbook four-pole
ladder, four one-pole low passes in a row with the last one's output fed back
to the input, with drive. Five parameters set it: Filter 2 Cutoff (ID 340,
text key `filt2.cutoff`, 20 Hz to 20 kHz, default 20 kHz), Resonance (350,
`filt2.resonance`, 0 to 1, default 0: the feedback, up to just short of where
the ladder rings on its own), Drive (360, `filt2.drive`, 0 to 1, default 0:
up to 24 dB into a soft saturation inside the feedback loop), Routing (370,
`filt2.routing`: Series or Parallel, default Series) and On (380,
`filt2.on`, default off). In series, filter 2 filters what filter 1 lets
through; in parallel, each filters the mix and the voice is half of each.
Off, the default, filter 2 is out of the signal path and not run at all, so a
new instance, the first fifteen factory presets and earlier projects sound
exactly as they did. Turning it on or off, or to the other routing, under a held note
crossfades over 20 ms. In unison it filters each side. On the faceplate,
FILTER 2's SERIES and PARALLEL keys set its Routing, its CUTOFF, RES and DRIVE
knobs the rest, and a click on its power LED turns it on or off; its screen
draws the ladder's response, glowing hotter with drive.

The modulation sources (`src/modulation.rs`) run in every voice, for the mod
matrix below to route. ENV 1 is
the amp envelope. ENV 2 and ENV 3 are envelopes of their own in each note,
shaped as ENV 1 is, set by Env 2 Attack, Decay, Sustain and Release (IDs 540,
550, 560 and 570, text keys `env2.attack` and so on) and Env 3's (580 to
610, `env3.*`), with the same ranges and defaults as the amp envelope's; ENV
1 alone decides when a voice ends. LFO 1, 2 and 3 are shared by every voice
and run freely from the start, at a Rate from 0.01 to 50 Hz (default 1 Hz;
not synced to the host's tempo), with a Depth from 0 to 1 (default 1), a
Phase from 0 to 360 degrees (default 0) and a fixed Shape: Sine, Triangle,
Saw Up, Saw Down, Square or Sample and Hold (default Sine). LFO 1's are IDs
620 to 623 (`lfo1.rate`, `lfo1.depth`, `lfo1.phase`, `lfo1.shape`), LFO 2's
630 to 633 and LFO 3's 640 to 643. Each note also has a Random value from -1
to 1, drawn when its envelope starts, its Velocity from 0 to 1 and its Key,
0 at middle C and 1/60 for each semitone either way, within -1 and 1. The
mod wheel (MIDI CC 1) and aftertouch (MIDI channel pressure) are shared, from
0 to 1, and glide to each new value within 10 ms; Reset All Controllers (CC
121) sets both to 0. Macro 1 to 4 (IDs 700 to 703, `macro1.value` to
`macro4.value`) run from 0 to 1, default 0. The first fifteen factory presets
leave them all at their defaults; every factory preset leaves the macros at 0,
for the player to raise. On the faceplate, the ENV section's keys 1, 2 and 3
pick the envelope its knobs set and its screen draws (1 is the amp envelope),
and the LFO section's keys pick an LFO the same way; its screen draws two
cycles of the LFO's shape at its depth and phase, and a click on the screen
steps the Shape on, a right click back. MACROS 1 to 4 set the macros.

The mod matrix (`src/mod_matrix.rs`) has 16 slots. Slot n's Source,
Destination and Amount are IDs 800 + 10 (n - 1), plus 0, 1 and 2 (`modN.source`,
`modN.destination` and `modN.amount`), so 800 to 952. Source is None, Env 1,
Env 2, Env 3, LFO 1, LFO 2, LFO 3, Random, Velocity, Key, Mod Wheel,
Aftertouch or Macro 1 to 4; Destination is None or one of 46 parameters: each
oscillator's Position, Warp Amount and Level, each slot's Grain Size, Density,
Position, Spray, Frame Spray, Pitch and Pitch Scatter, each filter's Cutoff,
Resonance and Drive, the Sub and Noise levels, each envelope's Attack, Decay,
Sustain and Release, and each LFO's Rate and Depth. New sources and
destinations go at the end of their lists. Amount runs from -1 to 1, default 0.
A slot adds its source times its amount to where its destination's parameter
sits along its range, as the host's knob moves it, and the sum is kept within
the range: at an amount of 1, a source at its full value moves the destination
across its whole range (a cutoff by its whole 20 Hz to 20 kHz, in equal
intervals). Slots on one destination add up. Each voice is moved by its own
envelopes, random value, velocity and key, and every voice by the LFOs, mod
wheel, aftertouch and macros; the LFOs' rates and depths are shared, so only
those shared sources move them. The parameter itself never moves: the host
shows and automates its own value. Each destination glides to where its slots
put it, across its whole range in no less than 1 ms, so a square LFO, a Sample
and Hold step or a slot changed under a note does not click. Each voice works
out its moved values, and the filter coefficients they make, every 32 samples
(and on its note's first), and goes between them linearly. A slot with no
source, no destination or an amount of 0 routes nothing, and with every slot
so, the default and the first fifteen factory presets', every sound is
unchanged to the bit. On the faceplate's MOD MATRIX, a click on a slot's
source or destination steps it on, a right click steps it back and the mouse
wheel steps either way; a drag along its amount sets the amount, and a double
click puts it back to 0. A source stepped round to none frees the slot. Each
source's key above the slots is lit while a slot routes it somewhere, and
dragging the key onto a knob a slot can move routes the source there at +50 %
in the first slot with no source (the knob lights while it is under the
pointer). Each step, drag and drop reaches the host as parameter gestures.

Each slot can also play a wavetable imported from a WAV file
(`src/table_import.rs`), with no new dependency: the same reader as samples
mixes it to one channel and splits it into frames of 2,048 samples, one cycle
each, at most 256 of them (a longer file keeps its first 256, a part frame at
the end is dropped, and a file of less than one frame is turned down). The
samples keep the file's own level; the file's sample rate plays no part. The
table's band-limited copies are built on a worker thread, and the audio thread
takes the finished table with an atomic swap at its next block and crossfades
to it over 20 ms, as to any change of table; it hands the table before back
for the importing thread to free. Each slot's Table Source (Osc A's at ID 101,
Osc B's at 151: Factory or Imported) picks the factory table its Table
parameter names or its imported one; with none imported, it plays the factory
table either way. Grains from the table, and Spectral, read the table the slot
plays. Table Source starts on Factory, and every factory preset sets it there,
so every earlier sound is unchanged. A project keeps each slot's imported
table in the state (`table_a` and `table_b`): its frames, as a sample is kept,
at most about 2.8 MB a slot, restored as samples are. The faceplate has no
control for importing yet (`StratumParams::load_table` is the way in), and its
oscillator screens show the factory table.

After the voices and before the master Level, a delay and then a reverb play
on the voices' stereo mix (`src/effects.rs`), with no new dependency. The
delay (`src/delay.rs`, written here) is a stereo echo, each side its own line
with feedback: Delay Time (ID 970, text key `delay.time_ms`, 10 to 1,000 ms,
default 375 ms; it glides, so moving it bends the repeats' pitch like a tape
echo), Feedback (971, `delay.feedback`, 0 to 0.95, default 0.35), Tone (972,
`delay.tone`, -1 to 1, default 0: a one-pole low pass on every repeat below 0,
down to 1 kHz at -1, a one-pole high pass above 0, up to 1 kHz at 1, inside
the feedback, so each repeat is filtered again), Mix (973, `delay.mix`, 0 to
1, default 0) and On (974, `delay.on`, default off). The reverb
(`src/reverb.rs`) is a plate ported from Paul's earlier reverb plugin: input
diffusers into a figure-eight tank of two cross-coupled halves, each with a
gently modulated allpass, delays and damping, with stereo output taps. Reverb
Size (ID 960, `reverb.size`, 0 to 1, default 0.5) scales every delay in the
plate from half its length to twice it, exponentially, as designed at 0.5;
Decay (961, `reverb.decay`, 0.3 to 12 s, default 2 s) is the low-frequency
RT60 whatever the size; Tone (962, `reverb.tone`, -1 to 1, default 0) is a
high shelf at 1.5 kHz, -12 to +12 dB; Mix (963, `reverb.mix`, 0 to 1, default
0); and On (964, `reverb.on`, default off). Both Mixes follow the same law:
the dry sound stays at full level up to 0.5 while the effect rises to full,
then falls to silence at 1. Switching an effect on or off fades what goes in
and what comes out over 10 ms, so it never clicks; switched on again, it
starts from silence. Off, the default and every factory preset's, an effect
is not run at all; at Mix 0 it runs and the dry sound passes through it to
the bit; so every earlier sound is unchanged. Every line is sized when the
plugin is activated, tails are flushed to exact zero below -160 dB, and the
host is told the effects' tail on top of the release. On the faceplate, the
REVERB and DELAY knobs set them, and a click on each section's power LED
switches it On or off.

CI also times 16 voices playing every source through the filter in a release
build at 48 kHz, once with both slots as wavetables, once with both warped
(Osc A by FM, Osc B by Sync, against the wavetable budget), once through
filter 2 in series as well (against the wavetable budget), once with all 16
mod slots routed (against its own mod-matrix budget), once with both at
8 unison copies, without and with filter 2 (against the unison budget), once
through the delay and the reverb (against the wavetable budget) and once more
so at 8 unison copies (against the unison budget), and
once with both granular at their most grains (32 a note in each slot), with 1
and with 8 unison copies, and prints the share of one core they take. Each has its own budget, set in `src/lib.rs` (`CPU_BUDGET`,
`UNISON_CPU_BUDGET`, `MOD_MATRIX_CPU_BUDGET`, `GRANULAR_CPU_BUDGET` and
`GRANULAR_UNISON_CPU_BUDGET`)
and stated in
[vision.md](vision.md) under "CPU budgets".

## Faceplate

![The Stratum faceplate mockup, rendered by CI](docs/faceplate-mockup.png)

Black and grey machined metal with red LEDs, 1100 x 700, in Slint. The
controls that have a parameter drive it, and host automation moves them: Osc A
and Osc B TABLE (a stepper through the 16 factory tables), WAVETABLE and
GRANULAR (the slot's mode), POSITION, WARP (the knob, and the mode name above
it, which a click steps on), UNISON and LEVEL, SUB (beside Osc A's screen)
and NOISE (beside Osc B's), the GRAIN section, FILTER 1's type keys, CUTOFF,
RES and DRIVE, FILTER 2's keys, knobs and power LED, the ENV section's keys
and knobs (ENV 1, the amp envelope, ENV 2 and ENV 3), the LFO section's keys,
knobs and screen (a click steps the shape), MACROS 1 to 4, the MOD MATRIX's
slots and source keys, the REVERB and DELAY knobs and power LEDs, and under
MASTER the Level knob and the POLY, MONO and LEGATO keys. A knob drag reaches
the host as a normal parameter gesture, and a click on a key, a stepper key,
a warp mode name, the LFO screen, a power LED or FREEZE is one whole gesture.
Each slot's Frame Spray and Pitch Scatter and each oscillator's Table Source
have no control on the faceplate yet.

The GRAIN section edits the slot its OSC A and OSC B keys pick (Osc A when the
editor first opens): SOURCE (TABLE or SAMPLE, the slot's Grain Source), LOAD,
SIZE, DENSITY, POS, SPRAY, PITCH, WINDOW and FREEZE drive that slot's
parameters and show its values, and its LED is lit while that slot is
granular. Its screen shows what the slot's grains read, left to right as the
read head goes through it: a table as one long read through its frames, or a
loaded sample's level. Over it are the grains sounding now, each a bell at its
place in the source, as bright as its window; the newest note's read head; the
band either side of it that spray scatters grains over (frame spray for a
table, spray for a sample); the source's name; the grain count or FROZEN; and
a line under it all for a load under way, or a source the screen cannot show.
The audio thread hands the grains to the editor once a block through atomics
(`src/grain_view.rs`), as it does the meter's peak.

The oscillator screens draw the chosen table as a stack of its frames, with
the wave at the position lit (`src/displays.rs`), and the FILTER 1 and FILTER
2 screens draw each filter's response from its type, cutoff and resonance,
glowing hotter with drive. The MASTER meter shows the output's peak: the audio thread hands it to
the editor through one atomic, and the LEDs rise at once, fall back at 24 dB a
second and hold the highest peak for a second (`src/meter.rs`). The
describe-a-sound box is disabled until a later phase. The picture above is
the signed-off mockup. CI also renders `faceplate-new-instance.png`, the
wired controls at their defaults, `faceplate-meter-filter.png`, the meter and
filter screen lit, `faceplate-granular-keys.png`, the granular keys and FREEZE
lit, `faceplate-warp-unison.png`, `faceplate-modulation.png` and
`faceplate-effects.png`, and, in the `faceplate-live-screenshots` artifact,
six states with the real oscillator and grain pictures
(`faceplate-live-*.png`), two of them with grains the engine played (Osc A
granular from a table, and Osc B reading a loaded sample, frozen) and one with
the modulation and effects set as the editor shows them.

| File | What it holds |
|---|---|
| `ui/main.slint` | the layout, at its 1100 x 700 design size |
| `ui/widgets.slint` | knobs, keys, screens and LEDs, and the colours (`StratumTheme`) |
| `ui/enclosure.jpg` | the metal, made by `tools/enclosure_texture.py` |
| `ui/placeholder.slint` | the stand-in pictures, made by `tools/placeholder_displays.py`, for the placeholder screens and the oscillator and grain screens until the editor draws them |

The editor opens at 1100 x 700. The host may resize it from 550 x 350 to
2200 x 1400, and the faceplate scales as one piece inside the window.

## Identity

| | |
|---|---|
| Plugin name | Stratum |
| Installed bundle | `Stratum.clap` |
| CLAP ID | `net.clisten4.stratum` |
| macOS `CFBundleIdentifier` | `net.clisten4.stratum` |
| Crate / `bundle_id` | `stratum-aura` |
| Vendor | cListen4 (`aura.toml` vendor id `clisten4`) |
| Category | Instrument |
| Ports | note input (MIDI notes), stereo audio out, no audio input |

These become part of every saved project; they change only with Paul's say (see
"Identity" in [vision.md](vision.md)).

## Stack

- Rust, edition 2024, as a standalone crate.
- AURA, pinned to commit `1e7a78a1ebf50d24b0af4c91398d0c1aa4b42948` and checked
  out next to this repo at `../aura`.
- Slint, pinned at `=1.18.1`, with AURA's FemtoVG/wgpu editor backend.
- CLAP only.

## Build

`Cargo.toml` finds AURA by relative path, so AURA must be checked out next to
this repo at `../aura`, at the commit CI pins in `.github/workflows/ci.yml`
(the same as Sustainer and Spaces, so all three can share one `../aura`).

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

CI does the same on every pull request, and validates the built plugin with
clap-validator on Linux and on both architectures of the macOS bundle. It skips
two validator tests, `preset-discovery-crawl` and `preset-discovery-load`: the
pinned clap-validator build deadlocks on any plugin with more than one built-in
preset (fixed upstream in free-audio/clap-validator 91ee840, not yet released).
`cargo test presets` lists every factory preset through the CLAP discovery
factory and loads each through `clap.preset-load` instead. Drop the skip when a
release has the fix. It also renders the faceplate with `tools/render-faceplate.sh`
(slint-viewer 1.18.1) and uploads the PNGs as the `faceplate-screenshots` artifact;
the Linux test job renders the states with the real oscillator and grain pictures, which a
Rust test writes first, as the `faceplate-live-screenshots` artifact.

## Linux editor

The editor is wrapped in a small guard (`src/first_frame.rs`, the same as
Sustainer's and Spaces'), because the baseview version under the pinned AURA
can leave a newly opened editor blank in REAPER. `cargo test` lists its X11
tests as ignored, because they need an X server. CI runs them under Xvfb;
locally:

```bash
xvfb-run -a cargo test --features clap first_frame -- --ignored
```

## macOS

CI builds a universal (Apple Silicon and Intel) `Stratum.clap` on every run and
uploads it as the `Stratum-macos-universal` artifact. To build it on a Mac
(Rust with both Apple targets, cargo-aura and AURA at `../aura` as above, plus
the Xcode command line tools):

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
tools/package-macos.sh /tmp/stratum-mac   # writes /tmp/stratum-mac/Stratum.clap
```

The bundle is ad-hoc signed and not notarized by Apple, so macOS quarantines a
downloaded copy. To clear that after copying it to
`~/Library/Audio/Plug-Ins/CLAP`:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/Stratum.clap
```

## Downloads

Compiled builds are available on Gumroad: <https://clisten4.gumroad.com>. The
source is here, under GPL-3.0-or-later.

The `Release build` workflow (`.github/workflows/release.yml`, run by hand or on
a `v*` tag) builds the Linux x86_64 and universal macOS `Stratum.clap` zips
plus `SHA256SUMS` and keeps them as workflow artifacts for 90 days.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
