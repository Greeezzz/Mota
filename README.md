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
├── crates/am-render    wgpu effect renderer (gaussian blur so far)
├── crates/am-studio    GPUI desktop app + CPU compositor
└── data/effects.json   parameter catalogue for the 315 built-in effects
```

## Status

Where this is headed — the gaps, their real sizes, and the order to close them —
is in [`docs/ROADMAP.md`](docs/ROADMAP.md).

| Part | State |
| --- | --- |
| Easing curves (8 kinds, bit-compatible formulas) | done, tested |
| Keyframe sampling (layer-normalized `t`) | done, tested |
| Scene XML parsing (layers, transforms, effects, text, gradients) | done, tested |
| Project package reading + media relink by SHA-1 | done, tested |
| Effect parameter catalogue (315 effects, 2862 params) | generated |
| Headless CLI | done |
| Group/nested transforms | done, tested |
| GPU effect renderer (wgpu) | pixel effects are covered across the catalogue, tested |
| Transform effects (shake2, swing2, oscillate3, scaleassist, …) | 17 transcribed natively, tested |
| Backdrop effects | all 24 `blend-*`, plus `locallyApplied="false"` stack passes |
| Effect coverage | 269 of the 282 user-facing catalogue effects are acted on; the other 13 are the legacy v1 ids (`motionblur`, `oscillate`, `shake`, `spin`, `swing`, `zoomblur`), `star`, and the app's own test effects |
| Gradient fills (linear, radial, sweep) | done, tested |
| Clipping masks (`clippingMask`) | done, tested |
| Text (fonts, shaping, layout, drawn into the layer) | done, tested |
| Media decoding | images in-process, video frames through ffmpeg |
| Export | mp4, mov, mkv, webm, gif, png, mp3 and the scene XML |
| Editor | selection and handles, snapping, undo/redo, versions, keyframes, speed/freeze, clipping masks, markers, replace media, batch variants |

## Fonts

Presets name their fonts rather than shipping them, e.g.
`googlefonts?name=Shippori+Mincho&weight=400`. `crates/am-text` resolves that
from, in order: bytes embedded in the package, the local font cache
(`%LOCALAPPDATA%m-studioonts`, or `AM_FONT_DIR`), and the fonts installed on
the system.

Nothing downloads on its own. To fetch a missing font:

```
am-cli fonts get "Shippori Mincho"
```

and to see what a preset is missing:

```
am-cli fonts testdata/synthetic-preset.xml
```

The player prints the same list at load time.

Shaping, layout and glyph rasterising work:

```
am-cli text "the quick brown fox" 20 240 center
```

prints a wrapped, centred block as ASCII, and the player draws text inside the
layer, so effects apply to the letters.
The `subset=all` default is deliberate: Google serves a Latin-only face if you
do not ask for more, which renders CJK as tofu boxes.

## Rendering

Each frame is composited on the CPU in premultiplied alpha, then handed to GPUI
as one image. Layers that carry a supported effect are rasterised on their own,
pushed through the GPU, and stacked on top — so a layer-local blur never smears
what is underneath it.

Two kinds of effect are supported, and they take different paths:

- **Transform effects** — `shake2`, `swing2`, `oscillate3`, `scaleassist`. These
  are scripts in the original, not shaders: they move, turn or scale the layer
  before it is drawn. Transcribed into `am-core::transform_effects`.
- **Pixel effects** — `gaussian blur`, `brightness-contrast-2`, `posterize`,
  `invert`, `rgbsep`, `vignette`, `pixelate`, `hueshift`, `colortemperature`,
  `colorize`, `colortint`, `exposure`, `vibrance-saturation`, `rgb-gamma`,
  `highlight-shadow`, `threshold`, `sharpen`, `kaleidoscope`, `offset`. These are direct transcriptions of
  the GLSL in the app's own effect definitions, so a slider value means the same
  thing here: a blur strength of `0.6` gives the same radius, `posterize` band
  boundaries land in the same place, and `rgbsep` splits the same channel by the
  same distance. All six single-pass effects share one pipeline — they differ
  only in the fragment maths selected by a `kind` uniform — so the next one costs
  a shader `case` plus an enum variant.
- **Backdrop effects** — all 24 `blend-*`. These read the composite underneath
  the layer through a second texture binding, which is uploaded only when an
  effect in the chain asks for it. `blend-color-multiply` takes its own branch
  because it multiplies the whole premultiplied colour rather than blending
  `top` against `bot`. Effects marked `locallyApplied="false"` are the other
  half of the same idea: they run over the finished composite instead of their
  own layer, so an effect on a small corner square can reach the whole frame.

  Most of these are built for **premultiplied** colour (`invert` computes
  `alpha - channel`, brightness/contrast scales by `alpha`, `vignette` squares
  the premultiplied rgb), which is exactly what this pipeline stores, so nothing
  is converted at the boundary.

  `vignette` and `pixelate` measure from the layer's centre, so they also need to
  know where the layer sits on the canvas. The renderer passes the drawn
  polygon's bounding box as `layer_center` / `layer_size`. That is exact for an
  upright layer and an approximation for a rotated one — the original keeps the
  box in layer space and maps each sample through `acLayerToScreen`. Stated
  rather than hidden: for a diagonal layer the falloff is measured against the
  axis-aligned box.

Two implementation notes worth knowing:

- **Float intermediates.** The working textures are `Rgba16Float`, not 8-bit.
  Effect stacks multiply rounding error, and a soft tail or a thin glow quantises
  to nothing at 8 bits.
- **Vulkan only.** The wgpu build enables just the Vulkan backend. The DX12 one
  pulls in `gpu-allocator`, whose `windows` version range lets cargo bind it to a
  different copy of the `windows` crate than `wgpu-hal` uses — which fails to
  compile as soon as GPUI's own `windows` dependency is in the same tree.

The remaining ~310 effects, text shaping (text draws as a box), and export.

## The desktop app

On Windows, double-click `bikin-exe.bat`. It builds Mota, copies it to
`%LOCALAPPDATA%\Programs\Mota\Mota.exe` and puts a shortcut on the Desktop and
in the Start menu. Run it again after pulling new code. Video layers and export
need `ffmpeg.exe` and `ffprobe.exe`, either next to `Mota.exe` or on `PATH`;
importing a link uses the `curl` that ships with Windows.

Mota opens on the project list. A preset is imported once and kept in
`%APPDATA%\Mota\projects` with its media, and edits are saved as you go.
Removing a project moves it to `%APPDATA%\Mota\trash`.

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

Editing: Shift+click adds layers to the selection · drag the preview to move
them, scroll over it to scale · Ctrl+C / Ctrl+V copy and paste layers ·
Ctrl+Shift+V paste style (replaces what you tick) · H hide · Delete removes the
picked keyframe, or with none the selected layers · Ctrl+Z / Ctrl+Y undo, redo.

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

* Exact fidelity for every effect. Coverage is not the same as a match: some are
  approximations (the `boxblur` family runs on the gaussian, `palette-map`'s four
  custom palettes are left untouched), and the legacy v1 ids plus `star` have no
  renderer. `tools/effect_score.py` measures where a render departs from the
  app's own recording.
* A script host for the JS effects. The ones that matter (shake, swing,
  oscillate, …) are transcribed natively instead.
* Alight Cloud share-link resolution. The share page only exposes a thumbnail;
  the package itself requires the app's authenticated API, so the workflow is
  "download the package, then open it here".
