#!/usr/bin/env bash
# Render the Stratum faceplate (ui/main.slint) to PNG screenshots, headless.
#
# Uses `slint-viewer --screenshot` from the Slint release that matches the
# pinned Slint version (1.18.1), with AURA's bundled fonts, so the images are
# real renders of the faceplate source. CI runs this and uploads the PNGs as
# the `faceplate-screenshots` artifact.
#
# Usage: tools/render-faceplate.sh <out-dir> [aura-dir] [states-dir]
#   aura-dir defaults to ../aura next to this repository.
#   states-dir: more states to render, each <name>.json as
#   faceplate-<name>.png and @2x. The plugin's editor draws the oscillator
#   screens from its factory tables, and the grain screen from the grains the
#   engine plays, which slint-viewer cannot run, so CI writes states with the
#   real pictures from a Rust test first:
#     FACEPLATE_STATES=<states-dir> cargo test --features clap faceplate_states -- --ignored
#   SLINT_VIEWER overrides the viewer binary (default: slint-viewer on PATH).
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: tools/render-faceplate.sh <out-dir> [aura-dir] [states-dir]}"
# Absolute: slint resolves a relative -I against the importing .slint file.
aura="$(cd "${2:-$repo/../aura}" && pwd)"
extra="${3:-}"
fonts="$aura/crates/aura-build/fonts"
viewer="${SLINT_VIEWER:-slint-viewer}"

test -f "$fonts/NotoSans-Regular.ttf" || { echo "AURA fonts not found in $fonts" >&2; exit 1; }
mkdir -p "$out"
states="$(mktemp -d)"
trap 'rm -rf "$states"' EXIT

# The signed-off mockup: every control at its default in ui/main.slint.
echo '{}' > "$states/fresh.json"

# Level turned down and FREEZE lit.
echo '{ "level": 0.35, "frozen": true }' > "$states/frozen.json"

# A new plugin instance: the wired controls at their parameters' defaults
# (src/lib.rs), as knob positions. Attack 5 ms, Decay 200 ms and Release 20 ms
# on their 1 ms to 10 s log ranges, the filter open at 20 kHz, and the meter
# dark. Both oscillators' warps OFF at 0 % and their unison at 1 voice. Filter
# 2, the reverb and the delay switched off, their LEDs dark, filter 2 open at
# 20 kHz. ENV 1 and LFO 1 shown, the LFO a sine at 1 Hz on its 0.01 to 50 Hz
# log range at full depth. The reverb's size at the middle and its decay 2 s
# on its 0.3 to 12 s log range; the delay's time 375 ms on its 10 to 1000 ms
# log range and its feedback 35 % of its 0 to 95 % range. The macros at 0, no
# mod slot used, and POLY. Both
# oscillators on WAVETABLE, so the GRAIN section's LED is dark; it
# shows Osc A, its grains 100 ms long on the 5 to 500 ms log range and 20 a
# second on the 1 to 200 log range, the pitch at 0 st, and no grains. The
# oscillator and grain screens keep their stand-in pictures, and the tables
# those stand for; faceplate-live-new-instance.png (see states-dir) shows the
# real ones.
cat > "$states/new-instance.json" <<'JSON'
{
  "osc-a-position": 0, "osc-a-level": 0.8, "osc-b-position": 0, "osc-b-level": 0,
  "sub-level": 0, "noise-level": 0,
  "filter-1-type": 0, "filter-1-cutoff": 1, "filter-1-resonance": 0, "filter-1-drive": 0,
  "envelope": 0, "env-attack": 0.1747, "env-decay": 0.5753, "env-sustain": 1, "env-release": 0.3253,
  "filter-2-routing": 0, "filter-2-cutoff": 1, "filter-2-resonance": 0, "filter-2-drive": 0, "filter-2-on": false,
  "lfo": 0, "lfo-rate": 0.5407, "lfo-depth": 1, "lfo-phase": 0, "lfo-shape": 0,
  "macro-1": 0, "macro-2": 0, "macro-3": 0, "macro-4": 0,
  "reverb-size": 0.5, "reverb-decay": 0.5143, "reverb-tone": 0.5, "reverb-mix": 0, "reverb-on": false,
  "delay-time": 0.787, "delay-feedback": 0.3684, "delay-tone": 0.5, "delay-mix": 0, "delay-on": false,
  "voice-mode": 0, "mod-slots": [],
  "level": 0.8, "meter-left": 0, "meter-right": 0, "meter-hold": 0,
  "osc-a-mode": 0, "osc-b-mode": 0,
  "osc-a-table-source": 0, "osc-b-table-source": 0,
  "osc-a-warp-mode": 0, "osc-a-warp": 0, "osc-a-unison": 0,
  "osc-b-warp-mode": 0, "osc-b-warp": 0, "osc-b-unison": 0,
  "grain-slot": 0, "grain-source": 0, "grain-size": 0.6505, "grain-density": 0.5654,
  "grain-position": 0, "grain-spray": 0, "grain-frame-spray": 0, "grain-pitch": 0.5, "grain-scatter": 0, "grain-window": 0, "frozen": false,
  "grain-granular": false, "grains": [], "grain-head": -1, "grain-spread": 0, "grain-count": 0,
  "grain-source-name": "SINE TO SQUARE", "grain-note": "OSC A IS IN WAVETABLE MODE"
}
JSON

# The granular controls lit: both oscillators on GRANULAR, the GRAIN section
# on Osc A reading a loaded sample, FREEZE on, and the line under the grain
# screen as it reads while a sample loads. The screen keeps its stand-in
# pictures; faceplate-live-granular.png and faceplate-live-sample-frozen.png
# (see states-dir) show real ones.
cat > "$states/granular-keys.json" <<'JSON'
{
  "osc-a-mode": 1, "osc-b-mode": 1, "grain-slot": 0, "grain-source": 1, "frozen": true,
  "grain-frame-spray": 0.45, "grain-scatter": 0.25,
  "grain-source-name": "GLASS SWELL.WAV", "grain-note": "LOADING GLASS SWELL.WAV…"
}
JSON

# Imported wavetable controls: Osc A set to IMPORTED with a custom table name
# and frame count, Osc B set to IMPORTED with no table loaded yet.
cat > "$states/imported-table.json" <<'JSON'
{
  "osc-a-table-source": 1, "osc-a-table-name": "HARMONIC GLASS.WAV", "osc-a-frames": 16,
  "osc-b-table-source": 1, "osc-b-table-note": "NO TABLE IMPORTED: PLAYING FACTORY"
}
JSON

# The live screens slint-viewer can draw on its own: filter 1 as a driven,
# resonant band pass, and the meter lit near 0 dB with its peak hold above.
cat > "$states/meter-filter.json" <<'JSON'
{
  "filter-1-type": 2, "filter-1-cutoff": 0.5, "filter-1-resonance": 0.8, "filter-1-drive": 0.6,
  "meter-left": 0.84, "meter-right": 0.84, "meter-hold": 0.9
}
JSON

# Osc A on SPECTRAL at 70 % in 8-voice unison and Osc B on SYNC at 45 % in
# 3-voice unison.
cat > "$states/warp-unison.json" <<'JSON'
{
  "osc-a-warp-mode": 6, "osc-a-warp": 0.7, "osc-a-unison": 1,
  "osc-b-warp-mode": 2, "osc-b-warp": 0.45, "osc-b-unison": 0.2857
}
JSON

# Modulation: ENV 2 shown with a slow attack and low sustain, LFO 2 shown as
# a falling saw at 4 Hz moved on a quarter cycle, the macros up, twelve mod
# slots routed, filter 2 on in parallel as a resonant 2.4 kHz low pass, and
# LEGATO.
cat > "$states/modulation.json" <<'JSON'
{
  "envelope": 1, "env-attack": 0.6, "env-decay": 0.7, "env-sustain": 0.3, "env-release": 0.8,
  "lfo": 1, "lfo-rate": 0.7035, "lfo-depth": 0.8, "lfo-phase": 0.25, "lfo-shape": 3,
  "macro-1": 0.7, "macro-2": 0.25, "macro-3": 0.5, "macro-4": 0.1,
  "filter-2-on": true, "filter-2-routing": 1, "filter-2-cutoff": 0.6931, "filter-2-resonance": 0.65,
  "filter-2-drive": 0.4, "voice-mode": 2,
  "mod-slots": [
    { "source": 5, "destination": 24, "amount": 0.45 },
    { "source": 2, "destination": 2, "amount": 0.6 },
    { "source": 12, "destination": 4, "amount": -0.4 },
    { "source": 8, "destination": 21, "amount": 0.3 },
    { "source": 10, "destination": 44, "amount": 0.8 },
    { "source": 3, "destination": 25, "amount": -0.55 },
    { "source": 4, "destination": 1, "amount": 0.2 },
    { "source": 6, "destination": 17, "amount": 0.35 },
    { "source": 7, "destination": 12, "amount": 0.1 },
    { "source": 9, "destination": 26, "amount": -0.25 },
    { "source": 11, "destination": 3, "amount": 0.5 },
    { "source": 13, "destination": 36, "amount": 1 }
  ]
}
JSON

# The effects: the reverb on, large and long (4 s) and darkened, the delay on
# at 250 ms with 50 % feedback; filter 2 off.
cat > "$states/effects.json" <<'JSON'
{
  "reverb-on": true, "reverb-size": 0.7, "reverb-decay": 0.7022, "reverb-tone": 0.35, "reverb-mix": 0.35,
  "delay-on": true, "delay-time": 0.699, "delay-feedback": 0.5263, "delay-tone": 0.6, "delay-mix": 0.25,
  "filter-2-on": false
}
JSON

for state in fresh frozen; do
  for scale in 1 2; do
    suffix=""
    if [ "$scale" = 2 ]; then suffix="@2x"; fi
    SLINT_SCALE_FACTOR="$scale" "$viewer" -I "$fonts" --style fluent \
      --load-data "$states/$state.json" \
      --screenshot "$out/faceplate-$state$suffix.png" \
      "$repo/ui/main.slint"
  done
done

for state in new-instance meter-filter granular-keys imported-table warp-unison modulation effects; do
  SLINT_SCALE_FACTOR=1 "$viewer" -I "$fonts" --style fluent \
    --load-data "$states/$state.json" \
    --screenshot "$out/faceplate-$state.png" \
    "$repo/ui/main.slint"
done

if [ -n "$extra" ]; then
  found=0
  for json in "$extra"/*.json; do
    [ -e "$json" ] || continue
    found=1
    state="$(basename "$json" .json)"
    for scale in 1 2; do
      suffix=""
      if [ "$scale" = 2 ]; then suffix="@2x"; fi
      SLINT_SCALE_FACTOR="$scale" "$viewer" -I "$fonts" --style fluent \
        --load-data "$json" \
        --screenshot "$out/faceplate-$state$suffix.png" \
        "$repo/ui/main.slint"
    done
  done
  test "$found" = 1 || { echo "no states (*.json) in $extra" >&2; exit 1; }
fi

# Resized editors. A host may set any size from 550x350 to 2200x1400
# (src/editor.rs): 50%, 150% and 200% of the 1100x700 design size, and a
# window of another shape, where the faceplate keeps its own shape with the
# chassis colour around it.
for size in 550x350 1650x1050 2200x1400 1000x900; do
  "$viewer" -I "$fonts" --style fluent --size "$size" \
    --load-data "$states/fresh.json" \
    --screenshot "$out/faceplate-$size.png" \
    "$repo/ui/main.slint"
done

ls -l "$out"
