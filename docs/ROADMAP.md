# Roadmap

Where this project is, what is missing, and the order to close the gaps in.

The numbers here come from `data/effects.json`, which is a parameter census of
the 315 effect definitions shipped in the app — not estimates. Re-run
`tools/extract_effects.py` if that catalogue ever needs refreshing.

## Where things stand

| Piece | State |
|---|---|
| Scene XML import | done — keyframed transforms, groups, text, media refs, effects |
| `.alight` package import | done — unzips, `manifest.txt` pairs hashes with file names, media found by hash or by name |
| Easing | done — the app's own 9 curves, including its bezier solver |
| Timeline semantics | done — keyframe `t` is a fraction of the layer's window, ms/fps handling |
| Player | done — GPUI window, play/pause, frame step |
| Transform effects | 17 transcribed natively, including `shake2`, `swing2`, `oscillate3`, `scaleassist`, `fade`, `randomdisplace` |
| Pixel effects | 269 of the 282 user-facing catalogue effects are acted on; missing are the legacy v1 ids (`motionblur`, `oscillate`, `shake`, `spin`, `swing`, `zoomblur`), `star` and the app's own test effects. Coverage is not fidelity: see the measurement section |
| Media decode | done — images in-process, video frames through ffmpeg |
| Backdrop (`comp`) effects | done — 24 `blend-*`, plus `locallyApplied="false"` stack passes |
| Text | font resolution, shaping, layout, rasterising, and drawn into the layer, so effects apply to it |
| Export | done — mp4, mov, mkv, webm, gif, png, mp3 and the scene XML, from the window or `am-studio <file> --export out.mp4` |
| Editor UI | done in the main — selection and handles, snapping, undo/redo, versions, keyframes, speed/freeze, clipping masks, markers, replace media, batch variants |

459 tests passing.

## The effect catalogue, measured

| Kind | Count |
|---|---|
| Single-pass shader | 210 |
| Multi-pass shader | 47 |
| Script (`AM.simplexNoise` etc.) | 38 |
| No shader, no script (procedural/structure) | 20 |
| **Total** | **315** |

Of those, **106 declare more than one texture input** — 24 `blend-*` effects
plus most distort/light effects take a second texture called `comp`, which is
the composite of everything below the layer. **151** are single-input
single-pass, which is exactly the shape the current pipeline already handles.

### Easing and fill mode, measured

Two conventions were decided by scoring rather than by eye, both against the
app's own recording of the sample preset at 720p:

* The curve belongs to the keyframe a segment **arrives** at (0.724) rather than
  the one it leaves (0.650). Default curve when a keyframe says nothing: linear.
* `mediaFillMode="fill"` crops to cover the box; the old code stretched every
  picture, which only bites when the media's shape differs from the layer's.

Both together moved the full 1080x1920 export from 0.654 to 0.877 correlation
against the app's own recording, with most of the middle of the clip above 0.95.
Export now runs 0.408 s/frame.

### The gap that matters most

The renderer draws one layer into its own buffer, runs the effect chain on it,
and stacks the result. That works because every effect implemented so far is
**layer-local**.

`blend-overlay`, `blend-lighten`, `displacemap`, `glow` and their friends are
not layer-local: `comp` is the backdrop, so the effect needs a second texture
while still writing only its own layer. That is a change to the pass plumbing,
not another shader `case`:

- a second `texture_2d` binding, twenty-fourth texture is the canvas-so-far
- the canvas must be readable while the layer is being composited, so the layer
  needs its own buffer and a copy of the backdrop (or a ping-pong pair)
- `com.alightcreative.effects.filter`-style stack effects (`locallyApplied="false"`)
  act on the composite itself, i.e. a post-process over the whole canvas

So the ordering below puts that plumbing **before** grinding through more
effects. Adding twenty single-input effects first would mean moving all of them.

## Milestones

Each one ends with something that can be demonstrated, not just compiled.

### M1 — Media decoding — done

Image layers draw their file; video layers draw the frame at the current time.
`crates/am-media` owns this: images decode in-process with `image`, video is
handed to a spawned `ffmpeg` one frame at a time.

The ceiling, stated plainly: each new video timestamp costs an ffmpeg
start-up (~100 ms in the test run), so a video layer is frame-accurate when
scrubbing and stepping, but not real-time at 30 fps. Replacing it with a
streaming decoder later does not change `MediaStore`'s API — `video_frame`
takes a time and returns a picture either way.

Known limits: audio is ignored, and `ffmpeg` must be on `PATH` or named by
`AM_FFMPEG`.

### M2 — Backdrop effects — done

The pass now binds a second texture: the canvas as it stands below the layer,
uploaded only when some effect in the chain asks for it. `locallyApplied="false"`
effects run afterwards, over the whole composite, which is what makes them stack
effects rather than layer effects.

All 24 `blend-*` modes are transcribed, including `blend-color-multiply`, which
does not fit the shared `top`/`bot` shape and got its own branch.

The distort family (`displacemap`, and the second texture in general) still
works through the same binding — nothing further is needed at the plumbing
level, only more `case`s.

Acceptance, as measured: `blend-darken` with a 200-grey layer over a 100-grey
backdrop reads 100, and a scene with the effect removed reads 200. A stack
effect on a corner square turns the canvas centre from 128 to 127.

### M3 — Effect tiers
Cheap wins first, ordered by (value × certainty) / cost.

- **Tier A — one texture, scalar params (151 available).** Done so far:
  `hueshift`, `colortemperature`, `colorize`, `colortint`, `exposure`,
  `vibrance-saturation`, `rgb-gamma`, `highlight-shadow`, `threshold`,
  `sharpen`, `kaleidoscope`, `offset`, `gradientmap`, `dissolve`, `dblur`,
  `zoomblur2`, `pixelate2`, `palette-map`. Tier A is done.

  `pixelate2` and the old `pixelate` share one shader body now: they differ only
  in whether the stretch is a scalar or a point, so the host resolves it and the
  WGSL has one implementation instead of two that can drift.

  `palette-map` implements the seven built-in retro palettes, transcribed from
  the original's shader and checked against it by a generator rather than by
  hand. The four *custom* palettes (6..9) take their colours from properties,
  and the effect uniform has no room for eight more colours, so those leave the
  layer untouched. That is a known gap, not a bug: inventing a palette would be
  a silent wrong answer. Closing it needs a second uniform buffer, which is not
  worth it until something asks for it.

  `dblur` and `zoomblur2` are loops rather than single taps, transcribed with
  the original's own sample count (`clamp(speed, 1.01, 100.01)`), which is why
  they cost more than the one-tap effects despite looking similar. `dissolve`
  keys its noise on the layer's *axis-aligned* size, as the original does, so
  the pattern does not turn with a rotated layer — the one place here where not
  using the oriented box is the faithful choice.
- **Keyframe time base — corrected.** `t` on a `<kf>` is **seconds since the
  layer's `startTime`**, not a fraction of `[startTime, endTime]`. The earlier
  reading was wrong, and it stayed invisible until a real 15 s preset was
  loaded: its keyframes, spread over 0..6 s, were clamped to their last value
  against a 0..1 axis, so every layer stood still and the whole preset rendered
  as one static frame. A trimmed layer keeps the keyframes it was authored
  with, which is why `t` routinely runs past `endTime` — a 232 ms layer in that
  preset carries keyframes out to 6 s, and it is the visible 232 ms that
  animates.

- **Intrinsic shapes — `.rect`.** Presets rarely carry a `<path>`; they name a
  built-in shape (`s=".rect"`) and give it `<property name="size">`. That size
  is a **half-extent**: `rect.xml` builds `[-w,-h] .. [w,h]`, so `540,960`
  covers a 1080x1920 canvas exactly. Without it every layer drew as a
  placeholder box a fifth of the frame wide. The other built-in shapes
  (`star`, `poly`, `roundrect`, ...) are JavaScript that returns a path; each
  needs its script written out as a native path before it can draw.

- **`motionblur4` — position group only.** The effect ships three shaders —
  position, scale and rotation — and runs the ones whose velocity is non-zero.
  Position is done: the renderer measures how far the layer moved in one frame
  (sampling the transform a frame back, since the curves are already
  interpolated), converts that to UV, and averages one tap per pixel of travel,
  clamped to 1.01..100.01 the way the original does. The scale and rotation
  groups are not implemented, so a layer that only spins or only zooms gets no
  blur. It is `locallyApplied="false"`, so each of a preset's uses is a
  full-canvas pass: a preview frame of the 19-use preset costs 2.8-7.3 s at
  405x720. `ponytail:` one pass per layer, no caching — batch or downscale the
  taps if the exporter ever needs this at speed.

- **`lift` — done.** `mix(comp * own alpha, own, fill)`: the backdrop enters the
  layer, weighted by the layer's coverage. `fill=0` on a full-canvas rect is a
  pass-through, which is how a preset grades the frame from a layer with no
  colour of its own. It is a stack effect, so the pass needs the backdrop as it
  was *before* the layer touched the canvas — a snapshot taken at the top of the
  layer, not the canvas after drawing.

- **Precompositions — done.** A `<scene>` nested inside an `<embedScene>` is a
  scene of its own: its attributes no longer overwrite the document's (a
  1080x1920 preset whose precomp was 1080x1080 came back as 1080x1080, taking
  fps, background and duration with it), and its layers belong to it rather than
  being hoisted into the parent where their coordinates would be read in the
  wrong space. Rendering draws the precomp into its own picture at its own size
  and places it with the embedScene layer's transform.

- **Clipping masks — done.** `clippingMask="true"` on an element keeps it only
  where the element below it shows. The mask source is that element rendered on
  its own — its transform, its children, its effects — rather than the composite
  underneath, because clipping to the composite would also clip to the backdrop
  and to anything further back. A hidden mask source masks everything out, which
  follows from it being the rendered appearance rather than the outline.

- **`acLayerToScreen` — done.** Effects that measure from the layer's centre
  (vignette, pixelate, kaleidoscope, offset) sample through the layer's own
  box carried through its transform, as an oriented box (`center`, `ex`, `ey`)
  rather than axis-aligned bounds. The bounds agreed only while the layer was
  upright: at 45 degrees a 240x60 layer has square bounds, so the falloff and
  the cell size came out wrong, silently.

- **Gradient fills — done.** `linear`, `radial` and `sweep` sampled per pixel
  through the layer's inverse transform, so the ramp rotates and scales with
  the layer instead of staying axis-aligned. `start`/`end` are normalised in
  the layer's box, which makes a radial gradient elliptical on a non-square
  layer — that is what the original does, not an accident. A zero-length axis
  (the handle has not been dragged yet) collapses to a flat fill rather than
  dividing by zero. Known deviation: a sweep's seam sits at the handle's own
  angle, and the original exposes no value to check that against.

- **Tier B — one texture, but sampling in radius.** `swirl3`, `pinchbulge`,
  `circularripple`, `chromatic-zoomblur`. Same pattern as `pixelate`: a
  transformed lookup, just a different transform.
- **Tier C — needs a second texture.** Only after M2.
- **Script effects (38).** A small expression host for the handful actually used
  in the wild (`vecmath`, `wiggle`, `motiontile`). Deliberately last: it is a
  language runtime, and the payoff is 38 effects that are rarer than the
  shader ones.

### M4 — Text — done

Split into four steps, in dependency order. All four are done.

1. **Font resolution — done.** A preset does not carry its fonts; it names one,
   as `googlefonts?name=Shippori+Mincho&weight=400`, and expects it to be there.
   `crates/am-text` resolves that in three places: bytes embedded in the
   package, the local cache, then installed system fonts. Downloading is
   deliberately outside the renderer — `am-cli fonts get "<family>"` writes into
   the same cache — because a renderer that reaches the network on its own is a
   renderer that hangs when the wifi does. A scene whose fonts are missing says
   so at load time, the way missing media already does.
2. **Shaping — done.** `rustybuzz` shapes the run (ligatures, kerning, script
   reordering) and `ttf-parser` supplies outlines, which are flattened and
   filled with a non-zero winding scanline — non-zero rather than even-odd
   because a counter inside an `o` is a contour wound the other way. Verified
   by rendering to ASCII in the terminal (`am-cli text "AV" 48`), where the
   kerning is visible.

   Found while testing: Google Fonts answers **Latin only** unless a `subset`
   is named — 79 KB for Shippori Mincho against 3.7 MB for the real face — so
   every kanji was rasterising as a tofu box. The request now defaults to
   `subset=all`, and a test fails if the kanji shapes to `.notdef`.
4. **Rasterising into the layer — done.** The block becomes the layer's
   picture, not an overlay painted afterwards, so the effect chain applies to
   the letters and a blur on a title smears them. The mask is white and takes
   the preset's `fillColor`, so one cached mask serves every colour.

3. **Layout — done.** Wrapping, `align`, line height and forced `
` breaks.
   Wrapping is per-line re-shaping rather than summing word advances, because
   kerning and ligatures do not survive cutting a string at arbitrary points;
   that is O(n²) in paragraph length, which is the stated ceiling. CJK breaks
   between characters since it has no spaces — without that a Japanese
   paragraph is one unbreakable word. A word longer than the wrap is cut
   mid-word rather than overflowing.
4. **Raster into the layer buffer.** Text has to become the *content* of a
   layer, not an overlay drawn on top, or none of the effects already built —
   blur, blend, threshold — will apply to it.

Acceptance for the milestone: the synthetic preset's caption renders in
Shippori Mincho at the right size, centred, and a blur on it smears the letters.

### M5 — Export — done
`am-studio <package | xml> --export out.mp4 [--fps N] [--long-side PX]
[--from MS] [--to MS]`. Frames are rendered by the same function the window
uses — `render_sized` is `render_with` with the canvas size passed in — and
piped as raw RGBA straight into ffmpeg. No PNG sequence on disk.

Measured on the sample preset (1080x1920, 60 fps, 911 frames, 19 media layers
with `motionblur4`, `exposure`, `randomdisplace`, `lift`):

| | before | after |
|---|---|---|
| full size, per frame | 3.97 s | 0.63 s |
| whole timeline | ~1.8 h | ~10 min |
| half size (406x720), per frame | 0.57 s | 0.14 s |

Three things got it there, in order of what they were worth:

1. **Off-screen layers were running their stack effects.** The sample preset
   has fifteen `exposure` effects on layers that are not yet on screen; applying
   all of them brightened the composite about twentyfold and the export came out
   97% white. This was a bug in the *picture*, not just in the speed, and it is
   why the first export looked broken.
2. **The scanline fill runs one rayon task per row.** Every layer covers most of
   the frame, so compositing was tens of millions of shaded pixels per frame on
   one core. Worth about 2x on this machine.
3. **The colour pipeline is built once per device instead of per pass.** With
   one pass per effect per layer, compiling the pipeline every time was pure
   waste — the shader is one module switched by a uniform.

Known limits, said plainly: it is still single-threaded per effect pass, GPU
passes are round-tripped through the CPU between layers, and `motionblur4`
costs one full-canvas pass per blurred layer. A 4K export is not yet something
to start casually.

### M6 — Editor UI
The window becomes an editor: layer list, timeline with keyframes, property
panel, preview. This is where the *Light Cyber Brutalism* reference comes in —
hard edges, chamfered corners, a high-contrast accent on a dark ground. Design
tokens first (colour, type scale, spacing), then the shell, then panels.

Not before M1: an editor that shows placeholder tints is not worth the chrome.

## Known deviations and approximations

Collected in one place so they are not discovered one at a time. Each is also
commented at the code that causes it.

1. **`shake2` phase.** The shipped script computes `absTimeSeconds` and never
   uses it, so as written the effect cannot animate. This project multiplies by
   elapsed time, matching the predecessor effects `shake` and `oscillate`. If a
   preset is ever found whose shake lands at a different phase, look here first.
2. **`swing2` / `oscillate3` phase.** Same story: `freq` is declared in Hz but
   the phase is built from it alone. Treated as Hz, for the same reason.
3. **Layer box for `vignette` / `pixelate`.** Both measure from the layer's
   centre. This project passes the drawn polygon's axis-aligned bounding box;
   the original keeps the box in layer space and maps each sample through
   `acLayerToScreen`. Exact for an upright layer, an approximation once rotated.
4. **`acLayerToScreen` is a box here.** `kaleidoscope` and `offset` map
   layer space back to the screen, which the original does with a full matrix.
   This project uses the axis-aligned layer box, so both are exact for an
   upright layer and approximate once rotated — the same trade as point 3.
5. **`rgbsep` offset space.** The original offsets in layer-normalised space;
   this project offsets in the layer buffer's space. Same thing for a layer that
   fills the frame, slightly larger displacement for a small one.
6. **Text, media, and placeholder fills** draw as flat tinted boxes rather than
   nothing, so layout and timing can still be checked.

## Non-goals

- **Copying the original's shaders.** Effects here are rewritten in WGSL from
  the published parameter definitions and observed behaviour. The GLSL in the
  app's assets is read to understand what a slider means, never copied. This is
  what keeps the output distributable.
- ~~Resolving `alight.link` share URLs.~~ **Solved.** The share page is public
  and the package is a plain object in the app's storage bucket, with no token:
  `https://firebasestorage.googleapis.com/v0/b/alight-creative.appspot.com/o/`
  followed by the share path with each `/` escaped as `%2F`, then
  `/projectfiles.zip?alt=media`. A share path `am/share/u/<uid>/p/<pid>/` becomes
  `share%2Fu%2F<uid>%2Fp%2F<pid>%2Fprojectfiles.zip`. The zip holds the scene
  XML, the media under their original names, and `manifest.txt` mapping each
  `sha1:file name`. Only the package is fetched — nothing is sent, and the share
  page itself carries just a thumbnail.
- **Editing in a format the original app cannot read.** `.alight` round-trips
  are the goal; a private format would strand users.
