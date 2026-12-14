# Stratum plan: a wavetable and granular synth

A phased plan for Stratum, Paul's next plugin: a CLAP synth on the same stack as Sustainer and Spaces, in black, grey and red, with a describe-a-sound feature that writes into a validated parameter schema. Updated with Paul's decisions of Dec 10.

**The short version:**
Build it on AURA and Slint like the pedals, as a CLAP instrument. Write a fresh engine that studies Vital's design and uses none of its code. Go wavetable first, then granular, then the mod matrix. Make the AI a validated JSON patch loop that keeps the model out of the plugin process. Stratum is the name, the look is black and grey with red LEDs, and the first faceplate mockup waits for Paul's sign-off.

## Decisions from Paul

| Topic | Decision |
|---|---|
| Name | Stratum. The crate, bundle and CLAP ID follow it (proposed CLAP ID net.clisten4.stratum). |
| Look | Black and grey, metallic and futuristic, with red LED highlights. It replaces the navy and orange of Spaces. The first faceplate mockup waits for Paul's sign-off. |
| AI | Sending the description text and the parameter schema to an online AI API is fine. No audio and no project data are sent. |
| Samples | Yes, load your own samples for the granular engine. |
| Formats | CLAP only for now. MPE is deferred, along with AU and VST3. |
| Effects | Basic: reverb and delay only, for now. Ideas from Spaces' reverb can be reused. |
| Factory presets | Not answered. Default: the factory makes a small starter set that Paul can replace later. |

## What I confirmed in your repos

| Area | What the repos use |
|---|---|
| Language | Rust, edition 2024, GPL-3.0-or-later. Each plugin is a standalone crate (cdylib plus lib). |
| Framework | AURA (LX-Audiolabs/aura), pinned to commit 1e7a78a. It is not nih-plug. Params, state and presets come from AURA's PluginLogic trait. |
| GUI | Slint, pinned at =1.18.1, drawn with AURA's FemtoVG/wgpu backend through baseview. Linux has a first-frame guard for REAPER. |
| Formats | CLAP only, built with cargo aura. AURA has vst3 and lv2 feature flags, but neither pedal builds or validates them. AU is not done. |
| CI | GitHub Actions. Linux: build, clippy, cargo test, an Xvfb test and clap-validator. macOS: a universal arm64 plus x86_64 bundle, ad-hoc signed, validated on both slices. The release workflow runs only on a v* tag that Paul pushes. |
| Faceplate | Slint files (ui/main.slint, ui/widgets.slint) with procedural knobs and LEDs. The one bitmap is a seeded metal texture made by tools/enclosure_texture.py. CI renders the faceplate with slint-viewer and the PNG goes in the README. |
| Look | Spaces: navy chassis #0b1424, pale steel lettering, orange LEDs #ff8a1e, 600 x 800. Sustainer: rusted steel, 700 x 900. |
| Presets | None shipped yet in either pedal. AURA supports factory presets (id and value pairs that CLAP hosts list) and extra #[persist] fields in the state blob. |
| Process | A vision.md per repo: the sound is Paul's, saved-project IDs never change, the audio thread is real-time safe, new dependencies need Paul, and tests use generated signals and a counting allocator. |

AURA already has most of what a synth needs: an Instrument plugin category, note events with per-note expressions, a NoteVoiceTable, and an 8-voice smoke-synth example. Its aura-dsp crate has a wavetable oscillator, an 8-voice unison oscillator, a granular engine (up to 64 grains), a mod matrix, voice management, SVF and Moog-ladder filters, chorus and reverb.

I read these files but did not run them. The AURA wavetable is one cycle with linear interpolation and no band-limited mipmaps, and its mod matrix is a fixed 8 by 8. Your vision files already warn that some AURA helpers allocate on the audio thread. So, as with Spaces, the plan writes the core DSP in the synth's own repo and borrows only small parts that pass a real-time audit.

## Vision and character

A synth that treats a wavetable frame and a grain as the same kind of thing: a small slice of sound. Slide through frames for the classic morph, or scatter grains across a sample or across frames for clouds. The sound aims for clear and dense, with a black, grey and red-LED machine feel, a darker cousin of Spaces.

Granular is not a bolt-on effect. Each of the two oscillator slots is a wavetable or a granular source, and a granular source reads either a sample or the wavetable itself. The signature move is frame spray: grains pick frames at random around a set position, which gives a shimmering morph that neither engine makes alone.

- **Name:** Stratum, decided by Paul. It fits the layers of wavetable frames and layers of grains.
- **Naming check:** Check trademarks before the name goes into a release. “CLAP” is also the name of an audio-text model, so keep that word out of any feature title.

## Sound engine

(Signal-flow diagram: see the Mermaid source below.)

### Wavetable oscillators

- Tables are 2048-sample frames, up to 256 frames each. A frame position control morphs between neighbouring frames by interpolation.
- Band-limited mipmaps: each frame is stored in octave-spaced copies with the harmonics above Nyquist removed, built with an FFT when a table loads (in init or on the loader thread, never in process). The oscillator picks the copy for the note's pitch, so high notes do not alias.
- Warp modes, to start with six of Vital's families built our own way: bend, sync, formant shift, phase or frequency modulation from the other oscillator, quantize, and a spectral stretch. More come later.
- Factory tables are generated in code (harmonic sweeps, vowels, bells, noise-to-tone), so there are no audio files in the repo and no licence questions.
- Wavetable import: a WAV file split into 2048-sample frames. It needs a WAV reader, which is a new dependency for Paul to approve.

### Granular engine

| Control | What it does |
|---|---|
| Source | The oscillator's wavetable (a long read over its frames) or a loaded sample. |
| Size | Grain length, about 5 to 500 ms. |
| Density | Grains per second, or an overlap amount. |
| Position | Where in the source the grains start. In wavetable mode this is the frame. |
| Spray | Random scatter of position, plus a frame spray in wavetable mode. |
| Pitch | Grain pitch, following the keyboard, plus scatter in cents. |
| Window | Hann, Gaussian, Tukey or a short percussive shape. |
| Freeze | Stops the read position so a moment of the source turns into a held cloud. |

Each voice has its own grain scheduler and a preallocated pool of 32 grains, so the worst case is 16 voices times 32 grains. Samples load on a worker thread and swap in atomically, so the audio thread never reads from disk or allocates.

### Filters, modulation, effects and voices

- Two filters in series or parallel: a state-variable filter (low, high, band, notch) and a ladder-style low pass, each with drive.
- Three envelopes (amp, filter and a free one) and three LFOs with drawable shapes, plus random, velocity, key, mod wheel, aftertouch and four macros.
- A 16-slot mod matrix whose slots are normal parameters, so hosts can automate them and saved projects keep working.
- Effects: a basic section with reverb and delay only, as Paul decided (there is no chorus or drive for now). Spaces' FDN ideas can be reused, but the Spaces code lives in another repo. Copying a few files across (both are GPL-3.0-or-later) is simpler than a shared crate, and it is Paul's call.
- 16 voices, mono and legato modes, unison of 1 to 8 voices with detune and stereo spread.
- MPE is deferred by Paul's decision. AURA exposes per-note expressions, so it should be possible later, but nothing is verified.

### Signal flow as Mermaid

```
flowchart LR
  MIDI[MIDI notes] --> ALLOC[Voice allocator, 16 voices]
  subgraph VOICE[Per voice]
    OSCA[Osc A: wavetable or granular] --> MIX[Voice mix]
    OSCB[Osc B: wavetable or granular] --> MIX
    SUB[Sub + noise] --> MIX
    MIX --> F1[Filter 1] --> F2[Filter 2] --> AMP[Amp env + pan]
  end
  ALLOC --> VOICE
  SAMPLE[Sample buffer] --> OSCA
  AMP --> FX[Reverb and delay]
  FX --> OUT[Master out]
  MOD[Mod sources: 3 env, 3 LFO, random, velocity, key, wheel, macros] -.-> OSCA
  MOD -.-> F1
  MOD -.-> AMP
```

## Using Vital as a reference

Vital's source is licensed under GPLv3. Copying or porting its code would put the synth under the GPL as a derivative work, and Vital's README adds rules: no use of the name or its web services, and no redistributing its free presets. This plan studies Vital's design from its user manual and website and writes everything fresh, in Rust.

Your plugins are already GPL-3.0-or-later, so a GPL result would not break your licence. Copied code would still be Vital's work to credit, and its README rules would apply. Writing fresh also matches the rule in your Spaces vision.md: no copied algorithms or presets, only public techniques tuned by Paul's ears.

| Vital idea | What we take |
|---|---|
| Wavetable view | Show the frame stack in 3D, with a 2D and a spectrum view. |
| Spectral and wave warps | A short list of warp families, each with one clear control. |
| Drag-and-drop modulation | Drag a source onto a knob and see a live preview ring before committing. |
| Text to wavetable | Vital sends text to a web service. We do not touch that service. Our AI works on the synth's own parameters instead. |
| Per-connection stereo and remap | A later idea, after the basic matrix works. |

## The AI describe-a-sound feature

The goal: type “warm evolving pad with a glassy shimmer” and the synth sets itself up. The hard part is not the model. It is doing it safely inside a plugin that must never block, and keeping the result valid.

| Option | How it works | Good | Costs |
|---|---|---|---|
| A. LLM to parameter JSON | A model gets the parameter schema and the text, and returns a patch. The plugin clamps every value to its range and drops unknown keys. | Handles any description. Can set modulation too. | Needs a model: an API (key, network, cost, privacy) or a local one. Output quality varies and needs tests. |
| B. Retrieval over tagged presets | Presets carry tags. The text is matched to the nearest presets by keywords or text embeddings. Optional small tweaks on top. | Works offline, instant, always valid, easy to test. | Only as good as the library. Cannot invent a sound. |
| C. Audio-embedding refinement | Render candidate patches, score them against the text with a text-audio model such as LAION-CLAP, and keep the best or nudge parameters. | Judges what it sounds like, not only what the numbers say. | Heavy: a large model, Python or an inference runtime, slow. Offline tooling, not in the plugin. |

### How it fits inside a plugin

- Nothing network-related runs on the audio thread, or in the plugin at all. The plugin only parses and applies a small JSON patch.
- Model calls happen in a companion helper, a separate small program built in the same repo but not linked into the plugin. The plugin talks to it with a short request and a timeout, and shows “working…” until it answers or gives up.
- A patch is applied the way a preset load is: validated first, then parameters set with smoothing so there are no clicks, and one undo step back to the previous sound.
- API keys stay with the helper (an environment variable or the system keychain), never in a project, a preset or the plugin state, since projects get shared. Only the description text and the schema leave the machine. No audio and no project data are sent.
- Offline or no key: the same box falls back to retrieval (option B) and says so. A local model through Ollama or llama.cpp is the private route. Both can force JSON that matches a schema.
- Tests never call a model. They replay recorded model replies and check that every one validates and that bad replies are rejected safely.
(AI request flow: plugin UI -> plugin core -> companion helper -> model; the reply is validated, clamped and applied with smoothing and one undo step.)

### Recommended order

- Start with the schema and a copy-and-paste loop. The plugin exports a ready-made prompt (schema plus the closest presets) to the clipboard. You paste it into any chat model, then paste the returned JSON back. There is no network, key or helper yet, and it proves that the schema and validation work.
- Add retrieval over the factory presets, so the box works offline from the first release of the feature.
- Add the companion helper that makes the model call for you, through an online AI API (Paul is fine with sending the description and schema) with a local model as the offline option, and the retrieved presets as examples. This is the main feature.
- Maybe add embedding refinement as an offline tool, only if the first three are not close enough. It is the most expensive step and the least certain.

## Preset format and parameter schema

Every control is a normal AURA parameter with a stable numeric ID, as in your pedals, and also a stable text key such as osc_a.wt_pos. IDs are grouped by block (Osc A from 100, granular from 200, filters from 300) and a retired ID is never reused. A test pins every ID, range and default, as the pedals do. The schema below is generated from that parameter table, so the AI and the plugin cannot drift apart.

```
{
  "schema_version": 1,
  "params": [
    { "key": "osc_a.wt_pos", "id": 110, "type": "float", "min": 0.0, "max": 1.0,
      "default": 0.0, "tags": ["timbre", "morph"],
      "desc": "Position through the wavetable frames. 0 is the first frame, 1 the last." },
    { "key": "osc_a.warp_mode", "id": 112, "type": "choice",
      "choices": ["off", "bend", "sync", "formant", "fm", "quantize", "spectral"], "default": "off" },
    { "key": "filt1.cutoff", "id": 300, "type": "float", "min": 20.0, "max": 20000.0,
      "scale": "log", "unit": "Hz", "default": 8000.0 },
    { "key": "gran_a.density", "id": 220, "type": "float", "min": 1.0, "max": 200.0,
      "scale": "log", "unit": "grains/s", "default": 20.0 }
  ],
  "mod_sources": ["env2", "lfo1", "lfo2", "velocity", "key", "wheel", "random", "macro1"],
  "mod_slots": 16
}
```

A preset is a small JSON patch: names and tags, parameter values by key, modulation slots and optional AI provenance. It is human-readable, so it can be reviewed in a pull request and used by the retrieval index. A build step turns factory patches into AURA factory presets, so hosts list them. Wavetables and samples are separate payloads, referenced by a factory name or embedded in the plugin state.

```
{
  "format": "stratum-patch",
  "format_version": 1,
  "name": "Slow Glass Pad",
  "tags": ["pad", "warm", "evolving", "soft"],
  "author": "ai",
  "params": {
    "osc_a.wavetable": "factory:glass-harmonics",
    "osc_a.wt_pos": 0.35,
    "filt1.cutoff": 2400.0,
    "env1.attack": 0.9,
    "env1.release": 2.4,
    "gran_a.enabled": true,
    "gran_a.size_ms": 120.0,
    "gran_a.density": 18.0
  },
  "mod": [
    { "src": "lfo1", "dst": "osc_a.wt_pos", "amount": 0.25 },
    { "src": "velocity", "dst": "filt1.cutoff", "amount": 0.3 }
  ],
  "ai": { "prompt": "warm evolving pad with a glassy shimmer", "schema_version": 1 }
}
```

- Loading ignores unknown keys, clamps every value, converts choice names to indexes, and accepts at most 16 mod slots.
- The state blob carries any user wavetable or sample as a persist field with a size cap. Whether AURA's persist fields are comfortable with a few megabytes is not verified, and the first phase must check it.
- Factory preset names and tags are our own, with no third-party names, as in the Spaces vision.

## GUI and faceplate

Same toolchain as the pedals: Slint, the pinned version, procedural widgets and the generated metal texture. A synth needs far more on screen than a pedal, so the faceplate is landscape, about 1100 x 700, built from the same hull plates, seams, rivets and red LED value arcs, in brushed black and grey metal with a futuristic edge. The wavetable and grain displays are drawn as red LED screens. This replaces Spaces' navy and orange, and Paul signs off the look from a mockup PNG before it is final.

```
+----------------------------------------------------------------------+
|  STRATUM                                      [ describe a sound...  ] |
|----------------------------------------------------------------------|
|  OSC A  [wavetable 3D view]  |  OSC B  [wavetable 3D view]           |
|  pos  warp  unison  level    |  pos  warp  unison  level             |
|------------------------------+---------------------------------------|
|  GRAIN: size dens pos spray  |  FILTER 1 / 2:  cutoff res drive      |
|         pitch window FREEZE  |  ENV 1 / 2 / 3      LFO 1 / 2 / 3     |
|----------------------------------------------------------------------|
|  MOD MATRIX: source -> destination, amount (drag a source on a knob)  |
|----------------------------------------------------------------------|
|  FX: reverb delay                     MACROS 1-4        MASTER        |
+----------------------------------------------------------------------+
```

- The same process as before: CI renders the faceplate with slint-viewer, and Paul reviews the PNG before anything is merged. The look waits for Paul's sign-off.
- The host resizes the window as one piece, as on Sustainer PR 22, and the Linux first-frame guard is copied over.
- The describe-a-sound box sits on the top bar. Typing into a plugin window is the weakest point (see Risks), so the paste loop doubles as the fallback input.
- Drag-and-drop modulation and the 3D wavetable view are the most work in Slint and come after the engine is playable.

## Roadmap

### Phase 0: scaffold

- A new private repo with vision.md, the plan, README, GPL-3.0-or-later, and Cargo and AURA pins copied from Spaces.
- An Instrument plugin with a note port and stereo out, identity such as net.clisten4.stratum, and a first faceplate mockup PNG in black and grey metal with red LEDs, which Paul must sign off.
- CI mirroring Spaces: build, clippy, test, Xvfb, clap-validator on Linux and on both macOS slices, and the faceplate render job.
Done when: CI is green on both platforms, clap-validator passes for an instrument, the parameter-ID contract test exists, and a plain sine plays from MIDI in the dev host or in Bitwig.

### Phase 1: wavetable MVP

- Two wavetable oscillators with frame morph and band-limited mipmaps, a sub and noise, 16 voices, an amp envelope, one filter and master level.
- About 16 factory tables made in code and about 10 factory presets.
- Faceplate version 1 (black, grey, red LEDs) for Paul's sign-off.
Done when: tests show aliasing stays below a set limit on a sweeping saw (a proposed figure of minus 60 dB, for Paul to accept), frame morph and note on and off are click-free, output is always finite and bounded, process makes no heap allocations, and 16 voices fit a stated CPU budget. Paul has played it and likes the basic tone.

### Phase 2: granular

- The granular engine with size, density, position, spray, pitch, window and freeze, reading from the wavetable or from a loaded sample.
- Sample loading (wanted by Paul) on a worker thread with an atomic swap, and a capped buffer length. The WAV reader is a new dependency the factory asks about first.
- Factory presets that show off the hybrid, including frame spray.
Done when: tests show grain count follows density, windows overlap to a flat level, freeze holds the spectrum steady, loading a sample never glitches playing notes, and there are no allocations and no NaNs at the extremes. Paul has listened to clouds and approves the character.

### Phase 3: modulation, warps and effects

- A 16-slot mod matrix with 3 envelopes, 3 LFOs, random, velocity, key, wheel and macros, and drag-and-drop in the GUI.
- Six warp modes, unison, a second filter, and a basic reverb and delay.
- WAV wavetable import, once Paul approves the extra dependency.
Done when: modulation is smooth and automatable, a saved project reloads identically, parameter IDs and mod-slot layout are pinned by tests, and the CPU budget still holds with unison and effects on.

### Phase 4: AI describe-a-sound

- 4a: the schema export, the validator and the copy-and-paste loop.
- 4b: retrieval over tagged factory presets, working offline.
- 4c: the companion helper with an API or local model, and the faceplate describe box.
- 4d (optional): embedding refinement as an offline tool.
Done when: every recorded model reply either validates or is rejected without touching the synth, 30 test descriptions each land near their tagged preset family, nothing on the audio thread or in the plugin binary touches the network, and the offline fallback works with no key.

### Phase 5: polish and release

- A preset browser, favourites, a library of about 100 presets, and the wavetable and grain displays refined.
- The release workflow as on the pedals, so Paul pushes the tag.
- Later decisions, only if Paul wants them: AU or VST3, MPE and notarization. For now Stratum is CLAP only and MPE is deferred.
Done when: Paul has played it in his DAW for real work, the README shows the faceplate, and the release assets build and validate on both platforms.

## Risks

| Risk | What reduces it |
|---|---|
| Typing into a plugin window can fail in hosts that keep the keyboard for themselves | The paste loop and a clipboard button work without keystrokes. Test in Bitwig and REAPER early. |
| AURA is young, and only a small smoke-synth proves instruments | Phase 0 proves note input, voice info and state in clap-validator and a real host before the engine is built. |
| Audio-thread allocation or denormals in granular or reverb | A counting allocator test, fixed pools, and flushing tiny values to zero, as in Spaces. |
| CPU: 16 voices of unison, grains and effects | Per-phase CPU budgets, measured in CI with a benchmark, and a voice-count cap. |
| Aliasing and click quality can only be judged by ear in the end | Property tests plus a listening list for Paul in each pull request. Agents never claim a listening check passed. |
| The AI gives odd or harsh patches | Hard clamps, a loudness cap on applied patches, one-step undo, and recorded-reply tests. |
| A helper program that ships beside the plugin needs signing on macOS | Start with the paste loop. Decide on helper packaging and notarization with Paul before 4c. |
| Borrowing from Vital by accident | Written down in vision.md: no Vital code, presets, wavetables or names, and no calls to its web services. |

## Questions still open

- Look: does the first black, grey and red faceplate mockup (Phase 0) feel right? Is a landscape faceplate of about 1100 x 700 fine?
- AI provider: which online API should the helper call, and where should its key live (an environment variable or the system keychain)?
- New dependencies: sample loading needs a WAV reader and a file dialog. Each is a new dependency, so the factory will ask before adding it.
- Effects: copy Spaces' reverb parts into the Stratum repo, or write a small fresh reverb inspired by them? Either is fine under the GPL, so this is a convenience call.
- Factory presets: is the default of a small starter set made by the factory, replaced by yours later, still what you want?
- Later, not now: AU or VST3 and MPE, and whether to notarize the macOS build.

## Sources

The repo facts came from Paul's earlier plugin projects and the AURA commit 1e7a78a they pin. Nothing was run or built.
