# am-studio

A desktop player/editor for **Alight Motion** presets, written in Rust.

The point of the project is interoperability: read the `.xml` / `.alight` files
that the app produces, and play them with the same timing, easing and layer
semantics — without shipping any of Alight Motion's code, shaders or assets.

```
am-studio/
├── crates/am-core      scene model: easing curves, keyframes, layers
├── crates/am-import    scene XML + project package (.alight / zip) reader
├── crates/am-cli       headless inspector: inspect / package / sample / ease
├── crates/am-studio    GPUI desktop app
└── data/effects.json   parameter catalogue for the 315 built-in effects
```

## Status

| Part | State |
| --- | --- |
| Easing curves (8 kinds, bit-compatible formulas) | done, tested |
| Keyframe sampling (layer-normalized `t`) | done, tested |
| Scene XML parsing (layers, transforms, effects, text, gradients) | done, tested |
| Project package reading + media relink by SHA-1 | done, tested |
| Effect parameter catalogue (315 effects, 2862 params) | generated |
| Headless CLI | done |
| GPUI app | window, playback, layer painting |
| Effect renderer (WGSL) | not started |
| Export | not started |

## Using the CLI

```bash
cargo run -p am-cli -- inspect testdata/synthetic-preset.xml
cargo run -p am-cli -- package testdata/synthetic-package.alight
cargo run -p am-cli -- sample  testdata/synthetic-preset.xml 1500
cargo run -p am-cli -- ease    "cubicBezier 0.42 0.0 0.58 1.0"
```

The app:

```bash
cargo run -p am-studio -- testdata/synthetic-package.alight
```

Keys: Space play/pause · ←/→ one frame · Home/End · R restart.

`testdata/` holds a hand-written synthetic scene, not an exported preset: it
covers the features this crate claims to support (keyframed transforms, a
group, a gradient, text, a media fill, an effect with keyframes) so the output
of `inspect` and `sample` can be checked against known values. Real presets are
not committed here.

`inspect` prints the scene header, media table, every layer with its time window
and effect stack, and how often each effect is used — which is the fastest way to
see whether a downloaded preset will play.

`package` additionally reports how much of the referenced media the archive
actually contains, so a preset that will show empty placeholders is obvious
before importing it.

## What is implemented from the real app

The easing formulas are transcriptions of the app's own classes
(`com.alightcreative.app.motion.easing.*`), including the Newton-Raphson
bezier solver and its iteration budget, the bounce/elastic/cyclic/random
curves, and the `local` / `reverse` serialized prefixes.

Time semantics that are easy to get wrong and are handled here:

* `totalTime` is milliseconds, `fps` is a string that may be `29.97`.
* A keyframe's `t` is **normalized to its own layer's `[startTime, endTime]`**,
  not to the scene. Layers are offset in time by their own window.
* Keyframes may be out of order and may sit outside 0..1 (`t="-0.09"`); they are
  sorted on import and extrapolate/hold at the ends.
* Colors are `#AARRGGBB`, not `#RRGGBBAA`.
* `<media>` refs are `am-internal:///<sha1>`; the bytes live in the package zip
  and are matched by that hash, which is also the app's cache key.

## Not implemented

* Rendering the 269 shader-based effects. Their GLSL is proprietary; the plan is
  to reimplement the popular ones (shake2, swing2, oscillate3, blurs, chromatic
  split, transforms) in WGSL against the parameter catalogue in `data/`.
* The 38 JS-scripted effects (`AM.simplexNoise`, `AM.log`, `AM.triangle`), which
  would need a small script host.
* Alight Cloud share-link resolution. The share page only exposes a thumbnail;
  the package itself requires the app's authenticated API, so the workflow is
  "download the package, then open it here".
