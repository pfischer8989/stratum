# Stratum — Vision

> Agents: read this before every change. If a change doesn't serve the purpose below, or crosses a line under "Escalate to Paul", stop and escalate instead of shipping it.

## Purpose

Stratum is Paul's **polyphonic wavetable and granular synth**. It is an instrument, built as a CLAP plugin on [AURA](https://github.com/LX-Audiolabs/aura) with a Slint UI. Paul plays it from MIDI in a DAW.

A wavetable frame and a grain are two kinds of the same thing: a slice of sound. Each of the two oscillator slots is a wavetable or a granular source. A granular source reads a sample or the wavetable itself, with a frame spray that scatters its grains across the frames. Later, a describe-a-sound AI feature turns a text description into a validated parameter patch.

It is a personal instrument. Its sound is Paul's call.

The work is carried out as small PRs, in the phases of [docs/stratum-plan.md](docs/stratum-plan.md).

**Today:** Phase 1 (the wavetable MVP) has begun. Each of 16 voices mixes two wavetable oscillators (Osc A and Osc B, with 16 factory tables), a sine sub an octave down and white noise, then shapes the mix with filter 1 (a state-variable filter with drive) and an ADSR amp envelope; Osc B, the sub and the noise start turned off. The faceplate drives all of these parameters, shows the chosen tables and filter 1's response on its screens, and meters the output. Ten wavetable factory presets, a starter set for Paul to replace, set them up from the host's preset browser. Voice stealing works: with all 16 voices in use, a new note takes over a released voice if there is one, or else the oldest held note. Paul signed off the faceplate mockup by merging its pull request on Dec 10, 2026. The controls that have a parameter are wired to it; the rest are placeholders for later phases. Phase 2 (granular) has begun: Osc A and Osc B can each play its wavetable as a cloud of grains, set by parameters in the granular block (IDs 200 to 299), which the faceplate's WAVETABLE and GRANULAR keys and its GRAIN section (including Frame Spray and Pitch Scatter knobs) drive; the GRAIN section's screen shows the grains playing; both start in wavetable mode, so every earlier sound is unchanged. Five more factory presets, also a starter set for Paul to replace, play granular clouds from the wavetables with frame spray. Each slot's grains can read a WAV sample loaded into it instead, decoded on a worker thread and swapped in without glitching the notes playing; the faceplate's LOAD key loads one, through the system's own file chooser. A project saves the samples its slots hold and reloads with them. A state loaded while the plugin is active (a host's preset or A/B switch, an undo of plugin state, or a host that restores a project after activating the plugin) brings its sample in within a frame while the faceplate is open; with the faceplate closed, the old sample keeps playing until the host next activates the plugin, because AURA 1e7a78a gives the plugin no hook after a state load, and closing that gap fully needs an AURA change. Phase 3 has begun with warps: each wavetable oscillator can bend the way it reads its cycle, Off, Bend, Sync, Formant, FM (phase modulation by the other oscillator's plain wave), Quantize or Spectral (a stretch of the wave's spectrum, made afresh in each voice), each with one amount (`src/warp.rs`). Both start off, so every earlier sound is unchanged; grains ignore the warp. The faceplate's WARP knob sets each oscillator's amount, and a click on the mode name above it steps its mode. Each wavetable oscillator can also play in unison: 1 to 8 copies of itself in each note, detuned and spread across the stereo field by fixed curves of how many there are (`src/synth.rs`), with their gains kept so more copies are not louder. The copies are inside the note, so the 16 voices and voice stealing are unchanged. Both slots start at one copy, which plays exactly as before, the same on both sides, so every earlier sound is unchanged; grains ignore the unison. The faceplate's UNISON knob sets each oscillator's copies. A Voice Mode chooses how notes share the voices: Poly, each note in a voice of its own, or Mono and Legato, one note at a time, the newest held, going back to the newest still held when it is let go; Mono starts the envelope again for each note, and Legato only changes the pitch while a note is held. It starts in Poly, so every earlier sound is unchanged; the faceplate's POLY, MONO and LEGATO keys set it. Filter 2, a ladder-style four-pole low pass with resonance and drive (`src/filter.rs`), plays after filter 1 (series) or beside it (parallel, the voice half of each). It starts off, out of the signal path and not run at all, so every earlier sound is unchanged; the faceplate's FILTER 2 keys, knobs and power LED drive it. The modulation sources (`src/modulation.rs`) are three envelopes (the amp envelope, and ENV 2 and ENV 3 of their own in each note), three LFOs with fixed shapes, a random value for each note, velocity, key, the mod wheel, aftertouch and four macros. Their settings are parameters, all at defaults the first fifteen factory presets keep, and the faceplate's ENV, LFO and MACROS controls drive them. A 16-slot mod matrix routes them (`src/mod_matrix.rs`): each slot's source, destination and amount are parameters (IDs 800 to 952), so hosts automate them and projects save them. A slot moves its destination along the destination's own range, by the source times the amount, in each voice by that voice's own envelopes, random value, velocity and key; the host still shows and automates the parameter's own value. The destinations are the oscillators' positions, warp amounts and levels, the grains' continuous settings, both filters' cutoff, resonance and drive, the sub's and the noise's levels, the three envelopes' times and sustains, and the LFOs' rates and depths, which every voice shares, so only the shared sources move them. Each destination glides to where the slots put it, across its whole range in no less than 1 ms, so it never clicks; each voice works out its moved values every 32 samples and goes between them linearly. Every slot starts empty, and with every slot empty the voices run exactly the code they ran before, so every sound is unchanged; the faceplate's MOD MATRIX edits the slots, and dragging a source's key onto a knob routes the source there. Each oscillator slot can also play a wavetable imported from a WAV file (`src/table_import.rs`): the plugin's own WAV reader mixes it to one channel and splits it into frames of 2,048 samples, at most 256 of them, kept at the file's own level, and the table is built on a worker thread and swapped in without a lock, a note playing it crossfading to it as to any change of table. Each slot's Table Source (Factory or Imported) chooses between its factory table and its imported one; it starts on Factory, and every factory preset sets it there, so every earlier sound is unchanged, and while no table is imported a slot plays its factory table either way. A project saves the tables its slots hold, and reloads with them, as it does samples. Each oscillator's FACTORY and IMPORTED keys choose its Table Source, its LOAD key imports a WAV wavetable through the system's file chooser, and its screen shows the imported wavetable when Table Source is Imported and one is loaded (and the factory table otherwise). Six more factory presets, again a starter set for Paul to replace, show off what Phase 3 has added so far: each warps an oscillator by a mode of its own (Bend, Quantize, Sync, Formant, FM and Spectral), and between them they play in unison, through filter 2 in series and in parallel, in Mono and in Legato, and route the envelopes, LFOs, random, velocity, key, the mod wheel, aftertouch and the macros through the mod matrix. They play both slots as wavetables and leave the delay and the reverb off; the fifteen presets before them are unchanged. After the voices and before the master level, a stereo delay (`src/delay.rs`), written here, and then a reverb (`src/reverb.rs`), a plate ported from Paul's earlier reverb plugin with a Size control added, play on the voices' mix (`src/effects.rs`): the delay has Time, Feedback, a Tone filter inside its feedback and Mix; the reverb has Size, Decay, a Tone shelf and Mix; and each has an On switch that fades it in and out. Both start off, with Mix at 0: off, an effect is not run at all, and at Mix 0 the dry sound passes through it to the bit, so every earlier sound, saved project and factory preset is unchanged. The faceplate's REVERB and DELAY knobs and power LEDs drive them. After the master level, a fixed output gain lifts every patch by the same 1.6 dB, the most the loudest measured case leaves room for, so the presets keep their balance: one note on the default patch peaks near −40 dBFS instead of −42, and on every factory preset an 8-note chord, or 16 notes with both oscillators at eight unison copies, stays under full scale at the default master Level (0.8); turning MASTER fully up adds up to about +1.9 dB (Paul's choice, Dec 2026). The hosted render tests (`src/hosted_render.rs`) check both and print the peaks.

The planned signal flow: MIDI notes → voice allocator (16 voices) → per voice [Osc A and Osc B (each wavetable or granular), sub and noise → mix → filter 1 → filter 2 → amp envelope and pan] → effects (reverb and delay only) → master out. Modulation sources (3 envelopes, 3 LFOs, random, velocity, key, wheel, macros) are routed by a 16-slot matrix.

## Inspiration, not imitation

- **Vital (by Matt Tytel, GPLv3) is a reference only**, for features and UX ideas. No Vital code, presets, wavetables or names are copied, and its web services (vital.audio and its subdomains) are never called.
- **No third-party trademarks or product names** in the plugin name, the UI, preset names, or docs outside a clearly labelled Inspiration section. This section is that section. `docs/stratum-plan.md` is a verbatim copy of Paul's approved plan and names its references as written.
- **Everything is written fresh** from public, textbook techniques.

## Principles

- **The sound is Paul's.** Agents never change how Stratum sounds or responds unless Paul asked for that change. Tests can prove a change is safe; only Paul's ears can prove it sounds right.
- **Saved projects keep working.** These are a contract with every saved project and automation lane:
  - parameter IDs, names, ranges, defaults, units and the order of choice lists;
  - the plugin's identity (see "Identity").

  They don't change without Paul's say. **A retired parameter ID is never reused.** Each parameter also has a stable text key, for the AI schema.
- **Real-time safe audio thread.** No allocation, locks, blocking I/O, logging or network in `process`. Output is always finite (no NaN or inf) and bounded. Size buffers in `init`/`reset`, never in `process`. Some AURA helpers allocate: audit each one before using it, and write it fresh here when it does.
- **Stay on AURA's happy path.** CLAP first, Slint UI only, AURA's `cargo aura` tooling. If AURA is the problem, escalate.
- **Small and boring beats clever.** Few dependencies, pinned versions.
- **Every change is tested.** CI builds the plugin, runs clippy and `cargo test`, and validates the built `.clap` on Linux and macOS. A behaviour change comes with a test for it.

## Testing plan

1. **Offline unit tests (CI, every PR).** `cargo test` with no audio device, DAW or network.
   - **Inputs.** Notes and signals are generated in code and deterministic. There are no audio fixture files.
   - **The instrument.**
     - Without notes, the output is silent.
     - A note-on produces sound, and a note-off releases it back to silence.
     - Voice stealing works when more notes are held than there are voices.
     - Notes starting, stopping and being stolen make no clicks.
   - **The audio thread.**
     - Output is finite and bounded across sample rates (44.1k–192k) and block sizes (1 to 4096).
     - `process` makes no heap allocations; a counting allocator in the test asserts this.
     - **CPU budgets.** CI times 16 voices playing every source through filter 1 at 48 kHz in a release build, and prints the share of one core they take. With both oscillator slots as wavetables at one unison copy, warped or not, through filter 2 too or not, the budget is **10 %**, and CI fails past 30 %. With both slots granular at their most grains (32 a note in each, 1024 in all), at one unison copy, the budget is **75 %**, and CI fails past 100 %: more than a whole core cannot play in real time. CI's shared runners measured 5 to 9 % for wavetables; for plain granular, earlier runs measured 47 to 71 % and later runs 70 to 98 % (Dec 2026). The heaviest unison patches may take more, as Paul decided ("if it uses more CPU because of a super intensive patch so be it"): with both wavetable slots at eight unison copies, through filter 2 too or not, the budget is **40 %**, and CI fails past 60 % (measured 22 to 31 %); with every mod slot routed, a heavy patch whose own worst-case budget Paul approved (Dec 2026), the budget is **40 %**, and CI fails past 60 % (measured 16 to 26 %); with both slots granular at their most grains and at eight unison copies, which grains ignore, the budget is **100 %**, and CI fails past 150 % (measured 72 to 98 %, against 70 to 98 % for plain granular in the same Dec 2026 runs). That heavy granular case is a regression guard timed on shared, noisy CI runners, checking that unison on granular slots stays close to the cost of plain granular: its fail line is set for runner noise, not as a real-time guarantee, and the rule that more than a whole core cannot play in real time belongs to the normal granular budget. So a dense cloud on all 16 voices takes about half a core to nearly a whole one; fewer voices or grains take less. The delay and the reverb run once on the mix, not in each voice, so they come within the same budgets: 16 voices of every source through both effects are timed against the 10 % wavetable budget, and the same at eight unison copies against the 40 % unison budget.
   - **Plugin contract.**
     - State round-trip via `aura-test`.
     - A parameter-ID contract test: kept IDs keep their name, range, default, unit and choice order, IDs are never duplicated, and retired IDs stay absent.
2. **Plugin validation (CI).** `clap-validator` runs headless on the built `.clap` on Linux and on both architectures of the universal macOS bundle. A check that can't run headless is skipped explicitly and listed, never silently.
3. **Manual listening checks (Paul only).** Paul builds, installs and plays Stratum in his DAW. Agents never claim a listening check passed; they list what Paul should listen for in the PR.

## In scope (now)

- The Phase 0 scaffold: these docs, the crate and build setup, CI, a plain test tone, and tests.
- The faceplate mockup, for Paul's sign-off: black and grey, metallic and futuristic, with red LED highlights.

The roadmap is in `docs/stratum-plan.md`: Phase 1 wavetable MVP, Phase 2 granular and samples, Phase 3 mod matrix, warps, and reverb plus delay, Phase 4 AI describe-a-sound, Phase 5 polish. Each later phase gets its own brief from Paul.

## Out of scope

- MPE, AU and VST3. The off-by-default `vst3` and `lv2` Cargo features mirror Spaces and stay unbuilt and unvalidated.
- Effects beyond reverb and delay.
- The repo is public. Releases, tags, announcements and making other repos public still escalate to Paul.

## Shipping rules (autonomous)

- Agents work on `fm/` branches and open PRs; they do not push to `main`.
- A PR may auto-merge when CI is green, the no-mistakes gate and review pass, and nothing under "Escalate to Paul" applies.
- **Merging is not releasing.** Paul builds, installs and plays Stratum himself. Agents never install the plugin or touch his DAW or machines.
- Agents read Paul's other repos only as references and never edit them. Files mirrored from Spaces are copied here.

## Escalate to Paul (never auto-merge)

- **ANY faceplate, look or character change:** colours, layout, texture, fonts, knob and LED style, the red-LED black-and-grey metallic direction, the mockup itself. Paul signs off every look change.
- **Sound or algorithm changes Paul didn't explicitly ask for**, including tuning defaults and ranges.
- **Anything that could break saved projects:**
  - parameter IDs, names, ranges, defaults, units or choice order;
  - reusing a retired ID;
  - changes to `bundle_id`, `clap_id`, names, category, vendor or bus layouts.
- **New dependencies** beyond small, well-known crates. Sample loading's WAV reader and file dialog, wavetable import, an HTTP client, a JSON schema crate and any FFT crate are each a new dependency that needs Paul's yes first.
- **ANY network code:** the AI API call, the companion helper, telemetry, update checks. Phase 0 has none, and nothing touching the network may be added without Paul's approval of the design. No network on the audio thread, ever. API keys never go in the repo, a project, a preset or plugin state.
- **Public:** The repo is public. Releases, tags, announcements and making other repos public still escalate to Paul. So do running the release workflow for a release, publishing artifacts outside CI, and sharing the plugin binaries.
- AURA or Slint version bumps, switching framework or format, or adding AU, VST3 or MPE.
- Changes to how the plugin is built or installed (`Cargo.toml` dependency sources, `aura.toml`, `agal.toml`, `build.rs`) beyond what CI needs or the plan lists.
- License changes, Apple Developer ID signing and notarization.
- **Adding latency** Paul hasn't agreed to. Instruments report latency 0 unless Paul says otherwise.
- A change that conflicts with this vision, or an agent that's stuck.

## Identity

The plugin's identity. It is part of the saved-project contract above and changes only with Paul's say.

- Plugin name "Stratum"; the installed bundle is `Stratum.clap`.
- `clap_id` `net.clisten4.stratum`. The macOS bundle's `CFBundleIdentifier` is the same string.
- `bundle_id` and crate name `stratum-aura`.
- Vendor "cListen4" (`aura.toml` vendor id `clisten4`).
- Category Instrument; a note input port (MIDI notes), stereo audio out and no audio input.
