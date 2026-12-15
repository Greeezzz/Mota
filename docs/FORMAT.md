# Alight Motion format notes

Everything here was read off a shipped APK (`com.alightcreative.motion`
5.0.273.1028425, versionCode 1028425) and its own asset files. It documents
**structure**, not code: no shader source, no decompiled app logic beyond the
public shape of the data.

## Where the data lives

| Path in the APK | What it is |
| --- | --- |
| `assets/effects/*.xml` | 315 effect definitions (params, defaults, shader or script) |
| `assets/effects/presets/*.xml` | 13 real project files, the best test corpus |
| `assets/shapes/*.xml` | 20 shape generators, each with a JS `getPath()` |
| `assets/shaders/*.frag` | 26 shared shaders (gradients, masks, texture blits) |
| `assets/hometab/beta_anim.xml` | a full sample project with gradients and text |
| `assets/<16 hex chars>` | 34 `.IAP` blobs — compressed bundles, not scene data |

Effect census: 269 carry a `<shader>`, 38 carry a JS `<script>`, 20 have neither
(pure transform effects). 2862 parameters in total.

The JS effects only ever call three host functions:
`AM.simplexNoise` (29 uses), `AM.log` (11), `AM.triangle` (10). Their `env`
object exposes `velocity`, `duration`, `time`, `frame`, `fps`, `scaleVelocity`,
`angularVelocity`, `editMode`, `selected`, `inTime`, `absTime`.

## Scene document

```xml
<scene title width height exportWidth exportHeight bgcolor
       totalTime fps modifiedTime amver ffver am amplatform>
```

* `totalTime` — **milliseconds**.
* `fps` — a **string**, so `29.97` round-trips.
* `bgcolor` — `#AARRGGBB`.
* `amver` — 146/147 for 3.6.x files, 166/106/107/108 for newer. When writing,
  use 106, or 107/108 for preset-type scenes and multi-keyframe speed maps.
* `ffver` — future-format version; newer readers skip unknown elements.

## Layers

`<shape>`, `<text>`, `<group>`, `<brush>`, `<solid>`, `<image>`, `<embedScene>`.

Common attributes: `id`, `label` (preset codes ride along in the label, e.g.
`"Transition In: Fast; t:start, c:ASFIT"`), `startTime`, `endTime`,
`fillType` (`color` / `media` / `gradient`), `fillImage`, `s`.

`s` is overloaded: for shapes it is a short shape id (`.star`, `.rect`,
`.plus`); for other layer types the same attribute can carry a blend-mode
integer. Disambiguate by layer type.

### Transform

```xml
<transform>
  <location value="540,540"/>
  <scale value="1.5,1.5"/>
  <rotation value="0"/>
  <anchor value="0,0"/>
  <opacity value="1"/>
  <skew value="0"/>
  <z value="0"/>
</transform>
```

Any of these can instead carry `<kf t v e>` children.

## Keyframes and time

```xml
<property name="mag" type="float">
  <kf t="0.000000" v="0.000000"/>
  <kf t="0.983500" v="500.000000" e="cubicBezier 0.6618358 0.0 0.62198067 0.16363639"/>
</property>
```

* `t` is a **fraction of the layer's own window**, counted from `startTime` to
  `endTime`, not to the scene: `t=0.5` is half way through *that layer*.
* How this was established, because it costs an afternoon if it is wrong: the
  sample preset animates a 6.565 s photograph with keyframes at 0.334, 0.633,
  0.951, 0.999. Rendered by the app, the fade-in lands at about 1 s and the zoom
  runs from about 2.2 s to 4.2 s — those fractions of 6.565 s. Read as seconds,
  the same keyframes put the whole move inside the first second and leave the
  picture still for the next five, which is not what the video does.
* `t` may be outside 0..1. Real presets ship `t="-0.090741"` and `t="1.008206"`;
  a value outside the window is held at the nearest keyframe.
* A layer trimmed to a fraction of the animation therefore plays a *compressed*
  version of it: the same 0..1 range covers its shorter window. That is what the
  preset's beat-cut layers do — one long keyframe line, then cut into pieces.
* Keyframes may be out of order in the file; sort after reading.
* The easing on a keyframe governs the segment **ending** at that keyframe. The
  first keyframe has nothing arriving at it, so its curve is unused — a preset
  that sets one there does not stretch the first segment. This was measured, not
  assumed: reading the curve off the leaving keyframe scored 0.650 against the
  app's own recording of the same preset, reading it off the arriving keyframe
  scored 0.724 (`tools/ease_score.py`).
* A property with `<kf>` children ignores its `value=` attribute.

## Easing strings

The `e=` attribute is a space-separated program:

| Form | Parameters |
| --- | --- |
| `linear` | — |
| `cubicBezier x1 y1 x2 y2` | Newton-Raphson solve of x(t)=target, 8 iterations mid-range, 24 near the ends |
| `step len smoothing` | holds, then smoothsteps the last `smoothing*len` |
| `bounce firstStep bounciness` | decaying parabolic bounces |
| `elastic step attack decay magnitude` | cosine with decaying amplitude |
| `elasticStep step magnitude` | elastic inside each step |
| `cyclic step sharpness skew decay reserved` | cosine/saw blend |
| `random freq mag seed attenuation warp tilt` | simplex-noise driven |
| `reverse <inner>` | `1 - inner(t)` |
| `local <inner>` | imported-file marker, strip it |

`cubicBezier` short-circuits to the identity when `x1==y1 && x2==y2`, and
extrapolates negative times with the initial slope.

## Layer attributes worth knowing

| Attribute | Meaning |
| --- | --- |
| `blending="screen"` | blend mode, 25 of them; `exclusion` is the Exclusion blend |
| `clippingMask="true"` | this layer shows only where the layer below shows |
| `fillImage` | a still's media reference |
| `fillVideo` | a movie's media reference |
| `mediaFillMode="fill"` | cover-crop the picture into the box (`stretch` distorts) |

Scene-level, outside any layer: `<audio src="amproj:…" startTime endTime outTime>`
for the soundtrack and `<bookmark t="550"/>` for the ruler's beat markers, which
is what cut-to-the-beat presets are timed against. Both are parsed and kept.

### `blending="exclude"` is a mask, not the Exclusion blend

The app's own preview of a two-shape project settles it: the shape assigned
`exclude` removes what is beneath it and shows the scene background through the
hole. So `exclude` maps to destination-out, while the colour blend of almost the
same name is spelled `exclusion`. Both exist and they do different things.

## Media

`mediaFillMode` decides what happens when the picture's shape is not the layer's
box:

| Value | Behaviour |
| --- | --- |
| `fill` | scale until the box is covered, crop the overhang (default in practice) |
| `stretch` | scale each axis separately, distorting the picture |

`fill` is what keeps a swapped-in photo from arriving squashed.

```xml
<media uri="am-internal:///9969FE59...png" filename="9969FE59...PNG"
       title="Spin to Right; c:SSR" type="image/png" size="41569" sig="9969FE59..."/>
```

`sig` is the SHA-1 of the content and doubles as the cache key. In a project
package the bytes sit in the zip next to the scene XML and are matched by that
hash — so relinking works even if the sharing person renamed the file.

## Effect definitions

```xml
<effect id="com.alightcreative.effects.shake2" name="@am:string/effect_shake_name"
        category="transform" tags="transform,auto,shake,propAdjust,parenting,camera"
        auto-transform="true" thumb="thumb/shake.webp">
  <params>
    <spinner id="mag" min="0" max="2000" step="1" default="50" label="@am:string/effect_param_mag"/>
    ...
  </params>
  <passes><pass target="downImg"/><pass/></passes>   <!-- multi-pass, 49 effects -->
  <script lang="js">…</script>
  <shader type="fragment" precision="high" group="0">…</shader>
</effect>
```

Parameter element types, by frequency: `spinner` 1279, `texture` 384,
`slider` 285, `switch` 232, `color` 220, `point` 194, `selector` 188, `xyz` 40,
`orient` 24, `float` 3. Texture `srcType` is `content`, `comp` or `buffer`
(buffers take a `downsample` factor).

`locallyApplied` does not choose what an effect works on: with either value it
acts on the layer's own picture. A layer reaches what is beneath it only through
`lift` (copy background) or a blend effect. Mota runs the `true` ones first.

A text layer's `size` is in units of 3 project pixels; `wrapWidth` is in project
pixels.

## Share links

`alightcreative.com/am/share/u/<uid>/p/<uuid>` renders a public page, but it only
exposes the thumbnail (Firebase Storage, public). The package itself is not
reachable from the page — every guessed path (`package.zip`, `?dl=1`,
`/download`) returns the same HTML — and the "Import Package" button is just a
deep link into the app. So a desktop tool has to ask for the downloaded package,
not the link.
