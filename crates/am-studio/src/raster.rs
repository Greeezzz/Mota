//! CPU rasteriser and effect compositor.
//!
//! Layers are filled on the CPU, effects run on the GPU, and the two are
//! combined in premultiplied alpha. Premultiplying matters here: blurring
//! straight-alpha pixels pulls the colour of transparent neighbours into the
//! visible edge and leaves a dark halo, which is the classic tell of a
//! compositor that skipped this step.

use am_core::scene::{Fill, Layer, LayerKind, Scene};
use am_core::Color;
use am_render::{classify, EffectKind, Frame, Gpu, LayerBox, PixelEffect};

use crate::path;

/// The preview renders at the scene's aspect but is capped on the long side:
/// this path is CPU rasterisation, and 1080p per frame is not worth it for a
/// window that is usually smaller. Raise this when the renderer moves to the GPU.
const MAX_LONG_SIDE: u32 = 720;

pub fn preview_size(scene: &Scene) -> (u32, u32) {
    let long = scene.width.max(scene.height).max(1.0);
    let scale = (MAX_LONG_SIDE as f32 / long).min(1.0);
    (
        ((scene.width * scale).round() as u32).max(1),
        ((scene.height * scale).round() as u32).max(1),
    )
}

/// Draws the whole scene at `playhead_ms` into an image.
pub fn render(scene: &Scene, playhead_ms: f64, gpu: Option<&Gpu>) -> Frame {
    let (w, h) = preview_size(scene);
    let mut canvas = Frame::new(w, h);

    // Premultiplied background: alpha is 1, so it is stored as-is.
    fill_all(&mut canvas, scene.bg_color);

    let scale = w as f32 / scene.width.max(1.0);
    let scene_center = [scene.width / 2.0, scene.height / 2.0];
    let ctx = Ctx {
        canvas_w: w,
        canvas_h: h,
        scale,
        scene_center,
        fps: scene.fps as f64,
    };

    draw_layers(
        &mut canvas,
        &scene.layers,
        &ctx,
        scene,
        playhead_ms,
        gpu,
        Mat::IDENTITY,
        1.0,
    );

    unpremultiply(&mut canvas);
    canvas
}

struct Ctx {
    canvas_w: u32,
    canvas_h: u32,
    scale: f32,
    scene_center: [f32; 2],
    fps: f64,
}

/// Walks the layer tree, carrying the parent's transform and opacity down.
///
/// Groups are real transform nodes in this format: a child's `<location>` is
/// relative to its group, not to the scene. Flattening the tree and drawing each
/// layer with only its own transform puts every child of a moved or rotated
/// group in the wrong place, which is why this recurses instead.
#[allow(clippy::too_many_arguments)]
fn draw_layers(
    canvas: &mut Frame,
    layers: &[Layer],
    ctx: &Ctx,
    scene: &Scene,
    playhead_ms: f64,
    gpu: Option<&Gpu>,
    parent: Mat,
    parent_opacity: f32,
) {
    for layer in layers {
        let local = layer.local_time(playhead_ms);
        let t = local.unwrap_or(0.0);

        // Transform effects act on the layer's own transform before it is drawn,
        // so they have to be applied here rather than as a pixel pass.
        let mut xf = layer.transform.sample(t);
        let env = am_core::Env::new(t as f64, layer_duration_secs(layer), ctx.fps);
        am_core::apply_transform_effects(&layer.effects, &mut xf, &env, t);

        let matrix = parent.mul(Mat::from_transform(&xf));

        if local.is_some() && !layer.hidden {
            draw_one(canvas, layer, ctx, matrix, &xf, t, parent_opacity, gpu);
        }

        // Children are drawn even when the group has no shape of its own.
        if !layer.children.is_empty() {
            let opacity = parent_opacity * xf.opacity;
            draw_layers(
                canvas,
                &layer.children,
                ctx,
                scene,
                playhead_ms,
                gpu,
                matrix,
                opacity,
            );
        }
    }
    let _ = scene;
}

fn draw_one(
    canvas: &mut Frame,
    layer: &Layer,
    ctx: &Ctx,
    matrix: Mat,
    xf: &am_core::TransformSample,
    t: f32,
    parent_opacity: f32,
    gpu: Option<&Gpu>,
) {
    let Some(poly) = layer_polygon(layer, ctx) else {
        return;
    };
    let Some(color) = fill_color(layer, t) else {
        return;
    };
    let alpha = (color.a * parent_opacity * xf.opacity).clamp(0.0, 1.0);
    if alpha <= 0.002 {
        return;
    }

    let half = [ctx.canvas_w as f32 / 2.0, ctx.canvas_h as f32 / 2.0];
    let points: Vec<[f32; 2]> = poly
        .iter()
        .map(|p| {
            let [sx, sy] = matrix.apply(*p);
            [
                half[0] + (sx - ctx.scene_center[0]) * ctx.scale,
                half[1] + (sy - ctx.scene_center[1]) * ctx.scale,
            ]
        })
        .collect();

    let chain = pixel_effects(layer, t);
    match gpu {
        Some(gpu) if !chain.is_empty() => {
            // Effects are layer-local, so they run on the layer's own pixels
            // before it is stacked: a blur must not smear what is underneath.
            let mut layer_frame = Frame::new(ctx.canvas_w, ctx.canvas_h);
            fill_polygon(&mut layer_frame, &points, color, alpha);
            let bounds = layer_box(&points, ctx.canvas_w, ctx.canvas_h);
            let effected = am_render::apply_chain(gpu, gpu.upload(&layer_frame), &chain, bounds);
            composite(canvas, &gpu.read(&effected));
        }
        _ => fill_polygon(canvas, &points, color, alpha),
    }
}

/// The drawn polygon's bounding box in 0..1 UV. Effects that measure from the
/// layer's centre — vignette, pixelate — need to know where the layer is.
fn layer_box(points: &[[f32; 2]], canvas_w: u32, canvas_h: u32) -> LayerBox {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for p in points {
        for i in 0..2 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    if !min[0].is_finite() || !max[0].is_finite() {
        return LayerBox::default();
    }
    let (w, h) = (canvas_w.max(1) as f32, canvas_h.max(1) as f32);
    LayerBox {
        center: [(min[0] + max[0]) * 0.5 / w, (min[1] + max[1]) * 0.5 / h],
        size: [(max[0] - min[0]) / w, (max[1] - min[1]) / h],
    }
}

fn layer_duration_secs(layer: &Layer) -> f64 {
    ((layer.end_time - layer.start_time).max(0) as f64) / 1000.0
}

/// A 2D affine transform, stored as the first two rows of a 3x3 matrix:
/// `[a, b, c, d, e, f]` maps `(x, y)` to `(a*x + c*y + e, b*x + d*y + f)`.
#[derive(Clone, Copy)]
struct Mat([f32; 6]);

impl Mat {
    const IDENTITY: Mat = Mat([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn from_transform(xf: &am_core::TransformSample) -> Mat {
        let anchor = Mat::translate([-xf.anchor[0], -xf.anchor[1]]);
        let scale = Mat::scale(xf.scale);
        let rotate = Mat::rotate(xf.rotation);
        let location = Mat::translate(xf.location);
        location.mul(rotate).mul(scale).mul(anchor)
    }

    fn translate(t: [f32; 2]) -> Mat {
        Mat([1.0, 0.0, 0.0, 1.0, t[0], t[1]])
    }

    fn scale(s: [f32; 2]) -> Mat {
        Mat([s[0], 0.0, 0.0, s[1], 0.0, 0.0])
    }

    fn rotate(degrees: f32) -> Mat {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Mat([cos, sin, -sin, cos, 0.0, 0.0])
    }

    /// `self` applied after `inner`.
    fn mul(self, inner: Mat) -> Mat {
        let [a, b, c, d, e, f] = self.0;
        let [ia, ib, ic, id, ie, iff] = inner.0;
        Mat([
            a * ia + c * ib,
            b * ia + d * ib,
            a * ic + c * id,
            b * ic + d * id,
            a * ie + c * iff + e,
            b * ie + d * iff + f,
        ])
    }

    fn apply(&self, p: [f32; 2]) -> [f32; 2] {
        let [a, b, c, d, e, f] = self.0;
        [a * p[0] + c * p[1] + e, b * p[0] + d * p[1] + f]
    }
}

/// The pixel effects on this layer, resolved at time `t`, in the order the
/// original applies them. Effects that are not renderable are dropped so the
/// layer still appears.
fn pixel_effects(layer: &Layer, t: f32) -> Vec<PixelEffect> {
    layer
        .effects
        .iter()
        .filter_map(|effect| {
            // Sensible defaults come from each effect's `<params>` block, so a
            // preset that leaves a value out behaves like the app would.
            let float = |name: &str, default: f32| effect.float_at(name, t).unwrap_or(default);
            Some(match classify(&effect.id) {
                EffectKind::GaussianBlur => {
                    let strength = float("strength", 0.0);
                    // The original short-circuits at zero and returns its input,
                    // so a zero-strength blur is dropped rather than run.
                    (strength > 0.0001).then_some(PixelEffect::GaussianBlur { strength })?
                }
                EffectKind::BrightnessContrast => PixelEffect::BrightnessContrast {
                    brightness: float("brightness", 0.0),
                    contrast: float("contrast", 0.0),
                },
                EffectKind::Posterize => PixelEffect::Posterize {
                    steps: float("stepCount", 10.0),
                    offset: float("offset", 0.0),
                },
                EffectKind::Invert => PixelEffect::Invert {
                    red: float("invertRed", 1.0) > 0.5,
                    green: float("invertGreen", 1.0) > 0.5,
                    blue: float("invertBlue", 1.0) > 0.5,
                },
                EffectKind::RgbSep => PixelEffect::RgbSep {
                    strength: float("strength", 0.15),
                    angle: float("angle", 0.0),
                    center_channel: float("centerChannel", 1.0).clamp(0.0, 2.0) as u32,
                    mode: float("mode", 2.0).clamp(0.0, 3.0) as u32,
                },
                EffectKind::Vignette => {
                    let overlay = effect
                        .prop("overlaycolor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    PixelEffect::Vignette {
                        scale: float("scale", 0.95),
                        roundness: float("roundness", 1.5),
                        feather: float("feather", 0.5),
                        strength: float("strength", 0.8),
                        tint: float("tint", 0.2),
                        overlay: [overlay.r, overlay.g, overlay.b],
                        punchout: float("punchout", 0.0) > 0.5,
                    }
                }
                EffectKind::Pixelate => {
                    let offset = effect
                        .prop("offset")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::Pixelate {
                        size: float("size", 20.0),
                        stretch: float("stretch", 0.0),
                        vignette: float("vignette", 0.0),
                        angle: float("angle", 0.0),
                        offset,
                        threshold: float("threshold", 0.0),
                        saturation: float("saturation", 0.0),
                        screen_space: float("screenSpace", 0.0) > 0.5,
                    }
                }
                EffectKind::Unsupported => return None,
            })
        })
        .collect()
}

fn fill_all(frame: &mut Frame, color: Color) {
    let px = [to_u8(color.r), to_u8(color.g), to_u8(color.b), 255];
    for chunk in frame.data.chunks_exact_mut(4) {
        chunk.copy_from_slice(&px);
    }
}

/// Scanline fill with exact horizontal coverage, so vertical edges are smooth
/// without supersampling the whole frame.
fn fill_polygon(frame: &mut Frame, points: &[[f32; 2]], color: Color, alpha: f32) {
    if points.len() < 3 {
        return;
    }
    let w = frame.width as i32;
    let h = frame.height as i32;

    let min_y = points
        .iter()
        .map(|p| p[1])
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as i32;
    let max_y = points
        .iter()
        .map(|p| p[1])
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(h as f32 - 1.0) as i32;

    // Premultiplied source colour: colour carries the alpha, alpha stays as is.
    let src = [color.r * alpha, color.g * alpha, color.b * alpha, alpha];
    let mut crossings = Vec::with_capacity(8);

    for y in min_y..=max_y {
        if y < 0 || y >= h {
            continue;
        }
        let sy = y as f32 + 0.5;
        crossings.clear();

        for i in 0..points.len() {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            let straddles = (a[1] <= sy && b[1] > sy) || (b[1] <= sy && a[1] > sy);
            if !straddles {
                continue;
            }
            let t = (sy - a[1]) / (b[1] - a[1]);
            crossings.push(a[0] + t * (b[0] - a[0]));
        }
        if crossings.len() < 2 {
            continue;
        }
        crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        for pair in crossings.chunks_exact(2) {
            let x0 = pair[0].max(0.0);
            let x1 = pair[1].min(w as f32);
            if x1 <= x0 {
                continue;
            }
            let first = x0.floor() as i32;
            let last = (x1.ceil() as i32 - 1).min(w - 1);
            for x in first..=last {
                if x < 0 {
                    continue;
                }
                let left = x0.max(x as f32);
                let right = x1.min(x as f32 + 1.0);
                let coverage = (right - left).clamp(0.0, 1.0);
                if coverage <= 0.0 {
                    continue;
                }
                blend_premultiplied(frame, x as u32, y as u32, &src, coverage);
            }
        }
    }
}

fn blend_premultiplied(frame: &mut Frame, x: u32, y: u32, src: &[f32; 4], coverage: f32) {
    let i = ((y as usize) * (frame.width as usize) + x as usize) * 4;
    let a = (src[3] * coverage).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let sr = src[0] * coverage;
    let sg = src[1] * coverage;
    let sb = src[2] * coverage;
    let inv = 1.0 - a;

    let d = &mut frame.data[i..i + 4];
    for (k, s) in [(0, sr), (1, sg), (2, sb)] {
        let dst = d[k] as f32 / 255.0;
        d[k] = to_u8(s + dst * inv);
    }
    let dst_a = d[3] as f32 / 255.0;
    d[3] = to_u8(a + dst_a * inv);
}

/// Stacking one premultiplied image over another: straight source-over.
fn composite(dst: &mut Frame, src: &Frame) {
    let n = dst.data.len().min(src.data.len());
    for i in (0..n).step_by(4) {
        let a = src.data[i + 3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        let inv = 1.0 - a;
        for k in 0..3 {
            let s = src.data[i + k] as f32 / 255.0;
            let d = dst.data[i + k] as f32 / 255.0;
            dst.data[i + k] = to_u8(s + d * inv);
        }
        let d = dst.data[i + 3] as f32 / 255.0;
        dst.data[i + 3] = to_u8(a + d * inv);
    }
}

/// Back to straight alpha for display and for any encoder downstream.
fn unpremultiply(frame: &mut Frame) {
    for px in frame.data.chunks_exact_mut(4) {
        let a = px[3] as f32 / 255.0;
        if a <= 0.0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        for k in 0..3 {
            px[k] = to_u8(px[k] as f32 / 255.0 / a);
        }
    }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// A layer's geometry as a polygon in layer-local coordinates.
///
/// Layers with an explicit `<path>` use it. Shape layers without one get a box
/// sized from the shape's own bounds so they still show up as something.
fn layer_polygon(layer: &Layer, ctx: &Ctx) -> Option<Vec<[f32; 2]>> {
    if let Some(d) = &layer.path {
        if let Some(p) = path::parse(d) {
            return Some(p.points);
        }
    }
    // Scene units, so the box keeps its proportions at any preview size.
    let scene_w = ctx.canvas_w as f32 / ctx.scale;
    let scene_h = ctx.canvas_h as f32 / ctx.scale;
    let half = match &layer.kind {
        LayerKind::Text(_) => [scene_w * 0.18, scene_h * 0.035],
        LayerKind::Shape | LayerKind::Solid => [scene_w * 0.09, scene_h * 0.09],
        LayerKind::Group | LayerKind::Brush | LayerKind::Nested(_) => return None,
    };
    Some(vec![
        [-half[0], -half[1]],
        [half[0], -half[1]],
        [half[0], half[1]],
        [-half[0], half[1]],
    ])
}

fn fill_color(layer: &Layer, t: f32) -> Option<Color> {
    match &layer.fill {
        Fill::Color(c) => Some(c.sample(t)),
        Fill::Gradient(g) => {
            // Flat approximation until the gradient shader exists.
            let f = ((g.start[0] + g.start[1]) * 0.5).clamp(0.0, 1.0);
            Some(Color::rgba(
                g.start_color.r + (g.end_color.r - g.start_color.r) * f,
                g.start_color.g + (g.end_color.g - g.start_color.g) * f,
                g.start_color.b + (g.end_color.b - g.start_color.b) * f,
                g.start_color.a + (g.end_color.a - g.start_color.a) * f,
            ))
        }
        // Media layers have no decoded pixels yet: show a placeholder tint.
        Fill::Media { .. } => Some(Color::rgba(0.42, 0.58, 0.71, 0.85)),
        Fill::None => Some(Color::rgba(0.85, 0.65, 0.71, 0.9)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::scene::Scene;
    use am_import::parse_scene;

    fn scene() -> Scene {
        parse_scene(include_str!("../../../testdata/synthetic-preset.xml")).expect("parses")
    }

    #[test]
    fn renders_something_opaque() {
        let scene = scene();
        let frame = render(&scene, 1500.0, None);
        assert_eq!(frame.width, 720);
        assert!(frame.data.len() == 720 * 720 * 4);
        // Every pixel is opaque because the backdrop is painted first.
        assert!(frame.data.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn empty_time_still_shows_background() {
        let scene = scene();
        let frame = render(&scene, 100.0, None);
        let bg = [
            to_u8(scene.bg_color.r),
            to_u8(scene.bg_color.g),
            to_u8(scene.bg_color.b),
        ];
        assert_eq!(&frame.data[0..3], &bg);
    }

    #[test]
    fn polygon_fill_covers_its_inside_only() {
        let mut frame = Frame::new(16, 16);
        let square = [[4.0, 4.0], [12.0, 4.0], [12.0, 12.0], [4.0, 12.0]];
        fill_polygon(&mut frame, &square, Color::rgba(1.0, 0.0, 0.0, 1.0), 1.0);
        assert_eq!(frame.get(8, 8), [255, 0, 0, 255]);
        assert_eq!(frame.get(1, 1), [0, 0, 0, 0]);
        assert_eq!(frame.get(14, 14), [0, 0, 0, 0]);
    }

    const SHAKY: &str = r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="shake" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="box" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100.000000,100.000000"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <path d="M -20.0 -20.0L 20.0 -20.0L 20.0 20.0L -20.0 20.0L -20.0 -20.0Z"/>
    <effect id="com.alightcreative.effects.shake2" locallyApplied="true">
      <property name="mag" type="float" value="60.000000"/>
      <property name="freq" type="float" value="3.000000"/>
    </effect>
  </shape>
</scene>"##;

    /// Centre of mass of the bright pixels, so a test can say *how far* the
    /// layer moved rather than only that the bytes differ.
    fn centroid(frame: &Frame) -> Option<(f32, f32)> {
        let (mut sx, mut sy, mut n) = (0f64, 0f64, 0u64);
        for y in 0..frame.height {
            for x in 0..frame.width {
                if frame.get(x, y)[0] > 128 {
                    sx += x as f64;
                    sy += y as f64;
                    n += 1;
                }
            }
        }
        (n > 0).then(|| ((sx / n as f64) as f32, (sy / n as f64) as f32))
    }

    #[test]
    fn transform_effects_change_the_frame_over_time() {
        let scene = parse_scene(SHAKY).expect("parses");
        let a = render(&scene, 100.0, None);
        let b = render(&scene, 450.0, None);

        let (ax, ay) = centroid(&a).expect("layer visible at t=100");
        let (bx, by) = centroid(&b).expect("layer visible at t=450");
        let moved = ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt();

        assert!(
            moved > 4.0,
            "shake2 should visibly move the layer: {moved:.2}px"
        );
    }

    #[test]
    fn a_scene_without_effects_is_stable_over_time() {
        let scene = parse_scene(&SHAKY.replace(
            r##"<effect id="com.alightcreative.effects.shake2" locallyApplied="true">
      <property name="mag" type="float" value="60.000000"/>
      <property name="freq" type="float" value="3.000000"/>
    </effect>"##,
            "",
        ))
        .expect("parses");
        let a = render(&scene, 100.0, None);
        let b = render(&scene, 450.0, None);
        assert_eq!(a.data, b.data, "a static layer must not drift");
    }

    #[test]
    fn premultiply_round_trip_keeps_colour() {
        let mut frame = Frame::new(4, 4);
        fill_all(&mut frame, Color::rgba(0.2, 0.4, 0.6, 1.0));
        let before = frame.get(0, 0);
        unpremultiply(&mut frame);
        assert_eq!(frame.get(0, 0), before);
    }

    /// A mid-grey box with `invert` on it comes out mid-grey-again (1 - 0.5),
    /// while the black backdrop stays black. That second half is the point: an
    /// invert applied to the whole frame would turn the backdrop white.
    #[test]
    fn a_pixel_effect_runs_on_the_layer_only() {
        let scene = parse_scene(
            r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="invert" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="box" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100.000000,100.000000"/></transform>
    <fillColor value="#FF808080"/>
    <path d="M -40.0 -40.0L 40.0 -40.0L 40.0 40.0L -40.0 40.0L -40.0 -40.0Z"/>
    <effect id="com.alightcreative.effects.invert" locallyApplied="true">
      <property name="invertRed" type="bool" value="true"/>
      <property name="invertGreen" type="bool" value="true"/>
      <property name="invertBlue" type="bool" value="true"/>
    </effect>
  </shape>
</scene>"##,
        )
        .expect("parses");

        let gpu = Gpu::new().expect("no GPU adapter available");
        let frame = render(&scene, 100.0, Some(&gpu));

        let centre = frame.get(100, 100);
        assert!(
            centre[0].abs_diff(127) <= 2,
            "128 inverted is 127, got {centre:?}"
        );
        assert_eq!(
            frame.get(2, 2),
            [0, 0, 0, 255],
            "the backdrop must not be inverted with the layer"
        );
    }

    /// A full-frame layer with `vignette` on it must be dark in the corners and
    /// untouched in the middle. This exercises the layer box: with the box
    /// wrong, the falloff lands in the wrong place or the maths goes to NaN.
    #[test]
    fn vignette_needs_and_gets_the_layer_box() {
        let scene = parse_scene(
            r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="vignette" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="bg" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100.000000,100.000000"/></transform>
    <fillColor value="#FF808080"/>
    <path d="M -100.0 -100.0L 100.0 -100.0L 100.0 100.0L -100.0 100.0L -100.0 -100.0Z"/>
    <effect id="com.alightcreative.effects.vignette" locallyApplied="true">
      <property name="strength" type="float" value="1.0"/>
    </effect>
  </shape>
</scene>"##,
        )
        .expect("parses");

        let gpu = Gpu::new().expect("no GPU adapter available");
        let frame = render(&scene, 100.0, Some(&gpu));

        let middle = frame.get(100, 100)[0];
        let corner = frame.get(1, 1)[0];
        assert!(
            middle.abs_diff(128) <= 2,
            "centre should survive the vignette, got {middle}"
        );
        assert!(
            corner < middle - 20,
            "corner should be noticeably darker: {corner} vs {middle}"
        );
    }

    /// Two effects on one layer must both land, and in list order.
    #[test]
    fn effects_stack_in_order() {
        let scene = parse_scene(
            r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="stack" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="box" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100.000000,100.000000"/></transform>
    <fillColor value="#FF808080"/>
    <path d="M -40.0 -40.0L 40.0 -40.0L 40.0 40.0L -40.0 40.0L -40.0 -40.0Z"/>
    <effect id="com.alightcreative.effects.posterize" locallyApplied="true">
      <property name="stepCount" type="float" value="2.0"/>
    </effect>
    <effect id="com.alightcreative.effects.brightness-contrast-2" locallyApplied="true">
      <property name="brightness" type="float" value="0.5"/>
    </effect>
  </shape>
</scene>"##,
        )
        .expect("parses");

        let gpu = Gpu::new().expect("no GPU adapter available");
        let frame = render(&scene, 100.0, Some(&gpu));

        // 0x80 is 0.502. Posterising to 2 steps snaps it to 0.475 (121), then
        // +0.5 brightness lifts it to 0.975 (249). Either effect alone gives a
        // different number — 121 or a clipped 255 — so this pins the run order.
        let px = frame.get(100, 100);
        assert!(
            px[0] > 230,
            "posterize must run before the lift; brightness alone would clip to 255, got {px:?}"
        );
        assert!(px[0] < 255, "posterize must have run first, got {px:?}");
    }
}
