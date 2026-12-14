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
# dark. Both oscillators' warps OFF at 0 % and their unison at 1 voice. Both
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
  "amp-attack": 0.1747, "amp-decay": 0.5753, "amp-sustain": 1, "amp-release": 0.3253,
  "level": 0.8, "meter-left": 0, "meter-right": 0, "meter-hold": 0,
  "osc-a-mode": 0, "osc-b-mode": 0,
  "osc-a-warp-mode": 0, "osc-a-warp": 0, "osc-a-unison": 0,
  "osc-b-warp-mode": 0, "osc-b-warp": 0, "osc-b-unison": 0,
  "grain-slot": 0, "grain-source": 0, "grain-size": 0.6505, "grain-density": 0.5654,
  "grain-position": 0, "grain-spray": 0, "grain-pitch": 0.5, "grain-window": 0, "frozen": false,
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
  "grain-source-name": "GLASS SWELL.WAV", "grain-note": "LOADING GLASS SWELL.WAV…"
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

for state in new-instance meter-filter granular-keys; do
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
