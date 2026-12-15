//! CPU rasteriser and effect compositor.
//!
//! Layers are filled on the CPU, effects run on the GPU, and the two are
//! combined in premultiplied alpha. Premultiplying matters here: blurring
//! straight-alpha pixels pulls the colour of transparent neighbours into the
//! visible edge and leaves a dark halo, which is the classic tell of a
//! compositor that skipped this step.

use am_core::scene::{Effect, Fill, Gradient, GradientKind, Layer, LayerKind, Scene, TextContent};
use am_core::Color;
use am_media::{Image, MediaStore};
use am_render::{classify, EffectKind, Frame, Gpu, LayerBox, PixelEffect};
use rayon::prelude::*;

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

/// Draws the whole scene at `playhead_ms`, sampling pictures from `media` for
/// layers whose fill is a `<media>` reference.
pub fn render_with(
    scene: &Scene,
    playhead_ms: f64,
    gpu: Option<&Gpu>,
    media: Option<&MediaStore>,
) -> Frame {
    let (w, h) = preview_size(scene);
    render_sized(scene, playhead_ms, gpu, media, w, h)
}

/// The same draw, into a frame of a chosen size.
///
/// The whole renderer is parameterised by the canvas, so exporting at the
/// scene's own resolution is the same code path as previewing it — there is no
/// second renderer to keep in step.
pub fn render_sized(
    scene: &Scene,
    playhead_ms: f64,
    gpu: Option<&Gpu>,
    media: Option<&MediaStore>,
    w: u32,
    h: u32,
) -> Frame {
    let mut canvas = Frame::new(w.max(1), h.max(1));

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
        bg: [
            scene.bg_color.r,
            scene.bg_color.g,
            scene.bg_color.b,
            scene.bg_color.a,
        ],
    };

    draw_layers(
        &mut canvas,
        &scene.layers,
        &ctx,
        scene,
        playhead_ms,
        gpu,
        media,
        Mat::IDENTITY,
        Mat::IDENTITY,
        1.0,
        None,
    );

    unpremultiply(&mut canvas);
    canvas
}

impl Ctx {
    /// Scene units to canvas pixels: the preview's scale and centring.
    fn view(&self) -> Mat {
        Mat::translate([
            self.canvas_w as f32 / 2.0 - self.scene_center[0] * self.scale,
            self.canvas_h as f32 / 2.0 - self.scene_center[1] * self.scale,
        ])
        .mul(Mat::scale([self.scale, self.scale]))
    }
}

struct Ctx {
    canvas_w: u32,
    canvas_h: u32,
    scale: f32,
    /// The scene's background, which an erasing layer reveals. The canvas starts
    /// out already painted with it, so this is what "below everything" means.
    bg: [f32; 4],
    scene_center: [f32; 2],
    fps: f64,
}

/// Where a layer's own keyframes and transform effects put it at `ms`.
fn layer_pose(layer: &Layer, ctx: &Ctx, ms: f64) -> am_core::TransformSample {
    pose_at(
        layer,
        ctx,
        layer.held_time(ms),
        layer.local_seconds(ms),
    )
}

/// Whether the layer's movement began before the layer does. That is what
/// cutting an animated layer into pieces leaves behind: each piece keeps the
/// whole animation, with keyframes outside its own window.
fn moving_before_it_starts(layer: &Layer) -> bool {
    fn earlier<T>(a: &am_core::Animated<T>) -> bool {
        matches!(a, am_core::Animated::Keyframed(k) if k.first().is_some_and(|k| k.time < 0.0))
    }
    let t = &layer.transform;
    earlier(&t.location)
        || earlier(&t.scale)
        || earlier(&t.rotation)
        || earlier(&t.anchor)
        || earlier(&t.z)
}

/// Whether there is a real frame before the layer's first one to compare with.
/// Alight Motion reads a parented layer's previous frame through its parent,
/// which was already there, and a cut piece has keyframes before its start.
fn has_a_past(layer: &Layer) -> bool {
    layer.parent.is_some() || moving_before_it_starts(layer)
}

/// The other moment motion blur compares with: the frame before. A piece cut
/// out of a longer animation was already moving then, even on its first frame.
/// A layer with no such past looks one frame ahead there instead.
fn blur_reference_ms(layer: &Layer, ms: f64, frame_ms: f64) -> f64 {
    if has_a_past(layer) || ms - frame_ms >= layer.start_time as f64 {
        ms - frame_ms
    } else {
        ms + frame_ms
    }
}

/// Where the layer is at `other_ms`. Before its start, a layer with a past is
/// read from its keyframes there rather than held at its first moment.
fn pose_one_frame_away(
    layer: &Layer,
    ctx: &Ctx,
    ms: f64,
    other_ms: f64,
) -> am_core::TransformSample {
    if other_ms < layer.start_time as f64 && other_ms < ms && has_a_past(layer) {
        let seconds = (other_ms - layer.start_time as f64) / 1000.0;
        pose_at(layer, ctx, layer.keyframe_t(other_ms), seconds)
    } else {
        layer_pose(layer, ctx, other_ms)
    }
}

fn pose_at(layer: &Layer, ctx: &Ctx, t: f32, seconds: f64) -> am_core::TransformSample {
    let mut xf = layer.transform.sample(t);
    // Transform effects move the layer before it is drawn, so they need the
    // same debug switch the pixel chain has.
    let effects: Vec<am_core::scene::Effect> = layer
        .effects
        .iter()
        .filter(|effect| !skipped_for_debug(&effect.id))
        .cloned()
        .collect();
    let env = am_core::Env::new(seconds, layer_duration_secs(layer), ctx.fps);
    am_core::apply_transform_effects(&effects, &mut xf, &env, t);
    // The path effects are the same kind of thing, but they need the layer's
    // own geometry, which the scripts do not get handed.
    move_along_path(layer, &mut xf, t);
    xf
}

/// The transform and depth a layer gets from its parents at `ms`. A parent's
/// effects move its children too: shaking a null is how presets shake a group.
fn parent_pose(layers: &[Layer], layer: &Layer, ctx: &Ctx, ms: f64) -> (Mat, f32) {
    let mut matrix = Mat::IDENTITY;
    let mut depth = 0.0;
    for link in am_core::scene::parent_chain(layers, layer) {
        let pose = layer_pose(link, ctx, ms);
        matrix = matrix.mul(Mat::from_transform(&pose));
        depth += pose.z;
    }
    (matrix, depth)
}

/// A move seen on screen, in project pixels, as the change it takes to a layer's
/// own `location`: its parents, the groups around it and the camera undone.
pub(crate) fn local_delta(scene: &Scene, id: u32, ms: f64, delta: [f32; 2]) -> Option<[f32; 2]> {
    let ctx = Ctx {
        canvas_w: 1,
        canvas_h: 1,
        scale: 1.0,
        bg: [0.0; 4],
        scene_center: [scene.width / 2.0, scene.height / 2.0],
        fps: scene.fps as f64,
    };
    // What `draw_layers` puts above a layer's own transform.
    fn space_of(layers: &[Layer], id: u32, ctx: &Ctx, ms: f64, above: Mat) -> Option<Mat> {
        for layer in layers {
            let (chain, depth) = parent_pose(layers, layer, ctx, ms);
            let own = layer_pose(layer, ctx, ms);
            let Some(lens) = perspective(ctx.scene_center, depth + own.z) else {
                continue;
            };
            let space = lens.mul(above.mul(chain));
            if layer.id == id {
                return Some(space);
            }
            let inner = lens.mul(above.mul(chain).mul(Mat::from_transform(&own)));
            if let Some(found) = space_of(&layer.children, id, ctx, ms, inner) {
                return Some(found);
            }
        }
        None
    }
    let back = space_of(&scene.layers, id, &ctx, ms, Mat::IDENTITY)?.inverse();
    let (from, to) = (back.apply([0.0, 0.0]), back.apply(delta));
    Some([to[0] - from[0], to[1] - from[1]])
}

/// What the box tools need to know about the scene at one moment.
fn box_ctx(scene: &Scene) -> Ctx {
    Ctx {
        canvas_w: scene.width.round().max(1.0) as u32,
        canvas_h: scene.height.round().max(1.0) as u32,
        scale: 1.0,
        bg: [0.0; 4],
        scene_center: [scene.width / 2.0, scene.height / 2.0],
        fps: scene.fps as f64,
    }
}

/// A layer's box on the canvas, given its whole matrix: the corners top left,
/// top right, bottom right, bottom left of its own frame, so a turned layer
/// gives a turned box. `None` for a layer that is not on screen at `ms` or has
/// no box (a group, a null).
fn quad_of(layer: &Layer, ctx: &Ctx, matrix: Mat, ms: f64) -> Option<[[f32; 2]; 4]> {
    let t = layer.local_time(ms)?;
    if layer.hidden {
        return None;
    }
    let poly = match &layer.kind {
        LayerKind::Text(text) => text_picture(text, t, text_style(layer, t, ms))
            .map(|image| text_polygon(&image, ctx))
            .or_else(|| layer_polygon(layer, ctx)),
        // A precomposition is as big as the scene inside it.
        LayerKind::Nested(inner) => {
            let half = [inner.width * 0.5, inner.height * 0.5];
            Some(vec![
                [-half[0], -half[1]],
                [half[0], -half[1]],
                [half[0], half[1]],
                [-half[0], half[1]],
            ])
        }
        // A drawing is as big as its strokes, with a little more than their
        // width so a thin line can still be clicked.
        LayerKind::Brush(brush) => {
            let mut min = [f32::INFINITY; 2];
            let mut max = [f32::NEG_INFINITY; 2];
            for stroke in &brush.strokes {
                let reach = (stroke.width * 0.5).max(8.0);
                for p in &stroke.path.points {
                    for i in 0..2 {
                        min[i] = min[i].min(p[i] - reach);
                        max[i] = max[i].max(p[i] + reach);
                    }
                }
            }
            min[0].is_finite().then(|| {
                vec![
                    [min[0], min[1]],
                    [max[0], min[1]],
                    [max[0], max[1]],
                    [min[0], max[1]],
                ]
            })
        }
        _ => layer_polygon(layer, ctx),
    }?;
    let [x0, y0, x1, y1] = bbox(&poly);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|p| matrix.apply(p)))
}

/// Where a layer's box is on the canvas at `ms`, in project pixels.
pub(crate) fn selection_quad(scene: &Scene, id: u32, ms: f64) -> Option<[[f32; 2]; 4]> {
    let ctx = box_ctx(scene);
    // The layer's whole matrix, built the way `draw_layers` builds it.
    fn find<'a>(
        layers: &'a [Layer],
        id: u32,
        ctx: &Ctx,
        ms: f64,
        above: Mat,
    ) -> Option<(Mat, &'a Layer)> {
        for layer in layers {
            let (chain, depth) = parent_pose(layers, layer, ctx, ms);
            let own = layer_pose(layer, ctx, ms);
            let Some(lens) = perspective(ctx.scene_center, depth + own.z) else {
                continue;
            };
            let matrix = lens.mul(above.mul(chain).mul(Mat::from_transform(&own)));
            if layer.id == id {
                return Some((matrix, layer));
            }
            if let Some(found) = find(&layer.children, id, ctx, ms, matrix) {
                return Some(found);
            }
        }
        None
    }
    let (matrix, layer) = find(&scene.layers, id, &ctx, ms, Mat::IDENTITY)?;
    quad_of(layer, &ctx, matrix, ms)
}

/// Every layer's box on the canvas at `ms`, lowest first, so the last one a
/// point falls in is the one on top.
pub(crate) fn selection_quads(scene: &Scene, ms: f64) -> Vec<(u32, [[f32; 2]; 4])> {
    let ctx = box_ctx(scene);
    fn walk(
        layers: &[Layer],
        ctx: &Ctx,
        ms: f64,
        above: Mat,
        out: &mut Vec<(u32, [[f32; 2]; 4])>,
    ) {
        for index in paint_order(layers, ctx, ms) {
            let layer = &layers[index];
            let (chain, depth) = parent_pose(layers, layer, ctx, ms);
            let own = layer_pose(layer, ctx, ms);
            let Some(lens) = perspective(ctx.scene_center, depth + own.z) else {
                continue;
            };
            let matrix = lens.mul(above.mul(chain).mul(Mat::from_transform(&own)));
            if let Some(quad) = quad_of(layer, ctx, matrix, ms) {
                out.push((layer.id, quad));
            }
            walk(&layer.children, ctx, ms, matrix, out);
        }
    }
    let mut out = Vec::new();
    walk(&scene.layers, &ctx, ms, Mat::IDENTITY, &mut out);
    out
}

/// Whether `point` is inside the four-sided `quad`, turned or not.
pub(crate) fn quad_holds(quad: &[[f32; 2]; 4], point: [f32; 2]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b) = (quad[i], quad[(i + 1) % 4]);
        let cross = (b[0] - a[0]) * (point[1] - a[1]) - (b[1] - a[1]) * (point[0] - a[0]);
        if cross.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if sign != cross.signum() {
            return false;
        }
    }
    true
}

fn is_motion_blur(id: &str) -> bool {
    matches!(classify(id), EffectKind::MotionBlur)
}

/// Every pixel effect on a layer, ready to run on the layer's own picture:
/// the `locallyApplied` ones first, then the rest.
fn is_own_tile(effect: &Effect) -> bool {
    effect.locally_applied && matches!(classify(&effect.id), EffectKind::Tile)
}

/// The layer's own `tile`: its content repeated across the whole frame.
///
/// It works in the layer's coordinates, so it happens before the transform: a
/// shaken or shrunk layer still fills the frame with more of itself. Run as a
/// pass over the finished picture it could only repeat what was already on the
/// canvas, and every move of the layer left a bare edge behind.
#[derive(Debug, Clone, Copy)]
struct Tile {
    scale: f32,
    phase: f32,
    angle: f32,
    mirror: bool,
    vertical: bool,
    /// The size the effect's four-pixel inset is measured in.
    pixels: [f32; 2],
}

impl Tile {
    fn of(layer: &Layer, t: f32, pixels: [f32; 2]) -> Option<Self> {
        let effect = layer.effects.iter().find(|e| is_own_tile(e))?;
        if skipped_for_debug(&effect.id) {
            return None;
        }
        let float = |name: &str, default: f32| effect.float_at(name, t).unwrap_or(default);
        Some(Self {
            scale: float("scale", 1.0),
            phase: float("phase", 0.0),
            angle: float("angle", 0.0),
            mirror: float("mirror", 0.0) > 0.5,
            vertical: float("vertoffs", 0.0) > 0.5,
            pixels,
        })
    }

    /// Which point of the content shows at `at`, both as fractions of the
    /// layer's box. The arithmetic of the effect's own shader.
    fn source(&self, at: [f32; 2], aspect: f32) -> [f32; 2] {
        let [mut x, mut y] = at;
        if self.vertical {
            if x.rem_euclid(2.0) >= 1.0 {
                y += self.phase;
            }
        } else if y.rem_euclid(2.0) >= 1.0 {
            x += self.phase;
        }
        let fold = |v: f32| {
            if self.mirror {
                ((v - 1.0).rem_euclid(2.0) - 1.0).abs()
            } else {
                v.rem_euclid(1.0)
            }
        };
        let x = (fold(x) - 0.5) / (self.scale + 4.0 / self.pixels[0]).max(1.0e-3) * aspect;
        let y = (fold(y) - 0.5) / (self.scale + 4.0 / self.pixels[1]).max(1.0e-3);
        let (sin, cos) = self.angle.to_radians().sin_cos();
        [(x * cos - y * sin) / aspect + 0.5, x * sin + y * cos + 0.5]
    }
}

fn effect_chain(
    layer: &Layer,
    t: f32,
    time_s: f64,
    playhead_ms: f64,
    ctx: &Ctx,
    matrix: Mat,
    before: Mat,
) -> Vec<PixelEffect> {
    let pixels = [ctx.canvas_w as f32, ctx.canvas_h as f32];
    let mut chain = pixel_effects(layer, t, true, time_s, pixels);
    chain.extend(pixel_effects(layer, t, false, playhead_ms / 1000.0, pixels));
    for effect in &mut chain {
        match effect {
            // The radius is in pixels of the project, not of the preview.
            PixelEffect::Sharpen { radius, .. } => *radius *= ctx.scale,
            PixelEffect::MotionBlur { motion_x, motion_y } => {
                (*motion_x, *motion_y) = motion_field(layer, t, ctx, matrix, before);
            }
            _ => {}
        }
    }
    chain
}

/// One frame of the layer's travel at every canvas point, in UV, for the parts
/// of the motion the effect is switched on for.
fn motion_field(layer: &Layer, t: f32, ctx: &Ctx, now: Mat, before: Mat) -> ([f32; 3], [f32; 3]) {
    let Some(effect) = layer.effects.iter().find(|e| is_motion_blur(&e.id)) else {
        return ([0.0; 3], [0.0; 3]);
    };
    let tune = effect.float_at("tune", t).unwrap_or(1.0);
    let on = |name: &str| effect.float_at(name, t).unwrap_or(1.0) > 0.5;
    let (use_pos, use_scale, use_angle) = (on("usePos"), on("useScale"), on("useAngle"));
    let before = if use_pos && use_scale && use_angle {
        before
    } else {
        // Take from the other frame only what is switched on. Shear, which only
        // a stretched parent with a turned child makes, is left out.
        let anchor = layer.transform.sample(t).anchor;
        let parts = |m: Mat| {
            let [a, b, c, d, ..] = m.0;
            let sx = a.hypot(b).max(1.0e-6);
            (
                m.apply(anchor),
                [sx, (a * d - b * c) / sx],
                b.atan2(a).to_degrees(),
            )
        };
        let (here, there) = (parts(now), parts(before));
        Mat::translate(if use_pos { there.0 } else { here.0 })
            .mul(Mat::rotate(if use_angle { there.2 } else { here.2 }))
            .mul(Mat::scale(if use_scale { there.1 } else { here.1 }))
            .mul(Mat::translate([-anchor[0], -anchor[1]]))
    };

    // Where the point now at `x` was: through the layer, on the canvas.
    let view = ctx.view();
    let [a, b, c, d, e, f] = view.mul(before).mul(view.mul(now).inverse()).0;
    let (w, h) = (ctx.canvas_w as f32, ctx.canvas_h as f32);
    (
        [(1.0 - a) * tune, -c * h / w * tune, -e / w * tune],
        [-b * w / h * tune, (1.0 - d) * tune, -f / h * tune],
    )
}

/// Walks the layer tree, carrying the parent's transform and opacity down.
///
/// Groups are real transform nodes in this format: a child's `<location>` is
/// relative to its group, not to the scene. Flattening the tree and drawing each
/// layer with only its own transform puts every child of a moved or rotated
/// group in the wrong place, which is why this recurses instead.
#[allow(clippy::too_many_arguments)]
/// The order siblings are painted in: the file's, back to front, except that
/// depth wins, as it does in Alight Motion (`sortByZ` in its renderer): a layer
/// further from the camera goes under a nearer one.
///
/// Two things do not move on their own. A clipping mask travels with the layer
/// it clips to, and an erasing layer that is top of the list stays on top.
fn paint_order(layers: &[Layer], ctx: &Ctx, playhead_ms: f64) -> Vec<usize> {
    let mut depths: Vec<f32> = Vec::with_capacity(layers.len());
    for layer in layers {
        let own = match depths.last() {
            Some(&below) if layer.clipping_mask => below,
            _ => {
                parent_pose(layers, layer, ctx, playhead_ms).1
                    + layer_pose(layer, ctx, playhead_ms).z
            }
        };
        depths.push(own);
    }
    let pinned = layers.last().is_some_and(|l| l.blend == am_core::Blend::Erase);
    let mut order: Vec<usize> = (0..layers.len()).collect();
    let movable = order.len() - usize::from(pinned);
    // Stable, so layers at the same depth keep the order they were listed in.
    order[..movable].sort_by(|&a, &b| depths[b].total_cmp(&depths[a]));
    order
}

fn draw_layers(
    canvas: &mut Frame,
    layers: &[Layer],
    ctx: &Ctx,
    scene: &Scene,
    playhead_ms: f64,
    gpu: Option<&Gpu>,
    media: Option<&MediaStore>,
    parent: Mat,
    // Where `parent` was one frame away, for motion blur.
    parent_before: Mat,
    parent_opacity: f32,
    parts: Option<Parts>,
) {
    for index in paint_order(layers, ctx, playhead_ms) {
        let layer = &layers[index];
        // `t` is a fraction of the layer's window, which is what keyframes are
        // written in; the effect scripts that count in seconds get seconds.
        let local = layer.local_time(playhead_ms);
        let t = local.unwrap_or(0.0);
        let seconds = layer.local_seconds(playhead_ms);

        // A parented layer's transform is relative to its parent's, which may
        // itself be parented. This shadows `parent` for the whole iteration.
        let (chain, mut depth) = parent_pose(layers, layer, ctx, playhead_ms);
        let parent = parent.mul(chain);

        let mut xf = layer_pose(layer, ctx, playhead_ms);
        // A group's parts effects reach its children, not the group.
        if let Some(parts) = &parts {
            apply_parts(parts, index, layers.len(), &mut xf);
        }

        // Depth adds up along the parent chain, then the camera turns it into
        // size. A layer at or behind the camera is not drawn.
        depth += xf.z;
        let Some(lens) = perspective(ctx.scene_center, depth) else {
            continue;
        };
        let matrix = lens.mul(parent.mul(Mat::from_transform(&xf)));

        // Motion blur is the one effect whose parameters are not in the file: it
        // blurs by how far the layer moved in one frame, so the same placement
        // is worked out again a frame away: the frame before. A piece cut out
        // of a longer animation was already moving then, even on its first
        // frame. A layer with no such past looks one frame ahead instead.
        let frame_ms = 1000.0 / if ctx.fps > 0.0 { ctx.fps } else { 30.0 };
        let other_ms = blur_reference_ms(layer, playhead_ms, frame_ms);
        let before = if layer.effects.iter().any(|e| is_motion_blur(&e.id)) {
            let (chain, depth_before) = parent_pose(layers, layer, ctx, other_ms);
            let mut xf_before = pose_one_frame_away(layer, ctx, playhead_ms, other_ms);
            if let Some(parts) = &parts {
                apply_parts(parts, index, layers.len(), &mut xf_before);
            }
            match perspective(ctx.scene_center, depth_before + xf_before.z) {
                Some(lens) => lens
                    .mul(parent_before.mul(chain))
                    .mul(Mat::from_transform(&xf_before)),
                None => matrix,
            }
        } else {
            matrix
        };

        // A hidden layer, or one outside its time window, has no business
        // touching the canvas at all.
        let on_screen = local.is_some() && !layer.hidden;

        // A group's effects belong to everything inside it, so the group and its
        // children are drawn aside together and finished as one picture.
        let grouped = if on_screen && !layer.children.is_empty() && gpu.is_some() {
            effect_chain(layer, t, seconds, playhead_ms, ctx, matrix, before)
        } else {
            Vec::new()
        };
        let mut aside = (!grouped.is_empty()).then(|| {
            let _timed = crate::prof::span(crate::prof::Part::Buffers);
            Frame::new(ctx.canvas_w, ctx.canvas_h)
        });
        let below_group: &mut Frame = canvas;
        let target: &mut Frame = match aside.as_mut() {
            Some(frame) => frame,
            None => below_group,
        };

        if local.is_some() && !layer.hidden {
            // Video starts at the layer's own start, like the original: a layer
            // that begins halfway through the scene plays from its first frame.
            let time_s = ((playhead_ms - layer.start_time as f64) / 1000.0).max(0.0);
            let below = index
                .checked_sub(1)
                .and_then(|previous| layers.get(previous));
            if let Some(rep) = repeat_params(layer, t) {
                // Farthest copy first, so the original sits on top of its
                // trail. The lag only moves the content each copy shows; the
                // layer's own keyframes are read at `t` either way, because a
                // copy is the same layer and not a different moment of it.
                for i in (0..rep.count).rev() {
                    let copy = rep.copy(&xf, i);
                    let lag = rep.lag_ms * i as f64;
                    draw_one(
                        target,
                        layer,
                        ctx,
                        parent.mul(Mat::from_transform(&copy)),
                        parent
                            .mul(Mat::from_transform(&copy))
                            .mul(matrix.inverse().mul(before)),
                        grouped.is_empty(),
                        &copy,
                        t,
                        (time_s - lag / 1000.0).max(0.0),
                        playhead_ms - lag,
                        parent_opacity,
                        gpu,
                        media,
                    );
                }
            } else {
                match (layer.clipping_mask, below) {
                    (true, Some(below)) => {
                        // The mask is the layer underneath on its own, drawn the
                        // same way it would be for real — its transform, its
                        // children, its effects. Clipping to the composite instead
                        // would also clip to anything further back, and to the
                        // backdrop, which is not what the format says.
                        let mut mask = Frame::new(ctx.canvas_w, ctx.canvas_h);
                        draw_layers(
                            &mut mask,
                            std::slice::from_ref(below),
                            ctx,
                            scene,
                            playhead_ms,
                            gpu,
                            media,
                            parent,
                            parent_before,
                            parent_opacity,
                            parts,
                        );
                        let mut own = Frame::new(ctx.canvas_w, ctx.canvas_h);
                        draw_one(
                            &mut own,
                            layer,
                            ctx,
                            matrix,
                            before,
                            grouped.is_empty(),
                            &xf,
                            t,
                            time_s,
                            playhead_ms,
                            parent_opacity,
                            gpu,
                            media,
                        );
                        clip_by_alpha(&mut own, &mask);
                        composite(target, &own, layer.blend, ctx.bg);
                    }
                    _ => draw_one(
                        target,
                        layer,
                        ctx,
                        matrix,
                        before,
                        grouped.is_empty(),
                        &xf,
                        t,
                        time_s,
                        playhead_ms,
                        parent_opacity,
                        gpu,
                        media,
                    ),
                }
            }
        }

        // Children are drawn even when the group has no shape of its own.
        if !layer.children.is_empty() {
            let opacity = parent_opacity * xf.opacity;
            // The children inherit this layer's parts effects, computed on the
            // parent's clock: the stagger is a property of the group, not of
            // each child's own window.
            let child_parts = Parts::of(layer, t, seconds as f32);
            let child_parts =
                (child_parts.shake.is_some() || child_parts.grow.is_some()).then_some(child_parts);
            draw_layers(
                target,
                &layer.children,
                ctx,
                scene,
                playhead_ms,
                gpu,
                media,
                matrix,
                before,
                opacity,
                child_parts,
            );
        }

        if let (Some(gpu), Some(frame)) = (gpu, aside) {
            let comp = {
                let _timed = crate::prof::span(crate::prof::Part::Upload);
                grouped
                    .iter()
                    .any(am_render::needs_backdrop)
                    .then(|| gpu.upload(canvas))
            };
            let uploaded = {
                let _timed = crate::prof::span(crate::prof::Part::Upload);
                gpu.upload(&frame)
            };
            let out = {
                let _timed = crate::prof::span(crate::prof::Part::Passes);
                crate::prof::count_passes(grouped.len());
                am_render::apply_chain(
                    gpu,
                    uploaded,
                    &grouped,
                    LayerBox::default(),
                    comp.as_ref(),
                )
            };
            let read = {
                let _timed = crate::prof::span(crate::prof::Part::Readback);
                gpu.read(&out)
            };
            let _timed = crate::prof::span(crate::prof::Part::Stacking);
            composite(canvas, &read, layer.blend, ctx.bg);
        }
    }
}

/// The font store every text layer draws from.
///
/// One instance for the process: loading the system font index takes a couple
/// of hundred milliseconds, and doing it per layer per frame would dominate the
/// whole frame.
pub fn font_store() -> &'static std::sync::Mutex<am_text::FontStore> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<am_text::FontStore>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        std::sync::Mutex::new(am_text::FontStore::with_cache(am_text::default_font_dir()))
    })
}

/// Borrows the font store, ignoring a poisoned lock: a panic elsewhere must not
/// take text rendering down with it.
pub fn fonts() -> std::sync::MutexGuard<'static, am_text::FontStore> {
    font_store().lock().unwrap_or_else(|e| e.into_inner())
}

/// Adds a font file so the next frame can use it. Returns whether it parses:
/// a picked .ttf that is not a font should say so, not change nothing.
pub fn add_font(bytes: Vec<u8>) -> bool {
    let before = fonts().face_count();
    fonts().load_font_bytes(bytes);
    let added = fonts().face_count() > before;
    if added {
        forget_drawn_text();
    }
    added
}

/// Looks at the installed fonts again, for one installed while Mota was open.
pub fn refresh_fonts() {
    fonts().refresh();
    forget_drawn_text();
}

/// Counts changes to the set of fonts. It is part of every cached text picture's
/// key, so a frame being drawn while the fonts change cannot leave its stand-in
/// behind for the next one.
static FONT_CHANGES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn forget_drawn_text() {
    FONT_CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    clear_text_cache();
}

fn clear_text_cache() {
    if let Ok(mut cache) = text_cache().lock() {
        cache.clear();
    }
}

/// Font bytes a package carries, keyed by the hash its URI names.
pub fn add_font_asset(hash: &str, bytes: Vec<u8>) {
    fonts().insert_asset(hash, bytes);
}

fn text_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<Image>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<Image>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Project pixels per unit of a text layer's `size`. The app writes type sizes
/// in this smaller unit (18 is its default, and draws 54 pixels tall) while
/// `wrapWidth` is already in pixels.
const TEXT_UNIT: f32 = 3.0;

/// Shapes, lays out and rasterises a text layer into a picture, so it can go
/// through exactly the same path as a media layer.
///
/// That is the whole point of doing it this way: text becomes the *content* of
/// a layer rather than an overlay painted afterwards, which is what makes the
/// effect chain apply to it. A blur on a title smears the letters, because the
/// letters are what the layer is made of.
///
/// Cached by everything that changes the result, since re-rasterising every
/// frame would cost more than the compositing it feeds.
/// The bytes of the font a text layer asks for, or of a stand-in, with the
/// spec it asked for.
fn text_font(text: &TextContent) -> Option<(Vec<u8>, am_text::FontSpec)> {
    // A layer that names no font gets the app's own default, which falls back
    // like any other font that is not on this machine.
    let spec = am_text::FontSpec::parse(text.font.as_deref().unwrap_or("Roboto"));
    // A font that is not here still draws, in a stand-in, so the words and
    // their place can be read. The UI marks the layer as missing its font.
    // One lock for the whole chain: taking it twice in a statement deadlocks.
    let bytes = {
        let store = fonts();
        store.resolve(&spec).or_else(|| {
            [
                "Roboto",
                "Segoe UI",
                "Arial",
                "Helvetica",
                "DejaVu Sans",
                "Liberation Sans",
            ]
            .iter()
            // The stand-in is as heavy and as slanted as the one wanted.
            .find_map(|name| {
                store.resolve(&am_text::FontSpec {
                    weight: spec.weight,
                    italic: spec.italic,
                    ..am_text::FontSpec::parse(name)
                })
            })
        })
    }?;
    Some((bytes, spec))
}

/// A text layer's letters as outlines in the layer's own space, centred the way
/// the picture of them is, for turning the layer into shapes.
pub(crate) fn text_outlines(layer: &Layer, playhead_ms: f64) -> Option<Vec<Vec<[f32; 2]>>> {
    let LayerKind::Text(text) = &layer.kind else {
        return None;
    };
    let t = layer.local_time(playhead_ms).unwrap_or(0.0);
    let style = text_style(layer, t, playhead_ms);
    let size = text.size.sample(t) * TEXT_UNIT;
    let source = style.content.as_deref().unwrap_or(&text.content);
    if size.is_nan() || size <= 0.5 || source.trim().is_empty() {
        return None;
    }
    let (bytes, spec) = text_font(text)?;
    let _weight = am_text::at_weight(spec.weight);
    let wrap = text.wrap_width.filter(|w| *w > 0.5);
    let block = am_text::layout_styled(
        &bytes,
        source,
        size,
        wrap,
        text.align,
        size * style.tracking,
        style.line_spacing,
    )?;
    let out = am_text::outline::glyph_polygons(&bytes, &block, 2)?;
    let half = [out.width / 2.0, out.height / 2.0];
    Some(
        out.polygons
            .into_iter()
            .map(|poly| poly.into_iter().map(|[x, y]| [x - half[0], y - half[1]]).collect())
            .collect(),
    )
}

fn text_picture(text: &TextContent, t: f32, style: TextStyle) -> Option<std::sync::Arc<Image>> {
    let _timed = crate::prof::span(crate::prof::Part::Text);
    let size = text.size.sample(t) * TEXT_UNIT;
    let source = style.content.as_deref().unwrap_or(&text.content);
    if size.is_nan() || size <= 0.5 || source.trim().is_empty() {
        return None;
    }

    // `textprogress` reveals the string from its start; the cursor styles are a
    // separate drawn mark and are not modelled here.
    let content = if style.visible < 0.999 {
        let keep = (source.chars().count() as f32 * style.visible).round() as usize;
        source.chars().take(keep).collect::<String>()
    } else {
        source.to_string()
    };
    if content.trim().is_empty() {
        return None;
    }

    let key = format!(
        "{}|{:?}|{}|{:.2}|{:?}|{:?}|{:.3}|{:.3}|{:?}",
        FONT_CHANGES.load(std::sync::atomic::Ordering::Relaxed),
        text.font,
        content,
        size,
        text.wrap_width,
        text.align,
        style.tracking,
        style.line_spacing,
        style.chars
    );
    if let Some(hit) = text_cache().lock().ok()?.get(&key) {
        return Some(hit.clone());
    }

    let (bytes, spec) = text_font(text)?;
    let _weight = am_text::at_weight(spec.weight);
    let align = text.align;
    // The original leaves `wrapWidth` at 0 when the preset does not wrap.
    let wrap = text.wrap_width.filter(|w| *w > 0.5);
    let block = am_text::layout_styled(
        &bytes,
        &content,
        size,
        wrap,
        align,
        size * style.tracking,
        style.line_spacing,
    )?;
    let mask = am_text::rasterize_block_styled(&bytes, &block, 2, style.chars.as_ref())?;

    // White premultiplied with the coverage: the layer's own fill colour is
    // applied when the picture is sampled, so one mask serves any colour.
    let mut rgba = Vec::with_capacity(mask.coverage.len() * 4);
    for c in &mask.coverage {
        rgba.extend_from_slice(&[*c, *c, *c, *c]);
    }
    let image = std::sync::Arc::new(Image {
        width: mask.width,
        height: mask.height,
        rgba,
    });
    if let Ok(mut cache) = text_cache().lock() {
        // Bounded so a long animation over many strings cannot grow forever.
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(key, image.clone());
    }
    Some(image)
}

/// What the text-shaped effects on a layer ask of the layout.
#[derive(Clone, Debug)]
struct TextStyle {
    /// Extra advance per glyph, as a fraction of the type size.
    tracking: f32,
    line_spacing: f32,
    /// How much of the string is shown, 0..1.
    visible: f32,
    /// Set when a text effect rewrites the string — a counter, a timecode, a
    /// scramble. The layer's own `content` is only the seed then.
    content: Option<String>,
    /// Set when characters arrive one at a time, which is `texttransform`.
    chars: Option<am_text::CharStyle>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            tracking: 0.0,
            line_spacing: 1.0,
            visible: 1.0,
            content: None,
            chars: None,
        }
    }
}

/// What a group's own effects ask of the children it draws.
///
/// These are not pixel effects and they are not the layer's own transform
/// either: they act once per child, which is what makes a stack of shapes
/// scatter or grow one after another rather than all together.
#[derive(Clone, Copy, Debug, Default)]
struct Parts {
    /// `shakeparts`: how far a child is thrown, and how fast the pattern moves.
    shake: Option<(f32, f32)>,
    /// `growparts`: how far along the growth is, and how much the children are
    /// staggered by their depth.
    grow: Option<(f32, f32)>,
    /// The group's own clock, so the shake moves with the parent rather than
    /// with each child's own window.
    seconds: f32,
}

impl Parts {
    fn of(layer: &Layer, t: f32, seconds: f32) -> Self {
        let mut parts = Self {
            seconds,
            ..Default::default()
        };
        for effect in &layer.effects {
            match effect.id.as_str() {
                "com.alightcreative.effect.shakeparts" => {
                    parts.shake = Some((
                        effect.float_at("magnitude", t).unwrap_or(10.0),
                        effect.float_at("evolution", t).unwrap_or(0.0),
                    ));
                }
                "com.alightcreative.effect.growparts" => {
                    parts.grow = Some((
                        effect.float_at("progress", t).unwrap_or(0.0),
                        effect.float_at("depth", t).unwrap_or(1.0),
                    ));
                }
                _ => {}
            }
        }
        parts
    }
}

/// Applies the parts effects to one child, by its index among its siblings.
///
/// The index is the seed: two children of the same group must not shake
/// together, and a child must shake the same way on every frame it is at the
/// same place in the stack.
fn apply_parts(parts: &Parts, index: usize, count: usize, xf: &mut am_core::TransformSample) {
    if let Some((magnitude, evolution)) = parts.shake {
        let seed = index as f32 * 37.0 + evolution;
        let when = parts.seconds as f64;
        let nx = am_core::easing::simplex_noise(seed, when) as f32;
        let ny = am_core::easing::simplex_noise(seed + 100.0, when) as f32;
        xf.location[0] += nx * magnitude;
        xf.location[1] += ny * magnitude;
    }
    if let Some((progress, depth)) = parts.grow {
        // Each child arrives a little after the one before it: without the
        // stagger a group grows as one lump rather than as parts.
        let stagger = if count > 1 {
            index as f32 / (count - 1) as f32
        } else {
            0.0
        };
        let start = stagger * clamp01(depth);
        let local = ((progress - start) / (1.0 - start).max(0.001)).clamp(0.0, 1.0);
        let scale = local.max(0.0);
        xf.scale[0] *= scale;
        xf.scale[1] *= scale;
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 0.9)
}

/// What the drawing effects ask of a brush layer.
#[derive(Clone, Copy, Debug)]
struct BrushStyle {
    /// The part of every stroke that is drawn, 0..1.
    from: f32,
    to: f32,
    /// Width at the two ends, as multiples of the stroke's own width.
    width_from: f32,
    width_to: f32,
    /// `strokecolor` overrides the layer's fill.
    color: Option<[f32; 4]>,
}

impl Default for BrushStyle {
    fn default() -> Self {
        Self {
            from: 0.0,
            to: 1.0,
            width_from: 1.0,
            width_to: 1.0,
            color: None,
        }
    }
}

fn brush_style(layer: &Layer, t: f32) -> BrushStyle {
    let mut style = BrushStyle::default();
    for effect in &layer.effects {
        match effect.id.as_str() {
            "com.alightcreative.effects.drawing.progress" => {
                style.from = (effect.float_at("start", t).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
                style.to = (effect.float_at("end", t).unwrap_or(100.0) / 100.0).clamp(0.0, 1.0);
            }
            "com.alightcreative.effects.drawing.strokecolor" => {
                if let Some(c) = effect.prop("color").map(|p| p.as_color_at(t)) {
                    style.color = Some([c.r, c.g, c.b, c.a]);
                }
            }
            "com.alightcreative.effects.drawing.stroketaper" => {
                style.width_from = effect.float_at("start", t).unwrap_or(0.0).max(0.0);
                style.width_to = effect.float_at("end", t).unwrap_or(1.0).max(0.0);
            }
            _ => {}
        }
    }
    style
}

/// A stroke as a filled outline: the path offset by half its width on each
/// side. Widths taper along the length, which is what `stroketaper` changes.
fn ribbon(points: &[[f32; 2]], width: f32, style: &BrushStyle) -> Vec<[f32; 2]> {
    if points.len() < 2 {
        return Vec::new();
    }
    let mut lengths = Vec::with_capacity(points.len());
    let mut total = 0.0;
    lengths.push(0.0);
    for pair in points.windows(2) {
        total += (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
        lengths.push(total);
    }
    if total <= 0.0 {
        return Vec::new();
    }

    let mut left: Vec<[f32; 2]> = Vec::with_capacity(points.len());
    let mut right: Vec<[f32; 2]> = Vec::with_capacity(points.len());
    for (i, point) in points.iter().enumerate() {
        // The normal at a point comes from the segments either side of it, so a
        // corner does not pinch the ribbon to nothing.
        let before = if i > 0 {
            [point[0] - points[i - 1][0], point[1] - points[i - 1][1]]
        } else {
            [points[1][0] - point[0], points[1][1] - point[1]]
        };
        let after = if i + 1 < points.len() {
            [points[i + 1][0] - point[0], points[i + 1][1] - point[1]]
        } else {
            before
        };
        let mut dir = [before[0] + after[0], before[1] + after[1]];
        let len = dir[0].hypot(dir[1]);
        if len <= 1.0e-6 {
            dir = after;
            let len = dir[0].hypot(dir[1]);
            if len <= 1.0e-6 {
                continue;
            }
            dir = [dir[0] / len, dir[1] / len];
        } else {
            dir = [dir[0] / len, dir[1] / len];
        }
        let normal = [-dir[1], dir[0]];
        let along = lengths[i] / total;
        let half = width * 0.5 * (style.width_from + (style.width_to - style.width_from) * along);
        left.push([point[0] + normal[0] * half, point[1] + normal[1] * half]);
        right.push([point[0] - normal[0] * half, point[1] - normal[1] * half]);
    }
    if left.len() < 2 {
        return Vec::new();
    }
    right.reverse();
    left.extend(right);
    left
}

/// Renders a brush layer into a picture, the way a text layer is rendered.
///
/// Going through the picture path rather than adding a fourth kind of draw
/// means strokes get the whole effect chain for free: a blur on a drawing
/// blurs the ink, because the ink is what the layer is made of.
fn brush_picture(
    layer: &Layer,
    brush: &am_core::scene::BrushContent,
    t: f32,
    color: Option<Color>,
) -> Option<(std::sync::Arc<Image>, Vec<[f32; 2]>)> {
    let style = brush_style(layer, t);
    let mut polys: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for stroke in &brush.strokes {
        let piece = stroke.path.slice(style.from, style.to);
        if piece.points.len() < 2 {
            continue;
        }
        let poly = ribbon(&piece.points, stroke.width.max(0.1), &style);
        if poly.len() < 3 {
            continue;
        }
        for p in &poly {
            for i in 0..2 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
        polys.push(poly);
    }
    if polys.is_empty() || !min[0].is_finite() {
        return None;
    }

    let pad = 2.0;
    let width = ((max[0] - min[0]).ceil() + pad * 2.0).max(1.0) as u32;
    let height = ((max[1] - min[1]).ceil() + pad * 2.0).max(1.0) as u32;
    let mut frame = Frame::new(width, height);
    let shift = [pad - min[0], pad - min[1]];
    let white = Color::rgba(1.0, 1.0, 1.0, 1.0);
    for poly in &polys {
        let moved: Vec<[f32; 2]> = poly
            .iter()
            .map(|p| [p[0] + shift[0], p[1] + shift[1]])
            .collect();
        fill_polygon(&mut frame, &moved, white, 1.0);
    }

    // Coverage is the alpha the fill left behind; the mask itself is white, so
    // the layer's colour is applied when the picture is sampled.
    let mut rgba = Vec::with_capacity(frame.data.len());
    for px in frame.data.chunks_exact(4) {
        let a = px[3];
        rgba.extend_from_slice(&[a, a, a, a]);
    }
    let image = std::sync::Arc::new(Image {
        width,
        height,
        rgba,
    });
    let rect = vec![
        [min[0] - pad, min[1] - pad],
        [max[0] + pad, min[1] - pad],
        [max[0] + pad, max[1] + pad],
        [min[0] - pad, max[1] + pad],
    ];
    let _ = color;
    Some((image, rect))
}

fn text_style(layer: &Layer, t: f32, playhead_ms: f64) -> TextStyle {
    let mut style = TextStyle::default();

    if let LayerKind::Text(text) = &layer.kind {
        // String effects first: they decide what the layer says, and the
        // style effects below only decide how it is drawn.
        let written = am_core::textfx::content_of(layer, &text.content, t, playhead_ms / 1000.0);
        if written != text.content {
            style.content = Some(written);
        }
    }
    for effect in &layer.effects {
        match classify(&effect.id) {
            EffectKind::TextSpacing => {
                style.tracking = effect.float_at("letterspacing", t).unwrap_or(0.0);
                style.line_spacing = effect.float_at("linespacing", t).unwrap_or(1.0);
            }
            EffectKind::TextTransform => {
                // One range across the string, applied per character; the
                // defaults put every character in it.
                style.chars = Some(am_text::CharStyle {
                    start: effect.float_at("start", t).unwrap_or(0.0),
                    end: effect.float_at("end", t).unwrap_or(1.0),
                    phase: effect.float_at("phase", t).unwrap_or(0.0),
                    offset: effect
                        .point_at("offset", t)
                        .map(|p| [p[0], p[1]])
                        .unwrap_or([0.0, 0.0]),
                    angle: effect.float_at("angle", t).unwrap_or(0.0).to_radians(),
                    scale: effect.float_at("scale", t).unwrap_or(0.0),
                    stretch: effect.float_at("stretch", t).unwrap_or(0.0),
                    alpha: effect.float_at("alpha", t).unwrap_or(0.0),
                    seed: effect.float_at("seed", t).unwrap_or(0.0),
                    random_order: effect.float_at("randomOrder", t).unwrap_or(0.0) > 0.5,
                    ease_in: effect.float_at("easeIn", t).unwrap_or(0.0),
                    ease_out: effect.float_at("easeOut", t).unwrap_or(0.0),
                });
            }
            EffectKind::Counter
            | EffectKind::Timecode
            | EffectKind::TimeQuant
            | EffectKind::TextRand => {
                // Already applied when the string was read, above.
            }
            EffectKind::TextProgress => {
                let start = effect.float_at("start", t).unwrap_or(0.0);
                let end = effect.float_at("end", t).unwrap_or(1.0);
                style.visible = (end - start).clamp(0.0, 1.0);
            }
            _ => {}
        }
    }
    style
}

/// The point and direction at `progress` along a polyline.
///
/// Length is accumulated in order, so the point travels at a steady speed
/// instead of in step with the number of points — a path with a close pair of
/// points would otherwise crawl there and race everywhere else.
fn point_along(points: &[[f32; 2]], progress: f32) -> Option<([f32; 2], f32)> {
    if points.len() < 2 {
        return None;
    }
    let mut total = 0.0;
    for pair in points.windows(2) {
        total += (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
    }
    if total <= 0.0 {
        return None;
    }
    let want = progress.clamp(0.0, 1.0) * total;
    let mut walked = 0.0;
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = dx.hypot(dy);
        if walked + len >= want {
            let k = if len > 0.0 {
                (want - walked) / len
            } else {
                0.0
            };
            return Some(([a[0] + dx * k, a[1] + dy * k], dy.atan2(dx)));
        }
        walked += len;
    }
    let last = points[points.len() - 1];
    let prev = points[points.len() - 2];
    Some((last, (last[1] - prev[1]).atan2(last[0] - prev[0])))
}

/// `movealongpath`: the layer rides its own path.
///
/// The original ships three ids for the same script; all three read the same
/// parameters. `inset` is not modelled — it trims the ends of the path, which
/// matters only for open paths drawn with a gap, and no preset in the wilds of
/// the test set uses it.
fn move_along_path(layer: &Layer, xf: &mut am_core::TransformSample, t: f32) {
    for effect in &layer.effects {
        if !matches!(
            effect.id.as_str(),
            "com.alightcreative.effect.movealongpath"
                | "com.alightcreative.effect.movealongpath2"
                | "com.alightcreative.effect.movealongpath3"
        ) {
            continue;
        }
        let Some(d) = layer.path.as_deref() else {
            continue;
        };
        let Some(poly) = path::parse(d) else {
            continue;
        };
        let progress = effect.float_at("progress", t).unwrap_or(0.0);
        let Some((point, tangent)) = point_along(&poly.points, progress) else {
            continue;
        };
        // The path is written in the layer's own coordinates, so the point is
        // an offset from where the layer already sits.
        xf.location[0] += point[0];
        xf.location[1] += point[1];
        // Booleans arrive as real booleans, as numbers, or as the word: all
        // three spellings are in the wild, and only one of them samples.
        let turned = match effect.prop("tangent") {
            Some(am_core::scene::PropValue::Bool(b)) => *b,
            Some(am_core::scene::PropValue::Text(s)) => {
                matches!(s.trim(), "true" | "1" | "yes")
            }
            Some(prop) => prop.as_float_at(t) > 0.5,
            None => true,
        };
        if turned {
            xf.rotation += tangent;
        }
        let turned = effect.float_at("angle", t).unwrap_or(0.0).to_radians();
        if let Some(offset) = effect.prop("offset").map(|p| p.as_point_at(t)) {
            // The point rides the path, but the layer may also sit off it.
            let (c, s) = (turned.cos(), turned.sin());
            let (dx, dy) = (offset[0], offset[1]);
            xf.location[0] += c * dx - s * dy;
            xf.location[1] += s * dx + c * dy;
        }
    }
}

/// Renders a precomposition into a picture.
///
/// Not cached: a nested scene can animate, so its pixels change every frame.
/// The cost is one extra layer pass per frame per precomp, which is the price of
/// compositing it correctly rather than hoisting its children into the parent
/// where their transforms would be read in the wrong space.
fn nested_picture(
    inner: &Scene,
    ctx: &Ctx,
    gpu: Option<&Gpu>,
    media: Option<&MediaStore>,
    playhead_ms: f64,
) -> Option<std::sync::Arc<Image>> {
    let w = ((inner.width * ctx.scale).round() as u32).max(1);
    let h = ((inner.height * ctx.scale).round() as u32).max(1);
    let inner_ctx = Ctx {
        canvas_w: w,
        canvas_h: h,
        scale: ctx.scale,
        // The precomp's own centre, so its layers land where they were authored.
        scene_center: [inner.width * 0.5, inner.height * 0.5],
        fps: if inner.fps > 0.0 {
            inner.fps as f64
        } else {
            ctx.fps
        },
        // A precomposition has a background of its own; an erasing layer inside
        // it reveals that one, not the document's.
        bg: [
            inner.bg_color.r,
            inner.bg_color.g,
            inner.bg_color.b,
            inner.bg_color.a,
        ],
    };
    let mut frame = Frame::filled(
        w,
        h,
        [
            to_u8(inner.bg_color.r * inner.bg_color.a),
            to_u8(inner.bg_color.g * inner.bg_color.a),
            to_u8(inner.bg_color.b * inner.bg_color.a),
            to_u8(inner.bg_color.a),
        ],
    );
    draw_layers(
        &mut frame,
        &inner.layers,
        &inner_ctx,
        inner,
        playhead_ms,
        gpu,
        media,
        Mat::IDENTITY,
        Mat::IDENTITY,
        1.0,
        None,
    );
    unpremultiply(&mut frame);
    Some(std::sync::Arc::new(Image {
        width: w,
        height: h,
        rgba: frame.data,
    }))
}

/// The text block's outline, centred on the layer's own origin, which is where
/// the transform's `<location>` points.
fn text_polygon(image: &Image, ctx: &Ctx) -> Vec<[f32; 2]> {
    let _ = ctx;
    let half = [image.width as f32 / 2.0, image.height as f32 / 2.0];
    vec![
        [-half[0], -half[1]],
        [half[0], -half[1]],
        [half[0], half[1]],
        [-half[0], half[1]],
    ]
}

#[allow(clippy::too_many_arguments)]
fn draw_one(
    canvas: &mut Frame,
    layer: &Layer,
    ctx: &Ctx,
    matrix: Mat,
    // `matrix` a frame away, and whether this layer's effects are applied here
    // (a group's are applied by the caller, over its children too).
    before: Mat,
    finish: bool,
    xf: &am_core::TransformSample,
    t: f32,
    time_s: f64,
    playhead_ms: f64,
    parent_opacity: f32,
    gpu: Option<&Gpu>,
    media: Option<&MediaStore>,
) {
    // A media layer paints its picture; a text layer paints its letters, which
    // are rasterised into a picture so the rest of the path does not care which
    // it is; everything else paints a colour. A layer whose bytes never arrived
    // keeps the placeholder tint, so timing and layout can still be checked
    // instead of the frame going blank.
    let mut cover = false;
    let mut picture = media.and_then(|store| match &layer.fill {
        Fill::Media {
            uri,
            cover: fill_cover,
        } => {
            cover = *fill_cover;
            store
                .video_frame(uri, layer.source_ms(playhead_ms) / 1000.0)
                .or_else(|| store.image(uri))
        }
        _ => None,
    });
    let mut poly = layer_polygon(layer, ctx);
    let mut tint = None;
    // A precomposition is an entire scene drawn into a picture of its own, then
    // placed like any other layer content. Its own size decides the box, so a
    // 1080x1080 precomp inside a 1080x1920 document keeps its shape.
    if let LayerKind::Nested(inner) = &layer.kind {
        if let Some(image) = nested_picture(
            inner,
            ctx,
            gpu,
            media,
            layer.source_ms(playhead_ms),
        ) {
            // The picture is in preview pixels; the layer's own coordinates are
            // scene units, and at any scale but 1:1 those differ. Dividing by
            // the scale is what keeps a precomp covering its box in a 540-pixel
            // export exactly as it does at full size.
            let half = [
                image.width as f32 * 0.5 / ctx.scale,
                image.height as f32 * 0.5 / ctx.scale,
            ];
            poly = Some(vec![
                [-half[0], -half[1]],
                [half[0], -half[1]],
                [half[0], half[1]],
                [-half[0], half[1]],
            ]);
            picture = Some(image);
        }
    }
    if let LayerKind::Brush(brush) = &layer.kind {
        let stroke_color = brush_style(layer, t)
            .color
            .map(|c| Color::rgba(c[0], c[1], c[2], c[3]));
        if let Some((image, rect)) = brush_picture(layer, brush, t, stroke_color) {
            let colour = stroke_color.or_else(|| fill_color(layer, t));
            if let Some(c) = colour {
                tint = Some([c.r, c.g, c.b, c.a]);
            }
            poly = Some(rect);
            picture = Some(image);
        }
    }
    if let LayerKind::Text(text) = &layer.kind {
        let style = text_style(layer, t, playhead_ms);
        // Nothing to say is nothing to draw, not the placeholder box.
        let said = style.content.as_deref().unwrap_or(&text.content);
        if said.trim().is_empty() {
            return;
        }
        if let Some(image) = text_picture(text, t, style) {
            if let Some(color) = fill_color(layer, t) {
                // The mask is white; the preset's `fillColor` colours it.
                tint = Some([color.r, color.g, color.b, color.a]);
            }
            poly = Some(text_polygon(&image, ctx));
            picture = Some(image);
        }
    }
    let Some(poly) = poly else {
        return;
    };

    let color = if picture.is_some() {
        None
    } else {
        fill_color(layer, t)
    };
    // The gradient draws itself rather than a flat colour; `color` stays as the
    // flat average so the opacity early-out and the alpha still work.
    let gradient = match &layer.fill {
        Fill::Gradient(g) if picture.is_none() => Some(g),
        _ => None,
    };
    let Some(opacity) = picture
        .as_ref()
        .map(|_| {
            let tint_alpha = tint.map(|t| t[3]).unwrap_or(1.0);
            (tint_alpha * parent_opacity * xf.opacity).clamp(0.0, 1.0)
        })
        .or_else(|| color.map(|c| (c.a * parent_opacity * xf.opacity).clamp(0.0, 1.0)))
    else {
        return;
    };
    if opacity <= 0.002 {
        return;
    }

    // Layer-local to canvas pixels as one matrix — the transform's scene units,
    // then the preview's own scale and centring. It has to be a matrix and not
    // just a mapping for the polygon: the picture is sampled by inverting it,
    // and inverting the *unscaled* transform is only right at 1:1. At a
    // 720-pixel preview that mistake drew every photo about a third of its
    // size, which reads as a washed-out frame, not as a geometry bug.
    let canvas_mat = ctx.view().mul(matrix);
    let to_canvas = |p: [f32; 2]| canvas_mat.apply(p);
    let points: Vec<[f32; 2]> = poly.iter().map(|p| to_canvas(*p)).collect();

    let tile = picture
        .is_some()
        .then(|| Tile::of(layer, t, [ctx.canvas_w as f32 / ctx.scale, ctx.canvas_h as f32 / ctx.scale]))
        .flatten();
    let chain = if finish {
        effect_chain(layer, t, time_s, playhead_ms, ctx, matrix, before)
    } else {
        Vec::new()
    };
    let bounds = bbox(&poly);
    // `at` shifts the drawing, for a buffer with room around the canvas.
    let draw_at = |frame: &mut Frame, at: [f32; 2]| match (&picture, color) {
        (Some(image), _) => {
            // The picture is mapped through the layer's own inverse transform,
            // so rotation and scale carry the texture with them. A text mask
            // arrives white and gets the layer's fill colour here, which is why
            // one cached mask serves every colour.
            // A tiled layer repeats for as far as the frame goes, wherever
            // the layer itself has been moved to.
            let (w, h) = (frame.width as f32, frame.height as f32);
            let everywhere = [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]];
            let moved = shifted(&points, at);
            let points: &[[f32; 2]] = if tile.is_some() {
                &everywhere
            } else {
                &moved
            };
            draw_image(
                frame,
                points,
                bounds,
                Mat::translate(at).mul(canvas_mat),
                image,
                tint,
                opacity,
                cover,
                tile,
            );
        }
        (None, Some(color)) => {
            let points = shifted(&points, at);
            match gradient {
                Some(grad) => {
                    let mat = Mat::translate(at).mul(canvas_mat);
                    draw_gradient(frame, &points, bounds, mat, grad, opacity)
                }
                None => fill_polygon(frame, &points, color, opacity),
            }
        }
        (None, None) => {}
    };

    let draw = |frame: &mut Frame| draw_at(frame, [0.0, 0.0]);

    // Sizes of borders and shadows are in project pixels, whatever the
    // layer's own scale.
    let edges = crate::edges::of(layer, t, ctx.scale);

    match gpu {
        Some(gpu) if !chain.is_empty() => {
            // Effects run on the layer's own pixels before it is stacked: a
            // blur must not smear what is underneath.
            let mut layer_frame = {
                let _timed = crate::prof::span(crate::prof::Part::Buffers);
                Frame::new(ctx.canvas_w, ctx.canvas_h)
            };
            draw(&mut layer_frame);
            let bounds = layer_box(&poly, to_canvas, ctx.canvas_w, ctx.canvas_h);
            // The backdrop is the canvas as it stands, which is exactly what
            // sits below this layer — nothing has been stacked on top yet.
            let comp = {
                let _timed = crate::prof::span(crate::prof::Part::Upload);
                chain
                    .iter()
                    .any(am_render::needs_backdrop)
                    .then(|| gpu.upload(canvas))
            };
            // A turned card brings into view parts of the layer that were off
            // the canvas, so that pass gets a buffer with room around it.
            let turns = matches!(chain.first(), Some(PixelEffect::Flip { .. }));
            let (input, rest) = if turns {
                let _timed = crate::prof::span(crate::prof::Part::Passes);
                let (mx, my) = (ctx.canvas_w / 4, ctx.canvas_h / 4);
                let (w, h) = (ctx.canvas_w + 2 * mx, ctx.canvas_h + 2 * my);
                let at = [mx as f32, my as f32];
                let mut roomy = Frame::new(w, h);
                draw_at(&mut roomy, at);
                let box_ = layer_box(&poly, |p| Mat::translate(at).mul(canvas_mat).apply(p), w, h);
                let turned =
                    am_render::apply_chain(gpu, gpu.upload(&roomy), &chain[..1], box_, None);
                (
                    gpu.upload(&cropped(&gpu.read(&turned), mx, my, ctx)),
                    &chain[1..],
                )
            } else {
                let _timed = crate::prof::span(crate::prof::Part::Upload);
                (gpu.upload(&layer_frame), &chain[..])
            };
            let effected = {
                let _timed = crate::prof::span(crate::prof::Part::Passes);
                crate::prof::count_passes(rest.len());
                am_render::apply_chain(gpu, input, rest, bounds, comp.as_ref())
            };
            let mut done = {
                let _timed = crate::prof::span(crate::prof::Part::Readback);
                gpu.read(&effected)
            };
            let _timed = crate::prof::span(crate::prof::Part::Stacking);
            crate::edges::apply(&mut done, &edges);
            composite(canvas, &done, layer.blend, ctx.bg);
        }
        // A blended layer cannot be painted straight onto the canvas: it has to
        // meet the backdrop through its curve, so it is drawn aside first even
        // when it has no effects.
        _ if layer.blend != am_core::Blend::Normal || !edges.is_empty() => {
            let mut layer_frame = {
                let _timed = crate::prof::span(crate::prof::Part::Buffers);
                Frame::new(ctx.canvas_w, ctx.canvas_h)
            };
            draw(&mut layer_frame);
            let _timed = crate::prof::span(crate::prof::Part::Stacking);
            crate::edges::apply(&mut layer_frame, &edges);
            composite(canvas, &layer_frame, layer.blend, ctx.bg);
        }
        _ => draw(canvas),
    }
}

fn shifted(points: &[[f32; 2]], by: [f32; 2]) -> Vec<[f32; 2]> {
    points.iter().map(|p| [p[0] + by[0], p[1] + by[1]]).collect()
}

/// The canvas-sized middle of a buffer that has `mx`, `my` of room around it.
fn cropped(frame: &Frame, mx: u32, my: u32, ctx: &Ctx) -> Frame {
    let mut out = Frame::new(ctx.canvas_w, ctx.canvas_h);
    let (row, stride) = (ctx.canvas_w as usize * 4, frame.width as usize * 4);
    for y in 0..ctx.canvas_h as usize {
        let from = (y + my as usize) * stride + mx as usize * 4;
        out.data[y * row..(y + 1) * row].copy_from_slice(&frame.data[from..from + row]);
    }
    out
}

/// Axis-aligned bounds of a polygon in layer-local coordinates.
fn bbox(points: &[[f32; 2]]) -> [f32; 4] {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for p in points {
        for i in 0..2 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    if !min[0].is_finite() || !max[0].is_finite() {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [min[0], min[1], max[0], max[1]]
}

/// Textures the polygon with `image`.
///
/// Sampling runs backwards: for each covered pixel the screen position is taken
/// through the inverse of the layer transform to layer-local coordinates, then
/// normalised against the path's own bounding box. Doing it per pixel rather
/// than interpolating UVs across a mesh means the rotation and scale come out
/// exactly right, at the cost of one affine apply per pixel.
fn draw_image(
    frame: &mut Frame,
    points: &[[f32; 2]],
    bounds: [f32; 4],
    matrix: Mat,
    image: &Image,
    tint: Option<[f32; 4]>,
    alpha: f32,
    cover: bool,
    tile: Option<Tile>,
) {
    let [x0, y0, x1, y1] = bounds;
    let (w, h) = (x1 - x0, y1 - y0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let inverse = matrix.inverse();
    // Cover keeps the picture's proportions: it is scaled until the smaller
    // side fills the box and the rest hangs over the edge, so the visible span
    // of the texture shrinks on one axis.
    let span = if cover && image.width > 0 && image.height > 0 {
        let image_aspect = image.width as f32 / image.height as f32;
        let box_aspect = w / h;
        if image_aspect > box_aspect {
            [(box_aspect / image_aspect) as f32, 1.0]
        } else {
            [1.0, (image_aspect / box_aspect) as f32]
        }
    } else {
        [1.0, 1.0]
    };
    let _timed = crate::prof::span(crate::prof::Part::Photos);
    fill_polygon_with(frame, points, |sx, sy| {
        let local = inverse.apply([sx, sy]);
        let mut at = [(local[0] - x0) / w, (local[1] - y0) / h];
        if let Some(tile) = &tile {
            at = tile.source(at, w / h);
        }
        let u = 0.5 + (at[0] - 0.5) * span[0];
        let v = 0.5 + (at[1] - 0.5) * span[1];
        let mut px = image.sample(u, v);
        // A tinted sample is premultiplied, so scaling rgb and alpha by the
        // tint keeps the invariant the compositor relies on.
        if let Some(tint) = tint {
            for i in 0..3 {
                px[i] *= tint[i];
            }
            px[3] *= tint[3];
        }
        for c in &mut px {
            *c *= alpha;
        }
        px
    });
}

/// Fills the polygon with a gradient instead of one colour.
///
/// The gradient's `start`/`end` are normalised inside the layer's own box, so
/// the same inverse transform the picture path uses puts each screen pixel in
/// gradient space — which is why rotating the layer rotates the gradient with
/// it, for free, and why the box is the path's bounding box rather than the
/// canvas.
fn draw_gradient(
    frame: &mut Frame,
    points: &[[f32; 2]],
    bounds: [f32; 4],
    matrix: Mat,
    grad: &Gradient,
    alpha: f32,
) {
    let [x0, y0, x1, y1] = bounds;
    let (w, h) = (x1 - x0, y1 - y0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let inverse = matrix.inverse();
    let axis = [grad.end[0] - grad.start[0], grad.end[1] - grad.start[1]];
    let len2 = axis[0] * axis[0] + axis[1] * axis[1];
    let base_angle = axis[1].atan2(axis[0]);
    let (c0, c1) = (grad.start_color, grad.end_color);

    fill_polygon_with(frame, points, |sx, sy| {
        let local = inverse.apply([sx, sy]);
        let p = [(local[0] - x0) / w, (local[1] - y0) / h];
        let d = [p[0] - grad.start[0], p[1] - grad.start[1]];

        let t = match grad.kind {
            GradientKind::Linear => {
                // Protected against a zero-length axis, which a preset can
                // legitimately have before the user drags the handle.
                if len2 <= 1e-9 {
                    1.0
                } else {
                    (d[0] * axis[0] + d[1] * axis[1]) / len2
                }
            }
            GradientKind::Radial => {
                let r = len2.sqrt();
                if r <= 1e-9 {
                    1.0
                } else {
                    (d[0] * d[0] + d[1] * d[1]).sqrt() / r
                }
            }
            GradientKind::Sweep => {
                // Measured from the gradient's own handle so the visible seam
                // lands where the editor would have put it.
                let mut a = d[1].atan2(d[0]) - base_angle;
                while a < 0.0 {
                    a += std::f32::consts::TAU;
                }
                a % std::f32::consts::TAU / std::f32::consts::TAU
            }
        };

        let t = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let a = c0.a + (c1.a - c0.a) * t;
        let mut px = [
            c0.r + (c1.r - c0.r) * t,
            c0.g + (c1.g - c0.g) * t,
            c0.b + (c1.b - c0.b) * t,
        ];
        // Premultiplied, same invariant as every other source.
        for c in &mut px {
            *c *= a * alpha;
        }
        [px[0], px[1], px[2], a * alpha]
    });
}

/// The drawn polygon's bounding box in 0..1 UV. Effects that measure from the
/// layer's centre — vignette, pixelate — need to know where the layer is.
/// The layer's own box, mapped by its transform.
///
/// This is the original's `acLayerToScreen` pair: the effects that measure from
/// the layer's centre need the box in layer space, carried through the
/// transform, not the axis-aligned bounds of the drawn polygon. The two agree
/// while the layer is upright and diverge as soon as it rotates — the bounds
/// grow with the rotation, so a vignette on a rotated layer fades in the wrong
/// place and a pixelate gets the wrong cell size.
fn layer_box(
    local: &[[f32; 2]],
    to_canvas: impl Fn([f32; 2]) -> [f32; 2],
    canvas_w: u32,
    canvas_h: u32,
) -> LayerBox {
    let b = bbox(local);
    let [x0, y0, x1, y1] = b;
    if x1 <= x0 || y1 <= y0 {
        return LayerBox::default();
    }
    let (w, h) = (canvas_w.max(1) as f32, canvas_h.max(1) as f32);
    let c_local = [(x0 + x1) * 0.5, (y0 + y1) * 0.5];
    let (hx, hy) = ((x1 - x0) * 0.5, (y1 - y0) * 0.5);

    let center = to_canvas(c_local);
    let ex = to_canvas([c_local[0] + hx, c_local[1]]);
    let ey = to_canvas([c_local[0], c_local[1] + hy]);
    LayerBox {
        center: [center[0] / w, center[1] / h],
        // Differences, so the translation cancels and the layer's own axes
        // come through the rotation and scale intact.
        ex: [(ex[0] - center[0]) / w, (ex[1] - center[1]) / h],
        ey: [(ey[0] - center[0]) / w, (ey[1] - center[1]) / h],
    }
}

/// A `repeat` effect: how many copies of the layer to draw, and where.
///
/// This is a layer iterator, not a pixel pass — the original's own definition
/// says `shader=false` — because each copy has its own transform, its own
/// opacity and its own point in time. Sampling one texture several times would
/// give copies of the same frame instead of copies of an animation.
struct Repeat {
    count: i32,
    /// Offset of each copy from the one before, in scene units. Ignored by the
    /// radial and scatter variants, which place copies by angle.
    step: [f32; 2],
    /// `scale` per copy: below one, a trail that shrinks.
    shrink: f32,
    /// `alpha` per copy: below one, a trail that fades.
    fade: f32,
    /// One second per copy, if the effect asks for a lag.
    lag_ms: f64,
    /// `radius`, `startAngle`, `sweep` — copies on a circle.
    radial: Option<[f32; 3]>,
    /// `radius`, `seed` — copies scattered over a disc.
    scatter: Option<[f32; 2]>,
}

impl Repeat {
    /// The `i`-th copy's transform, and how far back in time it looks.
    fn copy(&self, xf: &am_core::TransformSample, i: i32) -> am_core::TransformSample {
        let k = i as f32;
        let delta = if let Some([radius, start, sweep]) = self.radial {
            let a = (start + sweep * k / self.count.max(1) as f32).to_radians();
            [a.sin() * radius, -a.cos() * radius]
        } else if let Some([radius, seed]) = self.scatter {
            // A hash rather than a random number: a copy has to land in the
            // same place on every frame or the scatter would crawl.
            let h = (k + 1.0) * 12.9898 + seed;
            let a = (h.sin() * 43_758.545).fract();
            let b = ((h * 1.7 + 4.1).sin() * 43_758.545).fract();
            [(a * 2.0 - 1.0) * radius, (b * 2.0 - 1.0) * radius]
        } else {
            [self.step[0] * k, self.step[1] * k]
        };
        let shrink = self.shrink.clamp(0.01, 4.0).powf(k);
        am_core::TransformSample {
            location: [xf.location[0] + delta[0], xf.location[1] + delta[1]],
            scale: [xf.scale[0] * shrink, xf.scale[1] * shrink],
            opacity: xf.opacity * self.fade.clamp(0.0, 1.0).powf(k),
            ..*xf
        }
    }
}

/// The ids the layer iterator answers to. They are not pixel passes, so they are
/// listed here rather than in `classify`.
pub(crate) const REPEAT_IDS: [&str; 7] = [
    "com.alightcreative.effects.repeat",
    "com.alightcreative.effects.repeat.echokf",
    "com.alightcreative.effects.repeat.grid",
    "com.alightcreative.effects.repeat.line",
    "com.alightcreative.effects.repeat.path",
    "com.alightcreative.effects.repeat.radial",
    "com.alightcreative.effects.repeat.scatter",
];

fn repeat_params(layer: &Layer, t: f32) -> Option<Repeat> {
    let effect = layer
        .effects
        .iter()
        .find(|e| REPEAT_IDS.contains(&e.id.as_str()))?;
    let float = |name: &str, default: f32| effect.float_at(name, t).unwrap_or(default);
    let point = |name: &str| {
        effect
            .prop(name)
            .map(|p| p.as_point_at(t))
            .unwrap_or([0.0, 0.0])
    };
    let count = float("count", 1.0).clamp(1.0, 48.0) as i32;
    if count <= 1 {
        return None;
    }
    let radial = effect.id.ends_with(".radial").then(|| {
        [
            float("radius", 300.0),
            float("startAngle", 0.0),
            float("sweep", 360.0),
        ]
    });
    let scatter = effect
        .id
        .ends_with(".scatter")
        .then(|| [float("radius", 300.0), float("scatterSeed", 0.0)]);
    // `line` and `grid` walk along `position`, the plain effect along `offset`.
    let step = if effect.id.ends_with(".line") || effect.id.ends_with(".grid") {
        point("position")
    } else {
        point("offset")
    };
    Some(Repeat {
        count,
        step,
        shrink: float("scale", 1.0),
        fade: float("alpha", 1.0),
        lag_ms: float("time", 0.0) as f64,
        radial,
        scatter,
    })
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

    /// The transform that undoes this one, so a screen position can be taken
    /// back to layer-local coordinates for texture sampling.
    fn inverse(&self) -> Mat {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        // A collapsed layer (zero scale) has no inverse; drawing nothing is the
        // right answer, and IDENTITY keeps the rest of the maths finite.
        if det.abs() < 1.0e-9 {
            return Mat::IDENTITY;
        }
        let (ia, ib, ic, id) = (d / det, -b / det, -c / det, a / det);
        Mat([ia, ib, ic, id, -(ia * e + ic * f), -(ib * e + id * f)])
    }
}

/// The pixel effects on this layer, resolved at time `t`, in the order the
/// original applies them. Effects that are not renderable are dropped so the
/// layer still appears.
///
/// `local` selects which half of the list to build: `locallyApplied="true"`
/// effects run on the layer's own pixels, the rest run on the composite after
/// the layer and its children are down.
fn skipped_for_debug(id: &str) -> bool {
    static SKIP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let list = SKIP.get_or_init(|| std::env::var("AM_SKIP_FX").unwrap_or_default());
    !list.is_empty() && list.split(',').any(|name| id.contains(name.trim()))
}

fn pixel_effects(
    layer: &Layer,
    t: f32,
    local: bool,
    seconds: f64,
    pixels: [f32; 2],
) -> Vec<PixelEffect> {
    layer
        .effects
        .iter()
        .filter(|effect| effect.locally_applied == local)
        // The layer's own tile is geometry, done while drawing it: see `Tile`.
        .filter(|effect| !is_own_tile(effect))
        // `AM_SKIP_FX=motionblur4,sharpen` drops effects by id substring. Only
        // for measuring where a render's time goes; it changes the picture, so
        // nothing in the app sets it.
        .filter(|effect| !skipped_for_debug(&effect.id))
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
                // `lift` copies the backdrop into the layer, weighted by the
                // layer's coverage; the effects after it then grade the whole
                // frame. `fill=0` is the common case and means pass-through.
                EffectKind::Lift => PixelEffect::Lift {
                    fill: float("fill", 0.0),
                },
                // `motionblur4` needs the layer's velocity, which only the
                // renderer knows when it calls back. Placed here so it keeps its
                // position in the chain; the numbers are filled in afterwards.
                EffectKind::MotionBlur => {
                    // A zero tune switches the effect off, the way the original
                    // short-circuits.
                    (float("tune", 1.0) > 0.001).then_some(PixelEffect::MotionBlur {
                        motion_x: [0.0; 3],
                        motion_y: [0.0; 3],
                    })?
                }
                EffectKind::Noise => {
                    let amount = float("amount", 0.5);
                    let frozen = float("freeze", 0.0) > 0.5;
                    // Grain that never changes reads as a dirty lens; the app
                    // reseeds it every frame unless asked to freeze.
                    let seed =
                        float("seed", 0.0) + if frozen { 0.0 } else { seconds as f32 * 24.0 };
                    PixelEffect::Noise {
                        amount,
                        mono: float("mono", 1.0) > 0.5,
                        extremes: float("extremes", 0.0) > 0.5,
                        seed,
                        pixels,
                    }
                }
                EffectKind::FindEdges => PixelEffect::FindEdges {
                    smoothing: float("smoothing", 1.0),
                    threshold: float("threshold", 0.0),
                    invert: float("invert", 0.0) > 0.5,
                    pixels,
                },
                EffectKind::Mirror => PixelEffect::Mirror {
                    strength: float("strength", 0.0),
                    angle: float("angle", 0.0),
                    offset: float("offset", 0.0),
                    center: effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.5, 0.5]),
                },
                EffectKind::Tile => PixelEffect::Tile {
                    scale: float("scale", 1.0),
                    phase: float("phase", 0.0),
                    angle: float("angle", 0.0),
                    mirror: float("mirror", 0.0) > 0.5,
                },
                // Text effects are not pixels: they change the string or the
                // layout before anything is rasterised.
                EffectKind::MoveAlongPath
                | EffectKind::Shakeparts
                | EffectKind::Growparts
                | EffectKind::Morphpath
                | EffectKind::Facemotion
                | EffectKind::TextSpacing
                | EffectKind::TextProgress
                | EffectKind::TextTransform
                | EffectKind::Counter
                | EffectKind::Timecode
                | EffectKind::TimeQuant
                | EffectKind::TextRand => return None,
                EffectKind::ChannelMap => PixelEffect::ChannelMap {
                    red: float("red", 0.0),
                    green: float("green", 1.0),
                    blue: float("blue", 2.0),
                    alpha: float("alpha", 3.0),
                },
                EffectKind::HsvChannelMap => PixelEffect::HsvChannelMap {
                    hue: float("hue", 0.0),
                    sat: float("sat", 1.0),
                    val: float("val", 2.0),
                    alpha: float("alpha", 3.0),
                },
                EffectKind::LumaStamper => {
                    let colour = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.33, 0.4, 1.0));
                    PixelEffect::LumaStamper {
                        clip_low: float("clipLow", 0.0),
                        clip_high: float("clipHigh", 1.0).max(0.01),
                        gamma: float("gamma", 1.0),
                        invert: float("invert", 0.0) > 0.5,
                        color: [colour.r, colour.g, colour.b],
                    }
                }
                EffectKind::RgbMixer => {
                    let row = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::RgbMixer {
                        offset: float("offset", 0.0),
                        gamma: float("gamma", 1.0),
                        rows: [
                            row("rmix", Color::rgba(1.0, 0.0, 0.0, 1.0)),
                            row("gmix", Color::rgba(0.0, 1.0, 0.0, 1.0)),
                            row("bmix", Color::rgba(0.0, 0.0, 1.0, 1.0)),
                        ],
                    }
                }
                EffectKind::SpectralMap => {
                    let colour = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::SpectralMap {
                        phase: float("phase", 0.0),
                        repeat: float("repeat", 1.0),
                        alpha: float("alpha", 1.0),
                        squeeze: float("squeeze", 0.0),
                        reverse: float("reverse", 0.0) > 0.5,
                        colors: [
                            colour("redColor", Color::rgba(1.0, 0.0, 0.0, 1.0)),
                            colour("greenColor", Color::rgba(0.0, 1.0, 0.0, 1.0)),
                            colour("blueColor", Color::rgba(0.0, 0.0, 1.0, 1.0)),
                        ],
                    }
                }
                EffectKind::ChromaKeyAdv => {
                    let slot = |n: usize| {
                        let colour = |name: &str| {
                            effect
                                .prop(name)
                                .map(|p| p.as_color_at(t))
                                .unwrap_or(Color::rgba(0.0, 1.0, 0.0, 1.0))
                        };
                        let i = n + 1;
                        let c = colour(&format!("c{i}color"));
                        let on = float(&format!("c{i}active"), 0.0) > 0.5;
                        let t = float(&format!("c{i}threshold"), 0.1);
                        ([c.r, c.g, c.b], on, t)
                    };
                    let (k0, a0, t0) = slot(0);
                    let (k1, a1, t1) = slot(1);
                    let (k2, a2, t2) = slot(2);
                    PixelEffect::ChromaKeyAdv {
                        keys: [k0, k1, k2],
                        active: [a0, a1, a2],
                        thresholds: [t0, t1, t2],
                        show_mask: float("showMask", 0.0) > 0.5,
                    }
                }
                EffectKind::FillBehind => {
                    let tint = effect
                        .prop("tintColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.33, 0.4, 1.0));
                    PixelEffect::FillBehind {
                        strength: float("strength", 0.3),
                        feather: float("feather", 0.05),
                        alpha: float("alpha", 1.0),
                        brightness: float("brightness", 0.0),
                        tint: float("tintStrength", 0.0),
                        tint_color: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::VrPlayer => PixelEffect::VrPlayer {
                    dist: float("dist", 1.0),
                    scale: float("scale", 1.0).max(0.05),
                },
                EffectKind::VrCombined => PixelEffect::VrCombined {
                    dist: float("dist", 1.0),
                    flatten: float("flatten", 0.0) > 0.5,
                },
                EffectKind::Transform => {
                    let offset = effect
                        .point_at("offset", t)
                        .map(|p| [p[0] / 1000.0, p[1] / 1000.0])
                        .unwrap_or([0.0, 0.0]);
                    let colour = effect
                        .prop("fillColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    PixelEffect::Transform {
                        scale: float("scale", 1.0).max(0.001),
                        angle: float("angle", 0.0),
                        offset,
                        alpha: float("alpha", 1.0),
                        tint: [colour.r, colour.g, colour.b],
                    }
                }
                EffectKind::Bumpmap => {
                    let dir = effect
                        .point_at("lightDir", t)
                        .map(|p| [p[0] / 100.0, p[1] / 100.0])
                        .unwrap_or([0.75, -0.75]);
                    let colour = effect
                        .prop("lightColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    PixelEffect::Bumpmap {
                        height: float("height", 0.1),
                        intensity: float("lightIntensity", 1.0),
                        ambient: float("ambient", 0.6),
                        spec: float("spec", 30.0),
                        light: [dir[0], dir[1], 0.0],
                        depth: float("lightDepth", 600.0) / 1000.0,
                        tint: [colour.r, colour.g, colour.b],
                    }
                }
                EffectKind::Ribbon => {
                    let tint = effect
                        .prop("tintColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.53, 0.8, 1.0, 1.0));
                    let colour = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::Ribbon {
                        phase: float("phase", 0.0),
                        smoothing: float("smoothing", 0.01),
                        angle: float("angle", 0.0).to_radians(),
                        tint: float("tint", 0.0),
                        frequency: float("frequency", 3.0),
                        amplitude: float("amplitude", 0.2),
                        offset: float("offset", 0.0),
                        width: float("width", 0.2),
                        punchout: float("punchout", 0.0) > 0.5,
                        tint_color: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::ContourStrips => {
                    let end = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::ContourStrips {
                        amount: float("amount", 10.0),
                        height: 1.0,
                        thickness: float("thickness", 0.005) * 10.0,
                        invert: float("invert", 0.0) > 0.5,
                        phase: float("phase", 0.0),
                        ends: [
                            end("color1", Color::rgba(1.0, 0.6, 0.2, 1.0)),
                            end("color2", Color::rgba(0.67, 0.2, 0.6, 1.0)),
                        ],
                    }
                }
                EffectKind::ElectricEdges => {
                    let end = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::ElectricEdges {
                        frequency: float("complexity", 2.0),
                        strength: float("strength", 0.1).max(float("glowAlpha", 0.5)),
                        evolution: float("evolution", 0.0),
                        ends: [
                            end("color1", Color::rgba(1.0, 0.47, 1.0, 1.0)),
                            end("color2", Color::rgba(0.87, 0.73, 0.67, 1.0)),
                        ],
                    }
                }
                EffectKind::VolumetricClouds => {
                    let colour = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    let camera = effect
                        .prop("camera")
                        .map(|p| p.as_vec3_at(t))
                        .unwrap_or([0.0, 100.0, -100.0]);
                    PixelEffect::VolumetricClouds {
                        octaves: float("octaves", 6.0),
                        depth: float("densityParam", 0.0) + 1.0,
                        seed: float("seed", 0.0),
                        fill: float("fill", 0.0) + 1.0,
                        drift: [camera[0] / 100.0, camera[1] / 100.0],
                        colors: [
                            colour("shadowColor", Color::rgba(0.0, 0.0, 0.0, 1.0)),
                            colour("lightColor", Color::rgba(1.0, 1.0, 1.0, 1.0)),
                        ],
                    }
                }
                EffectKind::Ominodiff => {
                    let colour = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::Ominodiff {
                        amount: float("alpha", 1.0),
                        steps: float("steps", 35.0),
                        angle: float("angle", 0.0).to_radians(),
                        evolution: float("strength", 1.0) * 0.0 + seconds as f32,
                        falloff: float("errorFalloff", 0.0),
                        colors: [
                            colour("color1", Color::rgba(0.0, 0.0, 0.0, 1.0)),
                            colour("color2", Color::rgba(0.33, 0.33, 1.0, 1.0)),
                            colour("color3", Color::rgba(0.33, 1.0, 0.33, 1.0)),
                            colour("color4", Color::rgba(0.33, 1.0, 1.0, 1.0)),
                        ],
                    }
                }
                EffectKind::SoftShadow => {
                    let colour = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 0.67));
                    PixelEffect::SoftShadow {
                        radius: float("radius", 5.0) + float("sigma", 1.0),
                        dx: float("sdx", 5.0),
                        dy: float("sdy", 5.0),
                        alpha: float("alpha", 1.0),
                        canvas: pixels,
                        color: [colour.r, colour.g, colour.b, colour.a],
                    }
                }
                EffectKind::HalftoneDotsCmyk => PixelEffect::HalftoneDotsCmyk {
                    amount: float("amount", 100.0).max(1.0),
                    strength: float("strength", 0.5),
                    angle: float("angle", 45.0),
                    phase: float("phase", 0.5),
                },
                EffectKind::HalftoneLines => {
                    let ink = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::HalftoneLines {
                        amount: float("amount", 100.0).max(1.0),
                        strength: float("strength", 0.5),
                        angle: float("angle", 45.0),
                        phase: float("phase", 0.0),
                        inks: [
                            ink("color1", Color::rgba(0.07, 0.2, 0.33, 1.0)),
                            ink("color2", Color::rgba(1.0, 0.93, 0.87, 1.0)),
                        ],
                    }
                }
                EffectKind::WarpBlur => PixelEffect::WarpBlur {
                    intensity: float("intensity", 0.25),
                    evolution: float("evolution", 0.0),
                    scale: float("scale", 1.0),
                    direction: float("direction", 4.0),
                },
                EffectKind::ContourGrad => {
                    let end = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::ContourGrad {
                        width: float("width", 25.0) / 100.0,
                        offset: float("offset", 0.0),
                        alpha: float("alpha", 1.0),
                        fill: float("fill", 1.0),
                        reverse: float("fade", 0.0) > 0.5,
                        ends: [
                            end("color1", Color::rgba(0.98, 0.91, 0.4, 1.0)),
                            end("color2", Color::rgba(0.95, 0.4, 0.32, 1.0)),
                        ],
                    }
                }
                EffectKind::Diff => PixelEffect::Diff,
                EffectKind::Glass => {
                    let tint = effect
                        .prop("color_d")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    let body = effect
                        .prop("color_s")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    PixelEffect::Glass {
                        // The radius is in points, like every other length here.
                        radius: (float("radius", 50.0) / 1000.0).max(0.005),
                        refract: float("refract", 0.2),
                        spec: float("spec", 30.0),
                        fill: float("fill", 0.0),
                        light: float("intensity_d", 0.1) + float("lightIntensity", 1.0),
                        shine: float("intensity_s", 0.9) + float("lightShine", 0.8),
                        canvas: pixels,
                        tint: [tint.r, tint.g, tint.b],
                        body: [body.r, body.g, body.b],
                    }
                }
                EffectKind::SpillCleanup => {
                    let key = effect
                        .prop("keyColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 1.0, 0.0, 1.0));
                    PixelEffect::SpillCleanup {
                        strength: float("strength", 0.02).clamp(0.0, 1.0),
                        key: [key.r, key.g, key.b],
                    }
                }
                EffectKind::LensFlare => {
                    let point = effect
                        .prop("position")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0 + 0.5, p[1] / 1000.0 + 0.5])
                        .unwrap_or([0.75, 0.25]);
                    let colour = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::LensFlare {
                        position: point,
                        radius: float("radius", 1.0),
                        brightness: float("brightness", 3.0),
                        shine: float("shine", -0.8),
                        points: float("pointCount", 6.0),
                        alpha: float("alpha", 1.0),
                        canvas: pixels,
                        color: [colour.r, colour.g, colour.b],
                    }
                }
                EffectKind::EnergyBeam => {
                    let point = |name: &str, d: [f32; 2]| {
                        effect
                            .prop(name)
                            .map(|p| p.as_point_at(t))
                            .map(|p| [p[0] / 1000.0 + 0.5, p[1] / 1000.0 + 0.5])
                            .unwrap_or(d)
                    };
                    let colour = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::EnergyBeam {
                        start: point("start", [0.3, 0.3]),
                        end: point("end", [0.7, 0.7]),
                        spread: float("spread", 40.0),
                        glow: float("glowAlpha", 0.5),
                        halo: float("haloAlpha", 0.3),
                        progress: float("progress", 0.5),
                        jitter: float("randness", 0.0) + float("vstr", 0.02) * 10.0,
                        canvas: pixels,
                        inner: colour("color1", Color::rgba(1.0, 0.47, 1.0, 1.0)),
                        outer: colour("color2", Color::rgba(0.87, 0.73, 0.67, 1.0)),
                        edge: colour("color3", Color::rgba(1.0, 0.47, 1.0, 1.0)),
                    }
                }
                EffectKind::ShapeField => {
                    let colour = |name: &str, d: Color| {
                        let c = effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::ShapeField {
                        size: float("shapeSize", 0.5),
                        angle: float("shapeAngle", 0.0).to_radians(),
                        size_variance: float("sizeVariance", 0.5),
                        fade: float("fade", 1.0),
                        layers: float("layerCount", 15.0),
                        alpha: float("alpha", 1.0),
                        seed: float("seed", 0.0),
                        canvas: pixels,
                        colors: [
                            colour("color1", Color::rgba(1.0, 0.33, 0.67, 1.0)),
                            colour("color2", Color::rgba(0.33, 0.67, 1.0, 1.0)),
                            colour("color3", Color::rgba(1.0, 0.67, 0.33, 1.0)),
                        ],
                    }
                }
                EffectKind::Wipe => PixelEffect::Wipe {
                    start: float("start", 0.0),
                    end: float("end", 100.0),
                    angle: float("angle", 0.0),
                    feather: float("feather", 0.0),
                    reverse: float("reverse", 0.0) > 0.5,
                },
                EffectKind::RadialWipe => {
                    let centre = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0 + 0.5, p[1] / 1000.0 + 0.5])
                        .unwrap_or([0.5, 0.5]);
                    PixelEffect::RadialWipe {
                        progress: float("progress", 45.0),
                        offset: float("offset", 0.0),
                        direction: float("direction", 0.0),
                        feather: float("feather", 0.0),
                        centre,
                        reverse: float("reverse", 0.0) > 0.5,
                    }
                }
                EffectKind::ChromaticZoom => {
                    let centre = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0 + 0.5, p[1] / 1000.0 + 0.5])
                        .unwrap_or([0.5, 0.5]);
                    PixelEffect::ChromaticZoom {
                        strength: float("strength", 0.15),
                        aberration: float("adaptive", 1.0) * 0.5,
                        centre,
                    }
                }
                EffectKind::ChromaticVortex => {
                    let centre = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0 + 0.5, p[1] / 1000.0 + 0.5])
                        .unwrap_or([0.5, 0.5]);
                    PixelEffect::ChromaticVortex {
                        strength: float("strength", 0.1),
                        radius: float("radius", 0.3),
                        aberration: float("colorAberration", 0.15),
                        centre,
                    }
                }
                EffectKind::MagnifyBg => PixelEffect::MagnifyBg {
                    scale: float("scale", 1.0),
                    sample: float("sample", 1.0),
                },
                EffectKind::RadialShadow => {
                    let light = effect
                        .prop("light")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0 + 0.5, p[1] / 1000.0 + 0.5])
                        .unwrap_or([0.5, 0.4]);
                    let colour = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    PixelEffect::RadialShadow {
                        size: float("size", 0.25),
                        alpha: float("alpha", 0.1) * 4.0,
                        softness: float("fade", 0.0),
                        light,
                        color: [colour.r, colour.g, colour.b],
                    }
                }
                EffectKind::LightGlow => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.33, 0.4, 1.0));
                    PixelEffect::LightGlow {
                        strength: float("strength", 0.25),
                        intensity: float("intensity", 1.0),
                        threshold: float("threshold", 0.7),
                        alpha: float("alpha", 0.75),
                        tint: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::EdgeGlow => {
                    let tint = effect
                        .prop("fillColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.53, 1.0, 1.0));
                    PixelEffect::EdgeGlow {
                        smoothing: float("smoothing", 5.0),
                        threshold: float("threshold", 0.7),
                        invert: float("invert", 0.0) > 0.5,
                        strength: float("strength", 0.1),
                        spread: float("spread", 1.5),
                        brightness: float("brightness", 0.0) + float("gamma", 1.0),
                        tint: [tint.r, tint.g, tint.b],
                        pixel: 1.0 / pixels[0].max(1.0),
                    }
                }
                EffectKind::RoughenEdges => {
                    let offs = float("offs", 0.0) + float("evolution", 0.0);
                    PixelEffect::RoughenEdges {
                        strength: float("strength", 0.2),
                        scale: float("scale", 1.0),
                        evolution: [offs, seconds as f32 * 0.5 + float("seed", 0.0)],
                        canvas: pixels[0].max(1.0),
                    }
                }
                EffectKind::MatteFringe => {
                    let colour = effect
                        .prop("excludeColor1")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.87, 0.47, 0.33, 1.0));
                    PixelEffect::MatteFringe {
                        thickness: float("thickness", 5.0),
                        feather: float("feather", 0.5),
                        alpha: float("feather", 0.5).max(0.2),
                        color: [colour.r, colour.g, colour.b],
                        canvas: pixels[0].max(1.0),
                    }
                }
                EffectKind::HexArray => {
                    let colour = |name: &str, d: Color| {
                        effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d)
                    };
                    let c1 = colour("color1", Color::rgba(0.0, 0.0, 1.0, 1.0));
                    let c2 = colour("color2", Color::rgba(1.0, 0.0, 0.0, 1.0));
                    let c3 = colour("color3", Color::rgba(0.0, 1.0, 0.0, 1.0));
                    PixelEffect::HexArray {
                        size: float("size", 10.0),
                        stretch: float("stretch", 1.0),
                        line_width: float("lineWidth", 0.1),
                        feather: float("feather", 0.05),
                        angle: float("angle", 0.0),
                        seed: float("test", 0.0),
                        mode: float("colorMode", 1.0),
                        color1: [c1.r, c1.g, c1.b],
                        color2: [c2.r, c2.g, c2.b],
                        color3: [c3.r, c3.g, c3.b],
                    }
                }
                EffectKind::HexWarp => {
                    let stretch = effect
                        .prop("stretch")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([1.0, 1.0]);
                    let mode = if effect.id.ends_with("hextile") {
                        0.0
                    } else if effect.id.ends_with("hexrotate") {
                        1.0
                    } else {
                        2.0
                    };
                    PixelEffect::HexWarp {
                        mode,
                        size: float("size", 30.0) * 0.1,
                        rotate: float("rotate", 45.0),
                        strength: float("strength", 0.1) + (stretch[0] - 1.0) * 0.0,
                        angle: float("angle", 0.0) + float("warpAngle", 0.0),
                        seed: float("seed", 0.0),
                    }
                }
                EffectKind::BlockNoise => {
                    let offset = effect
                        .prop("position")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0, p[1] / 1000.0])
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::BlockNoise {
                        size: float("size", 20.0),
                        stretch: float("stretch", 0.0),
                        amount: float("amount", 0.25),
                        overshoot: float("overshoot", 2.0),
                        mono: float("mono", 0.0) > 0.5,
                        extremes: float("extremes", 0.0) > 0.5,
                        offset,
                    }
                }
                EffectKind::Grunge => {
                    let tint = effect
                        .prop("t1color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.33, 0.4, 1.0));
                    PixelEffect::Grunge {
                        strength: float("strength", 0.35),
                        grain: float("t1grain", 1.0),
                        scale: float("t1scale", 1.0),
                        burn: float("t1burn", 0.5),
                        seed: float("t1offset", 0.0),
                        tint: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::Tunnel => {
                    let centre = effect
                        .prop("center")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0, p[1] / 1000.0])
                        .unwrap_or([0.0, 0.0]);
                    let fog_colour = effect
                        .prop("fogColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    PixelEffect::Tunnel {
                        depth: float("depth", 0.3),
                        phase: float("phase", 0.0) + seconds as f32,
                        fog: float("fog", 1.0),
                        centre,
                        fog_color: [fog_colour.r, fog_colour.g, fog_colour.b],
                    }
                }
                EffectKind::Rays => {
                    let centre = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0 + 0.5, p[1] / 1000.0 + 0.5])
                        .unwrap_or([0.5, 0.5]);
                    let tint = effect
                        .prop("fillColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::Rays {
                        strength: float("strength", 0.15),
                        intensity: float("intensity", 1.0),
                        threshold: float("threshold", 0.6),
                        centre,
                        quality: float("quality", 150.0),
                        tint: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::Lightning => {
                    let point = |name: &str, d: [f32; 2]| {
                        effect
                            .prop(name)
                            .map(|p| p.as_point_at(t))
                            .map(|p| [p[0] / 800.0 + 0.5, p[1] / 800.0 + 0.5])
                            .unwrap_or(d)
                    };
                    let c1 = effect
                        .prop("color1")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 1.0, 1.0));
                    let c2 = effect
                        .prop("color2")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.0, 0.0, 1.0));
                    PixelEffect::Lightning {
                        start: point("start", [0.1, 0.1]),
                        end: point("end", [0.9, 0.9]),
                        intensity: float("intensity", 1.0),
                        glow: float("glow", 1.0) * 0.03,
                        core: float("core", 1.0) * 0.006,
                        alpha: float("alpha", 1.0),
                        evolution: float("evolution", 0.0) + seconds as f32,
                        seed: float("seed", 0.0),
                        count: float("count", 6.0),
                        color1: [c1.r, c1.g, c1.b],
                        color2: [c2.r, c2.g, c2.b],
                    }
                }
                EffectKind::PageCurl => {
                    let back = effect
                        .prop("backColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.53, 0.53, 0.53, 1.0));
                    PixelEffect::PageCurl {
                        progress: float("progress", 0.4),
                        radius: float("radius", 0.1),
                        angle: float("angle", 38.0),
                        alpha: float("alpha", 1.0),
                        back_alpha: float("backAlpha", 1.0),
                        shine: float("shineAlpha", 1.0),
                        shadow: float("dropShadowAlpha", 0.8),
                        back_color: [back.r, back.g, back.b],
                    }
                }
                EffectKind::Feather => PixelEffect::Feather {
                    // `strength` is a fraction of the canvas, like the blur
                    // family's, so a feather keeps its look at any resolution.
                    radius: float("strength", 0.15) * 0.25,
                    iterations: float("iter", 3.0),
                    pixels,
                },
                EffectKind::InnerBlur => PixelEffect::InnerBlur {
                    radius: float("strength", 0.15) * 0.25,
                    iterations: float("iter", 2.0),
                    pixels,
                },
                EffectKind::MaskBlur => PixelEffect::MaskBlur {
                    radius: float("strength", 0.35) * 0.25,
                    channel: float("channel", 0.0),
                    pixels,
                },
                EffectKind::MatteChoke => PixelEffect::MatteChoke {
                    // Choke is in the source's own points, and the canvas is a
                    // thousand of them across by convention.
                    choke: float("choke", 5.0),
                    feather: float("feather", 0.0) / 100.0,
                    invert: float("invert", 0.0) > 0.5,
                    pixels,
                },
                EffectKind::SolidMatte => {
                    let colour = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::SolidMatte {
                        alpha: float("alpha", 1.0),
                        punchout: float("punchout", 0.0) > 0.5,
                        color: [colour.r, colour.g, colour.b, colour.a],
                    }
                }
                EffectKind::DifferenceMatte => PixelEffect::DifferenceMatte,
                EffectKind::Turbulence => {
                    let colour = |name: &str, d: Color| {
                        effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d)
                    };
                    let c1 = colour("color1", Color::rgba(0.0, 0.0, 0.0, 1.0));
                    let c2 = colour("color2", Color::rgba(1.0, 1.0, 1.0, 1.0));
                    let offs = effect
                        .prop("offs")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::Turbulence {
                        scale: float("scale", 1.0),
                        intensity: float("intensity", 1.0),
                        octaves: float("octaves", 6.0),
                        evolution: float("evolution", 0.0) + offs[0] + seconds as f32,
                        stretch: float("stretch", 0.0),
                        seed: float("seed", 0.0) + offs[1],
                        seconds: seconds as f32,
                        color1: [c1.r, c1.g, c1.b],
                        color2: [c2.r, c2.g, c2.b],
                    }
                }
                EffectKind::FractalWarp => PixelEffect::FractalWarp {
                    gain: float("GAIN", 0.452),
                    lacunarity: float("LACUNARITY", 4.012),
                    amp: float("AMP", -0.5),
                    freq: float("FREQ", 1.352),
                    speed: float("SPEED", 1.0),
                    luma: float("LUMA", 1.172),
                    seconds: seconds as f32,
                },
                EffectKind::DisplaceMap => {
                    let offs = effect
                        .prop("offs")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::DisplaceMap {
                        // The map's offsets are in the source's own point units;
                        // a hundred points is a tenth of the frame.
                        amount: [offs[0] * 0.1, offs[1] * 0.1],
                        from_centre: float("fromctr", 0.0) > 0.5,
                        invert: float("invert", 0.0) > 0.5,
                    }
                }
                EffectKind::Warp => {
                    let centre = effect
                        .prop("center")
                        .map(|p| p.as_point_at(t))
                        .map(|p| [p[0] / 1000.0, p[1] / 1000.0])
                        .unwrap_or([0.5, 0.5]);
                    let mode = if effect.id.ends_with("bendwarp") {
                        0.0
                    } else if effect.id.ends_with("curl") {
                        1.0
                    } else {
                        2.0
                    };
                    PixelEffect::Warp {
                        mode,
                        amount: float("amount", 0.0),
                        radius: float("radius", 1.0).max(0.01),
                        centre,
                    }
                }
                EffectKind::Shape3D => {
                    // The three property styles in this family: the cube speaks
                    // width/height/depth, the solids speak radius/height, and the
                    // extrusions only have a radius. Half extents throughout,
                    // because the distance fields take half sizes.
                    let point3 = |name: &str| {
                        effect
                            .prop(name)
                            .map(|p| p.as_vec3_at(t))
                            .unwrap_or([0.0, 0.0, 0.0])
                    };
                    let base = float("radius", 0.6) * float("scale", 1.0);
                    let solid = effect.prop("radius").is_some();
                    let cube = effect.prop("width").is_some();
                    let size = if cube {
                        [
                            float("width", 1.0) * 0.5,
                            float("height", 1.0) * 0.5,
                            float("depth", 1.0) * 0.5,
                        ]
                    } else if solid {
                        [
                            base,
                            base * 0.5 * float("height", 2.0) * 0.5,
                            base * float("flatten", 1.0) * 0.5,
                        ]
                    } else {
                        [base, base, base * 0.5]
                    };
                    let position = point3("position");
                    let rotate = point3("rotate");
                    let light_dir = effect
                        .prop("lightDir")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    let light = effect
                        .prop("lightColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    PixelEffect::Shape3D {
                        // `0` is the box, and the cube is the box.
                        shape: crate::raster::shape_index(&effect.id),
                        rotation: [rotate[0], rotate[1], float("angle", 0.0)],
                        size,
                        centre: [
                            position[0] / 600.0,
                            position[1] / 600.0,
                            position[2] / 600.0,
                        ],
                        distance: 3.0 + float("zdist", 0.0) / 600.0,
                        repeat: [float("texRepeatX", 1.0), float("texRepeatY", 1.0)],
                        twirl: float("texTwirl", 0.0),
                        crop: float("texCrop", 1.0) > 0.5,
                        light: [
                            light_dir[0] / 100.0,
                            light_dir[1] / 100.0,
                            float("lightDepth", 1.0) / 100.0,
                        ],
                        light_intensity: float("lightIntensity", 1.0),
                        ambient: float("ambient", 0.15),
                        light_color: [light.r, light.g, light.b],
                    }
                }
                EffectKind::Streaks => PixelEffect::Streaks {
                    strength: float("strength", 0.15),
                    angle: float("angle", 0.0),
                    alpha: float("alpha", 1.0),
                    bias: float("bias", 0.0),
                    pixels,
                },
                EffectKind::Contour => {
                    let color = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::Contour {
                        offset: float("offset", 10.0),
                        alpha: float("alpha", 1.0),
                        fade: float("fade", 0.0),
                        width: float("width", 5.0),
                        pixels,
                        color: [color.r, color.g, color.b],
                    }
                }
                EffectKind::Cartoon => {
                    let outline = effect
                        .prop("outline_color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.0, 0.0, 1.0));
                    PixelEffect::Cartoon {
                        levels: float("strength", 20.0),
                        outline: [outline.r, outline.g, outline.b],
                    }
                }
                EffectKind::Ridges => {
                    let color1 = effect
                        .prop("color1")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    let color2 = effect
                        .prop("color2")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    let offs = effect
                        .prop("offs")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::Ridges {
                        scale: float("scale", 1.0),
                        intensity: float("intensity", 1.0),
                        octaves: float("octaves", 6.0),
                        evolution: float("evolution", 0.0) + seconds as f32,
                        stretch: float("stretch", 0.0),
                        offset_y: offs[1],
                        color1: [color1.r, color1.g, color1.b],
                        color2: [color2.r, color2.g, color2.b],
                    }
                }
                EffectKind::SimpleStars => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    PixelEffect::SimpleStars {
                        size: float("starSize", 0.1),
                        feather: float("starFeather", 1.0),
                        alpha: float("alpha", 1.0),
                        brightness: float("brightness", 1.0),
                        count: float("starCount", 25.0),
                        seed: float("starDepth", 0.0),
                        tint: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::Irridescence => PixelEffect::Irridescence {
                    gain: float("GAIN", 0.452),
                    lacunarity: float("LACUNARITY", 4.012),
                    amp: float("AMP", -0.5),
                    freq: float("FREQ", 1.352),
                    speed: float("SPEED", 1.0),
                    luma: float("LUMA", 1.172),
                    seconds: seconds as f32,
                },
                EffectKind::TileRotate => PixelEffect::TileRotate {
                    rotation: float("rotation", 45.0),
                    cell: float("amount", 10.0),
                    stretch: float("stretch", 1.0),
                    angle: float("angle", 0.0),
                    offset: float("offset", 0.0),
                    strength: float("strength", 0.0),
                    seed: float("seed", 0.0),
                    pixels,
                },
                EffectKind::TileShift => PixelEffect::TileShift {
                    cell: float("amount", 10.0),
                    stretch: float("stretch", 1.0),
                    angle: float("angle", 0.0),
                    strength: float("strength", 0.1),
                    seed: float("seed", 0.0),
                    pixels,
                },
                EffectKind::CircularRipple => PixelEffect::CircularRipple {
                    frequency: float("frequency", 20.0),
                    strength: float("strength", 0.025),
                    phase: float("phase", 0.0),
                    radius: float("radius", 0.3),
                    feather: float("feather", 0.1),
                    center: effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.5, 0.5]),
                    pixels,
                },
                EffectKind::CheckerDissolve => PixelEffect::CheckerDissolve {
                    amount: float("amount", 0.75),
                    cell: float("size", 10.0),
                    stretch: float("stretch", 0.0),
                    fade: float("fade", 0.0),
                    seed: float("seed", 0.0),
                    pixels,
                },
                EffectKind::GradientOverlay => {
                    let end = |name: &str, fallback: Color| {
                        let c = effect
                            .prop(name)
                            .map(|p| p.as_color_at(t))
                            .unwrap_or(fallback);
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::GradientOverlay {
                        angle: float("angle", 0.0),
                        scale: float("scale", 1.0),
                        alpha: float("alpha", 0.75),
                        radial: float("gradType", 0.0) > 0.5,
                        offset: effect
                            .prop("offset")
                            .map(|p| p.as_point_at(t))
                            .unwrap_or([0.0, 0.0]),
                        ends: [
                            end("color1", Color::rgba(0.93, 0.33, 0.2, 1.0)),
                            end("color2", Color::rgba(1.0, 0.93, 0.53, 1.0)),
                        ],
                    }
                }
                EffectKind::FourColorGradient => {
                    let corner = |name: &str| {
                        let c = effect
                            .prop(name)
                            .map(|p| p.as_color_at(t))
                            .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                        [c.r, c.g, c.b]
                    };
                    PixelEffect::FourColorGradient {
                        corners: [
                            corner("color1"),
                            corner("color2"),
                            corner("color3"),
                            corner("color4"),
                        ],
                        alpha: float("alpha", 0.75),
                    }
                }
                EffectKind::LensBlur => {
                    let c = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([float("cx", 0.5), float("cy", 0.5)]);
                    PixelEffect::LensBlur {
                        strength: float("strength", 0.15),
                        radius: float("radius", 0.15),
                        center: c,
                    }
                }
                EffectKind::DarkGlow => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.33, 0.4, 1.0));
                    PixelEffect::DarkGlow {
                        radius: float("strength", 0.25) * 200.0,
                        alpha: float("alpha", 0.75),
                        threshold: float("threshold", 0.3),
                        tint: [tint.r, tint.g, tint.b],
                        pixels,
                    }
                }
                EffectKind::InnerGlow => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    PixelEffect::InnerGlow {
                        radius: float("radius", 50.0),
                        alpha: float("alpha", 0.75),
                        hardness: float("hardness", 0.2),
                        tint: [tint.r, tint.g, tint.b],
                        pixels,
                    }
                }
                EffectKind::Flip => PixelEffect::Flip {
                    angle: float("angle", 0.0),
                    axis: float("axis", 0.0),
                    crop: float("crop", 1.0),
                    distance: float("zdist", 0.0),
                    pivot: effect
                        .prop("pivot")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]),
                },
                EffectKind::Squeeze => {
                    let c = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.5, 0.5]);
                    PixelEffect::Squeeze {
                        strength: float("strength", 0.0),
                        radius: float("radius", 0.3),
                        center: c,
                    }
                }
                EffectKind::Stretch => PixelEffect::Stretch {
                    scale: float("scale", 1.0),
                    angle: float("angle", 0.0),
                },
                EffectKind::Polar => PixelEffect::Polar {
                    angle: float("angle", 0.0),
                    scale: float("scale", 1.0),
                    repeat: float("repeat", 1.0),
                    center: effect
                        .prop("position")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.5, 0.5]),
                },
                EffectKind::Clouds => {
                    let color1 = effect
                        .prop("color1")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    let color2 = effect
                        .prop("color2")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    let offset = effect
                        .prop("offs")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([float("offsx", 0.0), float("offsy", 0.0)]);
                    PixelEffect::Clouds {
                        scale: float("scale", 1.0),
                        intensity: float("intensity", 0.5),
                        octaves: float("octaves", 6.0),
                        offset,
                        stretch: float("stretch", 0.0),
                        color1: [color1.r, color1.g, color1.b],
                        color2: [color2.r, color2.g, color2.b],
                    }
                }
                EffectKind::Starfield => {
                    let tint = effect
                        .prop("userColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.0, 0.0, 1.0));
                    PixelEffect::Starfield {
                        zoom: float("zoom", 0.3),
                        speed: float("speed", 0.01),
                        seconds: seconds as f32,
                        dark_matter: float("darkmatter", 0.3),
                        brightness: float("brightness", 0.0015),
                        green: float("green", 1.0),
                        blue: float("blue", 1.0),
                        strength: float("strength", 1.0),
                        tint: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::Voronoi => {
                    let cells = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    let lines = effect
                        .prop("lineColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 1.0, 1.0));
                    PixelEffect::Voronoi {
                        scale: float("scale", 16.0),
                        phase: float("phase", 0.0),
                        line_width: float("lineWidth", 0.01),
                        density: float("density", 1.0),
                        seed: float("seed", 0.0),
                        cells: [cells.r, cells.g, cells.b],
                        lines: [lines.r, lines.g, lines.b],
                    }
                }
                EffectKind::RadialRays => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::RadialRays {
                        points: float("pointCount", 5.0),
                        width: float("rayWidth", 0.5),
                        angle: float("angle", 0.0),
                        alpha: float("alpha", 1.0),
                        tint: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::WaveWarp => PixelEffect::WaveWarp {
                    y_space: float("yspace", 20.0),
                    y_amp: float("yamp", 10.0),
                    x_space: float("xspace", 20.0),
                    x_amp: float("xamp", 10.0),
                    phase: float("phase", 0.0),
                    pixels,
                },
                EffectKind::TurbulentDisplace => PixelEffect::TurbulentDisplace {
                    intensity: float("intensity", 0.25),
                    scale: float("scale", 1.0),
                    evolution: float("evolution", 0.0) + seconds as f32,
                    octaves: float("octaves", 6.0),
                    stretch: float("stretch", 0.0),
                },
                EffectKind::ColorAdj => PixelEffect::ColorAdj {
                    brightness: float("brightness", 0.0),
                    contrast: float("contrast", 0.0),
                    saturation: float("saturation", 0.0),
                    vibrance: float("vib", 1.0),
                    hue: float("hue", 0.0),
                },
                EffectKind::ColorBalance => PixelEffect::ColorBalance {
                    shadows: [
                        float("crLow", 0.0),
                        float("mgLow", 0.0),
                        float("ybLow", 0.0),
                    ],
                    midtones: [
                        float("crMid", 0.0),
                        float("mgMid", 0.0),
                        float("ybMid", 0.0),
                    ],
                    highlights: [
                        float("crHigh", 0.0),
                        float("mgHigh", 0.0),
                        float("ybHigh", 0.0),
                    ],
                    fix_luminance: float("fixLum", 1.0) > 0.5,
                },
                EffectKind::ColorHot => {
                    let tint = effect
                        .prop("tint")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.33, 0.4, 1.0));
                    PixelEffect::ColorHot {
                        gamma: float("gamma", 1.0),
                        tint: [tint.r, tint.g, tint.b],
                    }
                }
                EffectKind::ReplaceColor => {
                    let old = effect
                        .prop("oldcolor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.0, 0.0, 1.0));
                    let new = effect
                        .prop("newcolor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 1.0, 1.0));
                    PixelEffect::ReplaceColor {
                        old: [old.r, old.g, old.b],
                        new: [new.r, new.g, new.b],
                        threshold: float("threshold", 0.25),
                        feather: float("feather", 0.25),
                        alpha: float("alpha", 1.0),
                        lock_luminance: float("lockLuminance", 0.0) > 0.5,
                    }
                }
                EffectKind::SpotColor => {
                    let keep = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.0, 0.0, 1.0));
                    PixelEffect::SpotColor {
                        keep: [keep.r, keep.g, keep.b],
                        threshold: float("threshold", 0.25),
                        feather: float("feather", 0.25),
                        saturation: float("saturation", 0.0),
                    }
                }
                EffectKind::SolidColor => {
                    let color = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::SolidColor {
                        color: [color.r, color.g, color.b],
                        alpha: float("alpha", 1.0),
                    }
                }
                EffectKind::Mosaic => {
                    let phase = effect
                        .prop("phase")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::Mosaic {
                        size: float("size", 10.0),
                        phase,
                        pixels,
                    }
                }
                EffectKind::PinchBulge => {
                    let c = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.5, 0.5]);
                    PixelEffect::PinchBulge {
                        strength: float("strength", -0.9),
                        radius: float("radius", 0.3),
                        center: c,
                    }
                }
                EffectKind::Stripes => {
                    let ink = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::Stripes {
                        amount: float("amount", 10.0),
                        width: float("width", 0.5),
                        angle: float("angle", 45.0),
                        phase: float("phase", 0.0),
                        ink: [ink.r, ink.g, ink.b],
                        punchout: float("punchout", 0.0) > 0.5,
                        smoothing: float("smoothing", 0.01),
                        pixels,
                    }
                }
                EffectKind::Grid => {
                    let ink = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::Grid {
                        spacing: float("spacing", 0.1),
                        width: float("width", 0.005),
                        smoothing: float("smoothing", 0.05),
                        ink: [ink.r, ink.g, ink.b],
                        punchout: float("punchout", 0.0) > 0.5,
                        pixels,
                    }
                }
                EffectKind::VortexBlur => {
                    let c = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.5, 0.5]);
                    PixelEffect::VortexBlur {
                        strength: float("strength", 0.1),
                        radius: float("radius", 0.3),
                        center: c,
                    }
                }
                EffectKind::Outline => PixelEffect::Outline {
                    radius: float("radius", 5.0),
                    pixels,
                },
                EffectKind::Glow => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    PixelEffect::Glow {
                        radius: float("radius", 100.0),
                        alpha: float("alpha", 0.75),
                        hardness: float("hardness", 0.5),
                        tint: [tint.r, tint.g, tint.b],
                        pixels,
                    }
                }
                EffectKind::DropShadow => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    PixelEffect::DropShadow {
                        sigma: float("sigma", 1.0),
                        offset: [float("sdx", 5.0), float("sdy", 5.0)],
                        alpha: float("alpha", 1.0),
                        tint: [tint.r, tint.g, tint.b],
                        pixels,
                    }
                }
                EffectKind::LongShadow => {
                    let tint = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    PixelEffect::LongShadow {
                        length: float("size", 0.15),
                        angle: float("angle", 45.0),
                        alpha: float("alpha", 0.1),
                        fade: float("fade", 0.0),
                        solidity: float("solidity", 1.0),
                        tint: [tint.r, tint.g, tint.b],
                        pixels,
                    }
                }
                EffectKind::Dots => {
                    let ink = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 1.0, 1.0, 1.0));
                    let paper = effect
                        .prop("color2")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 0.0, 0.0, 1.0));
                    PixelEffect::Dots {
                        scale: float("scale", 16.0),
                        radius: float("radius", 0.2),
                        feather: float("feather", 0.1),
                        density: float("density", 2.0),
                        ink: [ink.r, ink.g, ink.b],
                        paper: [paper.r, paper.g, paper.b],
                    }
                }
                EffectKind::Checker => {
                    let color = effect
                        .prop("color")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.18, 0.12, 0.96, 1.0));
                    PixelEffect::Checker {
                        amount: float("amount", 10.0),
                        stretch: float("stretch", 1.0),
                        smoothing: float("smoothing", 0.01),
                        angle: float("angle", 0.0),
                        color: [color.r, color.g, color.b],
                        punchout: float("punchout", 0.0) > 0.5,
                        pixels,
                    }
                }
                EffectKind::SpinBlur => {
                    let c = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([float("cx", 0.5), float("cy", 0.5)]);
                    PixelEffect::SpinBlur {
                        angle: float("angle", 5.0),
                        radius: float("radius", 0.15),
                        center: c,
                    }
                }
                EffectKind::ColorTune => {
                    let channel = |name: &str, default: f32| -> [f32; 3] {
                        effect
                            .prop(name)
                            .map(|p| p.as_color_at(t))
                            .map(|c| [c.r, c.g, c.b])
                            .unwrap_or([default; 3])
                    };
                    PixelEffect::ColorTune {
                        lift: channel("lift", 0.0),
                        gain: channel("gain", 1.0),
                        gamma: channel("gamma", 1.0),
                    }
                }
                EffectKind::ChromaKey => {
                    let key = effect
                        .prop("keyColor")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.0, 1.0, 0.0, 1.0));
                    PixelEffect::ChromaKey {
                        threshold: float("threshold", 0.1),
                        feather: float("feather", 0.05),
                        invert: float("invert", 0.0) > 0.5,
                        key: [key.r, key.g, key.b],
                    }
                }
                EffectKind::LumaKey => {
                    let version = if effect.id.ends_with("lumakey3") {
                        3
                    } else if effect.id.ends_with("lumakey2") {
                        2
                    } else {
                        1
                    };
                    PixelEffect::LumaKey {
                        version,
                        low: if version == 1 {
                            float("threshold", 0.5)
                        } else {
                            float("lowThreshold", 0.0)
                        },
                        high: float("highThreshold", 1.0),
                        feather: float("feather", 0.05),
                        invert: float("invert", 0.0) > 0.5,
                        weighted: float("weighted", 1.0) > 0.5,
                    }
                }
                EffectKind::HalftoneDots => {
                    let ink = effect
                        .prop("color1")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(0.07, 0.2, 0.33, 1.0));
                    let paper = effect
                        .prop("color2")
                        .map(|p| p.as_color_at(t))
                        .unwrap_or(Color::rgba(1.0, 0.93, 0.87, 1.0));
                    PixelEffect::HalftoneDots {
                        cell: float("amount", 100.0),
                        strength: float("strength", 0.5),
                        angle: float("angle", 45.0),
                        phase: float("phase", 0.5),
                        ink: [ink.r, ink.g, ink.b],
                        paper: [paper.r, paper.g, paper.b],
                    }
                }
                EffectKind::UnsharpMask => PixelEffect::UnsharpMask {
                    radius: float("strength", 0.02),
                    amount: float("amount", 0.5),
                    threshold: float("threshold", 0.5) * 0.5,
                    pixels,
                },
                EffectKind::Swirl => PixelEffect::Swirl {
                    strength: float("strength", 0.1),
                    radius: float("radius", 0.3),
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
                EffectKind::Blend(mode) => PixelEffect::Blend { mode },
                EffectKind::BlendMultiply => PixelEffect::BlendMultiply,
                EffectKind::HueShift => PixelEffect::HueShift {
                    hue: float("hue", 0.0),
                },
                EffectKind::ColorTemperature => PixelEffect::ColorTemperature {
                    // The parameter is in thousands of kelvin, the shader
                    // multiplies by a thousand itself.
                    temperature: float("temperature", 6.5) * 1000.0,
                    strength: float("strength", 1.0),
                },
                EffectKind::ColorTint => {
                    let tint = effect
                        .prop("tint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::ColorTint {
                        hue: tint[0],
                        amount: tint[1],
                    }
                }
                EffectKind::Exposure => PixelEffect::Exposure {
                    exposure: float("exposure", 0.0),
                    gamma: float("gamma", 1.0),
                    offset: float("offset", 0.0),
                },
                EffectKind::VibranceSaturation => PixelEffect::VibranceSaturation {
                    vibrance: float("vib", 1.0),
                    saturation: float("saturation", 0.0),
                },
                EffectKind::RgbGamma => PixelEffect::RgbGamma {
                    red: float("redGamma", 1.0),
                    green: float("greenGamma", 1.0),
                    blue: float("blueGamma", 1.0),
                },
                EffectKind::HighlightShadow => PixelEffect::HighlightShadow {
                    highlights: float("highlights", 1.0),
                    shadows: float("shadows", 1.0),
                },
                EffectKind::Threshold => PixelEffect::Threshold {
                    threshold: float("threshold", 0.4),
                    feather: float("feather", 0.0),
                    mode: float("blendMode", 0.0).clamp(0.0, 2.0) as u32,
                    invert: float("invert", 0.0) > 0.5,
                },
                EffectKind::Sharpen => PixelEffect::Sharpen {
                    strength: float("strength", 1.0),
                    radius: float("radius", 1.0),
                },
                EffectKind::Kaleidoscope => {
                    let center = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::Kaleidoscope {
                        segments: float("rcount", 6.0),
                        center,
                        offset_angle: float("offsetAngle", 0.0),
                        mirror: float("mirror", 1.0) > 0.5,
                    }
                }
                EffectKind::Offset => {
                    let offset = effect
                        .prop("offset")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::Offset {
                        offset,
                        feather: float("feather", 0.0),
                        mask: float("mask", 0.0) > 0.5,
                    }
                }
                EffectKind::Pixelate2 => {
                    let point = |name: &str, d: [f32; 2]| {
                        effect.prop(name).map(|p| p.as_point_at(t)).unwrap_or(d)
                    };
                    PixelEffect::Pixelate2 {
                        size: float("size", 20.0),
                        stretch: point("stretch", [1.0, 1.0]),
                        vignette: float("vignette", 0.0),
                        angle: float("angle", 0.0),
                        offset: point("offset", [0.0, 0.0]),
                        threshold: float("threshold", 0.0),
                        saturation: float("saturation", 0.0),
                        screen_space: float("screenSpace", 0.0) > 0.5,
                    }
                }
                EffectKind::PaletteMap => PixelEffect::PaletteMap {
                    palette: float("palette", 1.0).max(0.0) as u32,
                    amount: float("alpha", 1.0),
                },
                EffectKind::GradientMap => {
                    let colour = |name: &str, d: Color| {
                        effect.prop(name).map(|p| p.as_color_at(t)).unwrap_or(d)
                    };
                    let from = colour("color1", Color::rgba(0.0, 0.0, 0.0, 1.0));
                    let to = colour("color2", Color::rgba(1.0, 1.0, 1.0, 1.0));
                    PixelEffect::GradientMap {
                        from: [from.r, from.g, from.b],
                        to: [to.r, to.g, to.b],
                    }
                }
                EffectKind::Dissolve => PixelEffect::Dissolve {
                    amount: float("amount", 0.75),
                    seed: float("seed", 0.0),
                },
                EffectKind::DirectionalBlur => PixelEffect::DirectionalBlur {
                    strength: float("strength", 0.15),
                    angle: float("angle", 0.0),
                },
                EffectKind::ZoomBlur => {
                    let center = effect
                        .prop("centerPoint")
                        .map(|p| p.as_point_at(t))
                        .unwrap_or([0.0, 0.0]);
                    PixelEffect::ZoomBlur {
                        strength: float("strength", 0.15),
                        center,
                        adaptive: float("adaptive", 1.0) > 0.5,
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
    // Premultiplied source colour: colour carries the alpha, alpha stays as is.
    let src = [color.r * alpha, color.g * alpha, color.b * alpha, alpha];
    fill_polygon_with(frame, points, move |_, _| src);
}

/// Scanline fill with exact horizontal coverage, where each covered pixel's
/// colour comes from `shade(screen_x, screen_y)` — pixel centres, in frame
/// coordinates. A flat fill is the special case that ignores the arguments.
fn fill_polygon_with(
    frame: &mut Frame,
    points: &[[f32; 2]],
    shade: impl Fn(f32, f32) -> [f32; 4] + Sync,
) {
    if points.len() < 3 {
        return;
    }
    let w = frame.width as i32;
    let h = frame.height as i32;
    if w <= 0 || h <= 0 {
        return;
    }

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

    // Rows are independent, and every layer covers most of the frame, so this
    // is the one loop worth spreading across cores: for a 1080x1920 export it
    // is tens of millions of shaded pixels per frame.
    let stride = w as usize;
    frame
        .data
        .par_chunks_mut(stride * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let y = y as i32;
            if y < min_y || y > max_y {
                return;
            }
            let sy = y as f32 + 0.5;
            let mut crossings: Vec<f32> = Vec::with_capacity(8);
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
                return;
            }
            crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

            for pair in crossings.as_chunks::<2>().0 {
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
                    let src = shade(x as f32 + 0.5, sy);
                    blend_row(row, x as usize, &src, coverage);
                }
            }
        });
}

fn blend_row(row: &mut [u8], x: usize, src: &[f32; 4], coverage: f32) {
    let a = (src[3] * coverage).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    let d = &mut row[x * 4..x * 4 + 4];
    for (k, s) in [
        (0, src[0] * coverage),
        (1, src[1] * coverage),
        (2, src[2] * coverage),
    ] {
        let dst = am_media::INV255[d[k] as usize];
        d[k] = to_u8(s + dst * inv);
    }
    let dst_a = am_media::INV255[d[3] as usize];
    d[3] = to_u8(a + dst_a * inv);
}

/// Stacking one premultiplied image over another: straight source-over.
/// Keeps `dst` only where `mask` has coverage, which is what a clipping mask
/// does. Both frames are premultiplied, so scaling every channel by the mask's
/// alpha keeps that invariant.
fn clip_by_alpha(dst: &mut Frame, mask: &Frame) {
    for (d, m) in dst
        .data
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(mask.data.as_chunks::<4>().0)
    {
        let a = m[3] as f32 / 255.0;
        if a >= 1.0 {
            continue;
        }
        for c in d.iter_mut() {
            *c = (*c as f32 * a).round() as u8;
        }
    }
}

fn composite(dst: &mut Frame, src: &Frame, mode: am_core::Blend, bg: [f32; 4]) {
    if mode != am_core::Blend::Normal {
        composite_blended(dst, src, mode, bg);
        return;
    }
    use am_media::INV255;
    let n = dst.data.len().min(src.data.len()) / 4 * 4;
    // A whole frame of pixels each time a layer is stacked, and every pixel is
    // independent: spread over the cores, with the byte-to-float step a lookup.
    dst.data[..n]
        .par_chunks_mut(4096)
        .zip(src.data[..n].par_chunks(4096))
        .for_each(|(d, s)| {
            for (d, s) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                let a = INV255[s[3] as usize];
                if a <= 0.0 {
                    continue;
                }
                let inv = 1.0 - a;
                for k in 0..3 {
                    d[k] = to_u8(INV255[s[k] as usize] + INV255[d[k] as usize] * inv);
                }
                d[3] = to_u8(a + INV255[d[3] as usize] * inv);
            }
        });
}

/// Blend modes need straight colour on both sides, so a blended layer takes the
/// slow path: divide the source back to straight, mix it with the backdrop
/// through the mode's curve, then lay it down with the usual alpha ramp.
fn composite_blended(dst: &mut Frame, src: &Frame, mode: am_core::Blend, bg: [f32; 4]) {
    let n = dst.data.len().min(src.data.len());
    if mode == am_core::Blend::Erase {
        // `exclude` is destination-out: the layer takes alpha away from the
        // canvas instead of adding colour, which is how masks are drawn. Both
        // sides are premultiplied, so colour and alpha scale by the same factor.
        for i in (0..n).step_by(4) {
            let a = src.data[i + 3] as f32 / 255.0;
            if a <= 0.0 {
                continue;
            }
            let keep = 1.0 - a;
            for k in 0..3 {
                let d = dst.data[i + k] as f32 / 255.0;
                // Falling back to the background is what "a hole" looks like in
                // a preview; falling back to transparent would show black.
                dst.data[i + k] = to_u8(d * keep + bg[k] * a);
            }
            let d = dst.data[i + 3] as f32 / 255.0;
            dst.data[i + 3] = to_u8(d * keep + bg[3] * a);
        }
        return;
    }
    for i in (0..n).step_by(4) {
        let a = src.data[i + 3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        let straight = [
            src.data[i] as f32 / 255.0 / a,
            src.data[i + 1] as f32 / 255.0 / a,
            src.data[i + 2] as f32 / 255.0 / a,
        ];
        let backdrop = [
            dst.data[i] as f32 / 255.0,
            dst.data[i + 1] as f32 / 255.0,
            dst.data[i + 2] as f32 / 255.0,
        ];
        let mixed = am_core::blend::blend(mode, backdrop, straight);
        let inv = 1.0 - a;
        for k in 0..3 {
            dst.data[i + k] = to_u8(mixed[k] * a + backdrop[k] * inv);
        }
        let d = dst.data[i + 3] as f32 / 255.0;
        dst.data[i + 3] = to_u8(a + d * inv);
    }
}

/// Back to straight alpha for display and for any encoder downstream.
fn unpremultiply(frame: &mut Frame) {
    use am_media::INV255;
    frame.data.par_chunks_mut(4096).for_each(|chunk| {
        for px in chunk.chunks_exact_mut(4) {
            let a = INV255[px[3] as usize];
            if a <= 0.0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                continue;
            }
            for k in 0..3 {
                px[k] = to_u8(INV255[px[k] as usize] / a);
            }
        }
    });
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
        LayerKind::Shape | LayerKind::Solid => match (&layer.shape_ref, layer.shape_size) {
            (Some(r), Some(size)) => {
                let kind = r.trim_start_matches('.');
                if kind.eq_ignore_ascii_case("rect") {
                    size
                } else if kind.eq_ignore_ascii_case("roundrect") {
                    // The shape's own script, transcribed: a rect with the
                    // corners cut by `cornerRadius` (in the same units as the
                    // half-extents). Without this the shape fell back to the
                    // placeholder box, which is a quarter of its real size and
                    // hides behind whatever is drawn on top.
                    return Some(rounded_rect(size, layer.corner_radius.unwrap_or(0.0)));
                } else {
                    [scene_w * 0.09, scene_h * 0.09]
                }
            }
            // Every other built-in shape has its own script (`star`, `poly`,
            // ...) and keeps the placeholder box until that script is written
            // out as a path.
            _ => [scene_w * 0.09, scene_h * 0.09],
        },
        LayerKind::Group | LayerKind::Null | LayerKind::Brush(_) | LayerKind::Nested(_) => {
            return None
        }
    };
    Some(vec![
        [-half[0], -half[1]],
        [half[0], -half[1]],
        [half[0], half[1]],
        [-half[0], half[1]],
    ])
}

/// A `.roundrect` as a polygon: four arcs, eight segments each, enough that a
/// corner looks round at 1080p.
fn rounded_rect(half: [f32; 2], radius: f32) -> Vec<[f32; 2]> {
    let r = radius.max(0.0).min(half[0].min(half[1]));
    if r <= 0.0 {
        return vec![
            [-half[0], -half[1]],
            [half[0], -half[1]],
            [half[0], half[1]],
            [-half[0], half[1]],
        ];
    }
    let (w, h) = (half[0], half[1]);
    let corners = [
        ([w - r, h - r], 0.0f32),
        ([-w + r, h - r], std::f32::consts::FRAC_PI_2),
        ([-w + r, -h + r], std::f32::consts::PI),
        ([w - r, -h + r], std::f32::consts::PI * 1.5),
    ];
    let mut points = Vec::with_capacity(34);
    for (centre, start) in corners {
        for step in 0..=8 {
            let angle = start + std::f32::consts::FRAC_PI_2 * step as f32 / 8.0;
            points.push([centre[0] + r * angle.cos(), centre[1] + r * angle.sin()]);
        }
    }
    points
}

/// The default camera: it looks at the middle of the canvas with a 60 degree
/// field of view across the longer side, from just far enough back that depth 0
/// is drawn at its own size. Farther (positive) shrinks towards the middle.
fn perspective(center: [f32; 2], depth: f32) -> Option<Mat> {
    let zoom = center[0].max(center[1]) / 30.0_f32.to_radians().tan();
    let distance = zoom + depth;
    if distance <= 1.0 {
        return None;
    }
    let k = zoom / distance;
    Some(
        Mat::translate(center)
            .mul(Mat::scale([k, k]))
            .mul(Mat::translate([-center[0], -center[1]])),
    )
}

fn fill_color(layer: &Layer, t: f32) -> Option<Color> {
    match &layer.fill {
        Fill::Color(c) => Some(c.sample(t)),
        Fill::Gradient(g) => {
            // Only used for the opacity early-out and the alpha: the pixels
            // themselves come from `draw_gradient`. Averaging is enough for a
            // yes/no test, and picking the more opaque end keeps a fully
            // transparent gradient from being drawn.
            let a = g.start_color.a.max(g.end_color.a);
            Some(Color::rgba(
                (g.start_color.r + g.end_color.r) * 0.5,
                (g.start_color.g + g.end_color.g) * 0.5,
                (g.start_color.b + g.end_color.b) * 0.5,
                a,
            ))
        }
        // Media layers have no decoded pixels yet: show a placeholder tint.
        Fill::Media { .. } => Some(Color::rgba(0.42, 0.58, 0.71, 0.85)),
        Fill::None => Some(Color::rgba(0.85, 0.65, 0.71, 0.9)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_point_finds_the_layer_on_top_of_it() {
        let scene = am_import::parse_scene(
            r##"<scene width="200" height="100" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100,50"/><anchor value="0,0"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <path d="M -50 -50L 50 -50L 50 50L -50 50Z"/>
  </shape>
  <shape id="2" startTime="0" endTime="1000" fillType="color">
    <transform><location value="120,50"/><rotation value="45"/><anchor value="0,0"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <path d="M -10 -10L 10 -10L 10 10L -10 10Z"/>
  </shape>
</scene>"##,
        )
        .expect("parses");
        let quads = selection_quads(&scene, 500.0);
        let hit = |p: [f32; 2]| quads.iter().rev().find(|(_, q)| quad_holds(q, p)).map(|(id, _)| *id);
        // The later layer is on top where they overlap; the turned one is a
        // diamond, so its corner of the old square is not its own.
        assert_eq!(hit([120.0, 50.0]), Some(2));
        assert_eq!(hit([120.0, 38.0]), Some(2));
        assert_eq!(hit([112.0, 40.0]), Some(1));
        assert_eq!(hit([60.0, 20.0]), Some(1));
        assert_eq!(hit([5.0, 5.0]), None);
    }

    #[test]
    fn a_layers_box_follows_its_place_size_and_turn() {
        let scene = am_import::parse_scene(
            r##"<scene width="200" height="100" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100,50"/><scale value="2,2"/><anchor value="0,0"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <path d="M -10 -5L 10 -5L 10 5L -10 5Z"/>
  </shape>
  <shape id="2" startTime="0" endTime="1000" fillType="color">
    <transform><location value="50,50"/><rotation value="90"/><anchor value="0,0"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <path d="M -10 -5L 10 -5L 10 5L -10 5Z"/>
  </shape>
</scene>"##,
        )
        .expect("parses");
        // Half-extents 10x5, doubled: 40 wide and 20 tall around (100, 50).
        let [tl, _, br, _] = selection_quad(&scene, 1, 500.0).expect("a box");
        assert!((tl[0] - 80.0).abs() < 0.01 && (tl[1] - 40.0).abs() < 0.01, "{tl:?}");
        assert!((br[0] - 120.0).abs() < 0.01 && (br[1] - 60.0).abs() < 0.01, "{br:?}");
        // A quarter turn swaps the sides: 10 wide and 20 tall around (50, 50).
        let quad = selection_quad(&scene, 2, 500.0).expect("a box");
        let xs: Vec<f32> = quad.iter().map(|p| p[0]).collect();
        let ys: Vec<f32> = quad.iter().map(|p| p[1]).collect();
        let span = |v: &[f32]| v.iter().cloned().fold(f32::MIN, f32::max) - v.iter().cloned().fold(f32::MAX, f32::min);
        assert!((span(&xs) - 10.0).abs() < 0.01 && (span(&ys) - 20.0).abs() < 0.01, "{quad:?}");
        // Outside its window there is nothing to hold.
        assert!(selection_quad(&scene, 1, 5000.0).is_none());
    }

    use super::*;
    use am_core::scene::Scene;
    /// A layer's picture can be swapped for someone else's, and the next frame
    /// shows the new one — the cache in the media store is not allowed to win.
    /// A mirrored tile carries on past the box by folding back, which is what
    /// keeps a shaken layer filling the frame.
    #[test]
    fn depth_wins_over_the_listed_order_and_ties_keep_it() {
        const XML: &str = r#"<scene width="100" height="100" totalTime="1000">
          <shape id="1" startTime="0" endTime="1000" s=".rect"><transform><location value="50,50,0"/></transform></shape>
          <shape id="2" startTime="0" endTime="1000" s=".rect"><transform><location value="50,50,0"/></transform></shape>
          <shape id="3" startTime="0" endTime="1000" s=".rect"><transform><location value="50,50,200"/></transform></shape>
        </scene>"#;
        let scene = parse_scene(XML).expect("parses");
        let ctx = flat_ctx();
        assert_eq!(paint_order(&scene.layers, &ctx, 0.0), vec![2, 0, 1]);
    }

    #[test]
    fn a_mirrored_tile_folds_back_past_the_edge() {
        let tile = Tile {
            scale: 1.0,
            phase: 0.0,
            angle: 0.0,
            mirror: true,
            vertical: false,
            // Large enough for the inset to vanish.
            pixels: [1.0e9, 1.0e9],
        };
        for (at, shows) in [(0.3, 0.3), (-0.2, 0.2), (1.2, 0.8), (2.3, 0.3)] {
            let [x, y] = tile.source([at, 0.5], 0.5625);
            assert!((x - shows).abs() < 1.0e-5, "{at} shows {x}, not {shows}");
            assert!((y - 0.5).abs() < 1.0e-5);
        }
    }

    #[test]
    fn a_layer_draws_the_picture_that_was_put_in_its_place() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="photo" startTime="0" endTime="1000" fillType="media"
         fillImage="am-internal:///PHOTO.png">
    <transform><location value="50,50"/></transform>
    <path d="M -50 -50L 50 -50L 50 50L -50 50L -50 -50Z"/>
  </shape>
</scene>"##;
        fn png(rgba: [u8; 4]) -> Vec<u8> {
            let buffer = image::RgbaImage::from_raw(2, 2, rgba.repeat(4)).expect("buffer");
            let mut bytes = Vec::new();
            image::DynamicImage::ImageRgba8(buffer)
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .expect("encode png");
            bytes
        }

        let scene = parse_scene(XML).expect("parses");
        let mut media = MediaStore::new();
        media.insert("PHOTO", Some("image/png"), png([255, 0, 0, 255]));

        let before = render_with(&scene, 500.0, None, Some(&media));
        assert_eq!(before.get(50, 50), [255, 0, 0, 255], "the preset's picture");

        assert!(
            media.replace(
                "am-internal:///PHOTO.png",
                Some("image/png"),
                png([0, 0, 255, 255])
            ),
            "the layer's uri names media the store holds"
        );
        let after = render_with(&scene, 500.0, None, Some(&media));
        assert_eq!(
            after.get(50, 50),
            [0, 0, 255, 255],
            "the picture in its place"
        );
    }

    use am_import::parse_scene;

    fn scene() -> Scene {
        parse_scene(include_str!("../../../testdata/synthetic-preset.xml")).expect("parses")
    }

    #[test]
    fn depth_shrinks_towards_the_middle_of_the_canvas() {
        let center = [540.0, 540.0];
        let zoom = 540.0 / 30.0_f32.to_radians().tan();
        let flat = perspective(center, 0.0).unwrap().apply([0.0, 0.0]);
        assert!(flat[0].abs() < 1e-3 && flat[1].abs() < 1e-3);
        // Twice as far is half as big.
        let far = perspective(center, zoom).unwrap().apply([0.0, 0.0]);
        assert!((far[0] - 270.0).abs() < 1e-2 && (far[1] - 270.0).abs() < 1e-2);
        assert!(perspective(center, -zoom).is_none());
    }

    /// One device for the whole test binary. Several tests draw through the GPU,
    /// and creating that many Vulkan instances at once is racy: one of them
    /// loses and reports no adapter. `am-render`'s tests hit this too.
    fn gpu() -> &'static Gpu {
        static GPU: std::sync::OnceLock<Gpu> = std::sync::OnceLock::new();
        GPU.get_or_init(|| Gpu::new().expect("no GPU adapter available"))
    }

    /// The text-shaped effects are not shaders: they change the layout the
    /// string is shaped from. This pins that they are read where the layout is
    /// built, not dropped on the floor the way an unknown kind would be.
    #[test]
    fn text_effects_ask_the_layout_for_spacing_and_a_reveal() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <text id="1" label="title" startTime="0" endTime="1000" fillType="color"
        size="40.0" font="googlefonts?name=Inter&amp;weight=400">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <content>TITLE</content>
    <effect id="com.alightcreative.effects.textspacing">
      <property name="letterspacing" type="float" value="0.2"/>
      <property name="linespacing" type="float" value="1.5"/>
    </effect>
    <effect id="com.alightcreative.effects.textprogress">
      <property name="start" type="float" value="0.0"/>
      <property name="end" type="float" value="0.4"/>
    </effect>
  </text>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let style = text_style(&scene.layers[0], 0.0, 0.0);
        assert!(
            (style.tracking - 0.2).abs() < 1.0e-4,
            "tracking {}",
            style.tracking
        );
        assert!(
            (style.line_spacing - 1.5).abs() < 1.0e-4,
            "line spacing {}",
            style.line_spacing
        );
        assert!(
            (style.visible - 0.4).abs() < 1.0e-4,
            "visible {}",
            style.visible
        );
    }

    /// A counter rewrites the string before layout, so the style carries a
    /// number instead of the layer's placeholder text.
    #[test]
    fn a_counter_replaces_the_string_with_a_number() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="4000" fps="30">
  <text id="1" label="title" startTime="0" endTime="4000" fillType="color"
        size="40.0" font="googlefonts?name=Inter&amp;weight=400">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <content>x</content>
    <effect id="com.alightcreative.effects.counter">
      <property name="offset" type="float" value="0.0"/>
      <property name="scale" type="float" value="3.0"/>
    </effect>
  </text>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let at = |t: f32| text_style(&scene.layers[0], t, 0.0).content;
        assert_eq!(at(0.0).as_deref(), Some("0"));
        assert_eq!(at(2.0).as_deref(), Some("6"));
    }

    /// An absolute timecode reads the playhead.
    #[test]
    fn a_timecode_reads_the_playhead() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="4000" fps="30">
  <text id="1" label="tc" startTime="1000" endTime="4000" fillType="color"
        size="40.0" font="googlefonts?name=Inter&amp;weight=400">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <content>x</content>
    <effect id="com.alightcreative.effects.timecode">
      <property name="rel" type="boolean" value="false"/>
      <property name="frames" type="boolean" value="false"/>
    </effect>
  </text>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let style = text_style(&scene.layers[0], 0.0, 65_000.0);
        assert_eq!(style.content.as_deref(), Some("01:05"));
    }

    /// `texttransform` does not change the string: it changes how each glyph is
    /// drawn, and the style has to carry that through to the rasteriser.
    #[test]
    fn text_transform_asks_for_a_per_character_style() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <text id="1" label="title" startTime="0" endTime="1000" fillType="color"
        size="40.0" font="googlefonts?name=Inter&amp;weight=400">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <content>ARRIVE</content>
    <effect id="com.alightcreative.effects.texttransform">
      <property name="start" type="float" value="0.0"/>
      <property name="end" type="float" value="1.0"/>
      <property name="alpha" type="float" value="0.0"/>
      <property name="scale" type="float" value="-0.5"/>
      <property name="angle" type="float" value="90.0"/>
      <property name="offset" type="point" value="0.0,40.0"/>
    </effect>
  </text>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let style = text_style(&scene.layers[0], 0.0, 0.0);
        let chars = style.chars.expect("the transform reaches the rasteriser");
        assert_eq!(style.content, None, "the string is untouched");
        assert!(chars.alpha < 0.001, "characters start invisible");
        assert!((chars.angle - 90f32.to_radians()).abs() < 1.0e-4);
        assert!(chars.offset[1] > 30.0);
    }

    /// Length along a polyline, not point count: the halfway point of a line
    /// with an uneven pair of points still sits halfway along.
    #[test]
    fn a_point_rides_its_path_at_a_steady_speed() {
        let straight = point_along(&[[0.0, 0.0], [100.0, 0.0]], 0.5).expect("a point");
        assert!((straight.0[0] - 50.0).abs() < 0.01);
        assert!((straight.0[1]).abs() < 0.01);
        assert!(straight.1.abs() < 0.01, "and points along the line");

        // The first pair is short and the second is long: halfway by length is
        // well past the first point, which is what a point-count walk gets
        // wrong.
        let uneven = point_along(&[[0.0, 0.0], [10.0, 0.0], [110.0, 0.0]], 0.5).expect("a point");
        assert!(
            (uneven.0[0] - 55.0).abs() < 0.01,
            "halfway by length is 55, got {}",
            uneven.0[0]
        );
    }

    /// The effect offsets the layer to its path position and turns it along the
    /// tangent, which is what makes a bus follow a road.
    #[test]
    fn move_along_path_offsets_the_layer() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="car" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="0,0"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <size value="10.0,10.0"/>
    <path d="M 0 0 L 100 0 L 100 100"/>
    <effect id="com.alightcreative.effect.movealongpath">
      <property name="progress" type="float" value="0.75"/>
      <property name="tangent" type="boolean" value="true"/>
      <property name="angle" type="float" value="0.0"/>
    </effect>
  </shape>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let layer = &scene.layers[0];
        let mut xf = am_core::TransformSample::default();
        xf.location = [0.0, 0.0];
        move_along_path(layer, &mut xf, 0.0);
        // Three quarters along 100 + 100 is halfway down the second leg, so
        // the point sits at (100, 50) and the tangent has turned a quarter
        // turn — at exactly halfway it is still on the first leg.
        assert!(
            (xf.location[0] - 100.0).abs() < 0.5 && (xf.location[1] - 50.0).abs() < 0.5,
            "landed at {:?}",
            xf.location
        );
        assert!(
            xf.rotation.abs() > 0.01,
            "and turned onto the second leg, got {:?} path {:?}",
            xf.rotation,
            layer.path
        );
    }

    /// A brush layer has a box too, so a click on its ink selects it.
    #[test]
    fn a_brush_layer_can_be_picked_by_its_strokes() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <brush id="1" label="ink" startTime="0" endTime="1000" fillType="color">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFF0000"/>
    <brushStrokes>
      <brushPath width="20.0">
        <path d="M -30 0 L 30 0"/>
      </brushPath>
    </brushStrokes>
  </brush>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let quads = selection_quads(&scene, 500.0);
        assert_eq!(quads.len(), 1, "{quads:?}");
        let [[x0, y0], [x1, _], [_, y1], _] = quads[0].1;
        // The stroke runs 20..80 across at y 50, ten units thick either side.
        assert!(x0 <= 20.0 && x1 >= 80.0, "{x0} {x1}");
        assert!(y0 <= 40.0 && y1 >= 60.0, "{y0} {y1}");
    }

    /// A brush stroke draws as a band of its width, not a hairline.
    #[test]
    fn a_brush_stroke_draws_a_band() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <brush id="1" label="ink" startTime="0" endTime="1000" fillType="color">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFF0000"/>
    <brushStrokes>
      <brushPath width="20.0">
        <path d="M -30 0 L 30 0"/>
      </brushPath>
    </brushStrokes>
  </brush>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let frame = render_with(&scene, 500.0, Some(gpu()), None);
        assert_eq!(frame.get(50, 50), [255, 0, 0, 255], "the middle is ink");
        assert_eq!(frame.get(50, 58), [255, 0, 0, 255], "and it has its width");
        // Away from the stroke the frame is the scene's own background, which
        // is opaque black — so the question is the colour, not the alpha.
        assert_eq!(frame.get(50, 30), [0, 0, 0, 255], "well away it is empty");
        assert_eq!(frame.get(10, 50), [0, 0, 0, 255], "and so beyond its ends");
    }

    /// `drawing.progress` trims the stroke, and `strokecolor` recolours it.
    #[test]
    fn the_drawing_effects_trim_and_recolour() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <brush id="1" label="ink" startTime="0" endTime="1000" fillType="color">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFF0000"/>
    <brushStrokes>
      <brushPath width="20.0">
        <path d="M -30 0 L 30 0"/>
      </brushPath>
    </brushStrokes>
    <effect id="com.alightcreative.effects.drawing.progress">
      <property name="start" type="float" value="0.0"/>
      <property name="end" type="float" value="50.0"/>
    </effect>
    <effect id="com.alightcreative.effects.drawing.strokecolor">
      <property name="color" type="color" value="#FF00FF00"/>
    </effect>
  </brush>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let frame = render_with(&scene, 500.0, Some(gpu()), None);
        assert_eq!(frame.get(45, 50), [0, 255, 0, 255], "recoloured green");
        assert_eq!(
            frame.get(70, 50),
            [0, 0, 0, 255],
            "the second half is trimmed"
        );
    }

    /// A group's `growparts` grows its children one after another, so a
    /// half-done frame is neither the start nor the end.
    #[test]
    fn growparts_grows_the_children_staggered() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <group id="1" label="parts" startTime="0" endTime="1000">
    <transform><location value="50,50"/></transform>
    <effect id="com.alightcreative.effect.growparts">
      <property name="progress" type="float" value="0.5"/>
      <property name="depth" type="float" value="1.0"/>
    </effect>
    <shape id="2" label="a" startTime="0" endTime="1000" fillType="color" s=".rect">
      <transform><location value="-20,0"/></transform>
      <fillColor value="#FFFF0000"/>
      <property name="size" type="vec2" value="10,10"/>
    </shape>
    <shape id="3" label="b" startTime="0" endTime="1000" fillType="color" s=".rect">
      <transform><location value="20,0"/></transform>
      <fillColor value="#FF00FF00"/>
      <property name="size" type="vec2" value="10,10"/>
    </shape>
  </group>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let frame = render_with(&scene, 500.0, Some(gpu()), None);
        // The first part has come most of the way, the second has barely
        // started: its centre is covered but its corner is not.
        assert_eq!(frame.get(30, 50), [255, 0, 0, 255], "the first part grew");
        assert_eq!(
            frame.get(70, 50),
            [0, 0, 0, 255],
            "the second has not finished"
        );
        assert_eq!(
            frame.get(30, 54),
            [255, 0, 0, 255],
            "halfway is half the size"
        );
    }

    /// `shakeparts` moves each child differently, so the frame changes from one
    /// moment to the next while the group itself does not move.
    #[test]
    fn shakeparts_moves_the_children_apart() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="2000" fps="30">
  <group id="1" label="parts" startTime="0" endTime="2000">
    <transform><location value="50,50"/></transform>
    <effect id="com.alightcreative.effect.shakeparts">
      <property name="magnitude" type="float" value="30.0"/>
      <property name="evolution" type="float" value="2.0"/>
    </effect>
    <shape id="2" label="a" startTime="0" endTime="2000" fillType="color" s=".rect">
      <transform><location value="-15,0"/></transform>
      <fillColor value="#FFFF0000"/>
      <property name="size" type="vec2" value="6,6"/>
    </shape>
  </group>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let a = render_with(&scene, 100.0, Some(gpu()), None);
        let b = render_with(&scene, 900.0, Some(gpu()), None);
        assert_ne!(a.data, b.data, "the part moved between the two moments");
    }

    /// `morphpath` and `facemotion` have nothing in the file to drive them: a
    /// preset without a tracked face or a second path renders exactly as it
    /// would with the effect removed.
    #[test]
    fn the_data_less_effects_pass_the_layer_through() {
        const BASE: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="a" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFF0000"/>
    <property name="size" type="vec2" value="20,20"/>
    {effects}
  </shape>
</scene>"##;
        let plain = parse_scene(&BASE.replace("{effects}", "")).expect("parses");
        let expected = render_with(&plain, 500.0, Some(gpu()), None);
        for id in [
            "com.alightcreative.effect.morphpath",
            "com.alightcreative.effects.facemotion",
        ] {
            let xml = BASE.replace(
                "{effects}",
                &format!(
                    r#"<effect id="{id}"><property name="progress" type="float" value="0.5"/></effect>"#
                ),
            );
            let scene = parse_scene(&xml).expect("parses");
            let frame = render_with(&scene, 500.0, Some(gpu()), None);
            assert_eq!(frame.data, expected.data, "{id} should change nothing here");
        }
    }

    /// A text layer with neither effect has to lay out exactly as before: the
    /// neutral style is what every other preset relies on.
    #[test]
    fn a_plain_text_layer_gets_the_neutral_style() {
        let scene = scene();
        let text = scene
            .layers
            .iter()
            .find(|layer| matches!(layer.kind, LayerKind::Text(_)))
            .expect("the synthetic preset has a text layer");
        let style = text_style(text, 0.0, 0.0);
        assert_eq!(style.tracking, 0.0);
        assert_eq!(style.line_spacing, 1.0);
        assert_eq!(style.visible, 1.0);
    }

    /// `lift` copies the backdrop into the layer, so a full-canvas rect with
    /// `fill=0` must leave the frame exactly as it found it. Before the
    /// backdrop was handed to the stack pass it got a 1x1 transparent stand-in
    /// instead, and `lift` mixed the whole canvas down to nothing — one preset
    /// rendered pure transparent black because its last two layers did this.
    #[test]
    fn lift_at_zero_fill_lets_the_backdrop_through() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="red" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFF0000"/>
    <property name="size" type="vec2" value="50,50"/>
  </shape>
  <shape id="2" label="grade" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FF00FF00"/>
    <property name="size" type="vec2" value="50,50"/>
    <effect id="com.alightcreative.effects.lift" locallyApplied="false">
      <property name="fill" type="float" value="0.0"/>
    </effect>
  </shape>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let frame = render_with(&scene, 500.0, Some(gpu()), None);
        assert_eq!(
            frame.get(50, 50),
            [255, 0, 0, 255],
            "the grade passes the frame through"
        );
        assert!(
            frame.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
            "nothing erased"
        );
    }

    fn flat_ctx() -> Ctx {
        Ctx {
            canvas_w: 100,
            canvas_h: 100,
            scale: 1.0,
            bg: [0.0; 4],
            scene_center: [50.0, 50.0],
            fps: 60.0,
        }
    }

    /// The layer's blur travel at canvas point (u, v), in pixels of a 100x100
    /// canvas, one 60 fps frame back from the middle of a 2 s scene.
    fn travel(xml: &str, id: u32, u: f32, v: f32) -> [f32; 2] {
        let scene = parse_scene(xml).expect("parses");
        let layer = scene.layers.iter().find(|l| l.id == id).expect("layer");
        let ctx = flat_ctx();
        let place = |ms: f64| {
            let (chain, _) = parent_pose(&scene.layers, layer, &ctx, ms);
            chain.mul(Mat::from_transform(&layer_pose(layer, &ctx, ms)))
        };
        let (x, y) = motion_field(
            layer,
            0.5,
            &ctx,
            place(1000.0),
            place(1000.0 - 1000.0 / 60.0),
        );
        [
            (x[0] * u + x[1] * v + x[2]) * 100.0,
            (y[0] * u + y[1] * v + y[2]) * 100.0,
        ]
    }

    fn mover(transform: &str, flags: &str) -> String {
        format!(
            r##"<scene width="100" height="100" totalTime="2000" fps="60">
  <shape id="1" startTime="0" endTime="2000" fillType="color" s=".rect">
    <transform>{transform}</transform>
    <fillColor value="#FFFFFFFF"/>
    <property name="size" type="vec2" value="10,10"/>
    <effect id="com.alightcreative.effects.motionblur4">{flags}</effect>
  </shape>
</scene>"##
        )
    }

    /// A piece cut from a longer animation keeps keyframes before its start.
    /// Its first frame is blurred by the movement leading into it, not by the
    /// jump that follows.
    #[test]
    fn the_first_frame_of_a_cut_piece_looks_back_past_its_start() {
        let xml = mover(
            r#"<location><kf t="-1.0" v="0,0"/><kf t="0.0" v="600,0"/><kf t="0.01" v="600,900"/></location>"#,
            "",
        );
        let scene = am_import::parse_scene(&xml).unwrap();
        let layer = &scene.layers[0];
        let ctx = Ctx {
            canvas_w: 100,
            canvas_h: 100,
            scale: 1.0,
            bg: [0.0; 4],
            scene_center: [50.0, 50.0],
            fps: 60.0,
        };
        let frame_ms = 1000.0 / 60.0;
        let other = blur_reference_ms(layer, 0.0, frame_ms);
        assert!(other < 0.0, "got {other}");
        let was = pose_one_frame_away(layer, &ctx, 0.0, other).location;
        assert!((was[0] - 595.0).abs() < 0.1 && was[1].abs() < 0.1, "{was:?}");
    }

    /// The keyframes run 0 .. 600 over 2 s, so 5 units a frame at 60 fps.
    #[test]
    fn motion_blur_covers_one_frame_of_travel() {
        let xml = mover(
            r#"<location><kf t="0.0" v="0,0"/><kf t="1.0" v="600,0"/></location>"#,
            "",
        );
        let [x, y] = travel(&xml, 1, 0.5, 0.5);
        assert!((x.abs() - 5.0).abs() < 0.1, "got {x}");
        assert!(y.abs() < 1e-3, "no vertical travel here");
    }

    /// A zoom moves the edges and leaves the pivot where it is; switching
    /// `useScale` off leaves nothing to blur.
    #[test]
    fn motion_blur_follows_a_zoom() {
        let zoom =
            r#"<location value="50,50"/><scale><kf t="0.0" v="1,1"/><kf t="1.0" v="3,3"/></scale>"#;
        let xml = mover(zoom, "");
        assert!(
            travel(&xml, 1, 0.5, 0.5)[0].abs() < 1e-3,
            "pivot holds still"
        );
        assert!(travel(&xml, 1, 0.7, 0.5)[0].abs() > 0.1, "edge travels");
        let off = mover(
            zoom,
            r#"<property name="useScale" type="bool" value="false"/>"#,
        );
        assert!(travel(&off, 1, 0.7, 0.5)[0].abs() < 1e-3);
    }

    /// Shaking a null is how presets shake what is parented to it.
    #[test]
    fn a_parents_transform_effect_moves_the_child() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="2000" fps="60">
  <nullobj id="7" startTime="0" endTime="2000">
    <transform><location value="50,50"/></transform>
    <effect id="com.alightcreative.effects.oscillate3">
      <property name="mag" type="float" value="40"/>
      <property name="freq" type="float" value="3"/>
      <property name="angle" type="float" value="0"/>
    </effect>
  </nullobj>
  <shape id="1" parent="7" startTime="0" endTime="2000" fillType="color" s=".rect">
    <transform/>
  </shape>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let child = &scene.layers[1];
        let ctx = flat_ctx();
        let at = |ms: f64| {
            parent_pose(&scene.layers, child, &ctx, ms)
                .0
                .apply([0.0, 0.0])
        };
        let (a, b) = (at(100.0), at(200.0));
        assert!((a[0] - b[0]).hypot(a[1] - b[1]) > 1.0, "{a:?} {b:?}");
    }

    /// A layer's effects work on that layer's picture, not on what is below it.
    #[test]
    fn a_layers_effect_leaves_the_backdrop_alone() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FF404040"/>
    <property name="size" type="vec2" value="50,50"/>
  </shape>
  <shape id="2" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="10,10"/></transform>
    <fillColor value="#FF404040"/>
    <property name="size" type="vec2" value="10,10"/>
    <effect id="com.alightcreative.effects.exposure" locallyApplied="false">
      <property name="exposure" type="float" value="1.0"/>
    </effect>
  </shape>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let frame = render_with(&scene, 500.0, Some(gpu()), None);
        let w = frame.width as usize;
        let red = |x: usize, y: usize| frame.data[(y * w + x) * 4];
        assert!(red(w / 10, w / 10) > 100, "the layer itself is brighter");
        assert!(
            red(w / 2, w / 2).abs_diff(0x40) <= 2,
            "what is below is not: {}",
            red(w / 2, w / 2)
        );
    }

    #[test]
    fn a_text_layer_that_names_no_font_still_draws_its_words() {
        const XML: &str = r##"<scene width="200" height="100" totalTime="1000" fps="30">
  <text id="1" startTime="0" endTime="1000" fillType="color" size="18">
    <transform><location value="100,50"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <content>Text</content>
  </text>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let frame = render_with(&scene, 500.0, None, None);
        let lit = frame.data.chunks_exact(4).filter(|p| p[0] > 128).count();
        // Letters leave most of the frame dark; the stand-in box that used to
        // appear here lit a solid block.
        let box_like = (54.0f32 * 4.0 * 54.0) as usize;
        assert!(lit > 0 && lit < box_like / 2, "{lit} lit pixels");
    }

    #[test]
    fn a_text_layer_with_no_words_draws_nothing() {
        const XML: &str = r##"<scene width="100" height="100" totalTime="1000" fps="30">
  <text id="1" startTime="0" endTime="1000" fillType="color" size="18">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <content></content>
  </text>
</scene>"##;
        let scene = parse_scene(XML).expect("parses");
        let frame = render_with(&scene, 500.0, None, None);
        assert!(frame.data.chunks_exact(4).all(|p| p[..3] == [0, 0, 0]));
    }

    #[test]
    fn renders_something_opaque() {
        let scene = scene();
        let frame = render_with(&scene, 1500.0, None, None);
        assert_eq!(frame.width, 720);
        assert!(frame.data.len() == 720 * 720 * 4);
        // Every pixel is opaque because the backdrop is painted first.
        assert!(frame.data.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn empty_time_still_shows_background() {
        let scene = scene();
        let frame = render_with(&scene, 100.0, None, None);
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

    // ------------------------------------------------------------------ text

    fn text_scene(font: &str, colour: &str, effect: &str) -> am_core::scene::Scene {
        let xml = format!(
            r##"<scene title="t" width="400" height="200" totalTime="1000" fps="30">
  <text id="1" label="cap" startTime="0" endTime="1000" fillType="color"
        size="40.000000" font="{font}" wrapWidth="0" align="center">
    <transform><location value="200.000000,100.000000"/></transform>
    <fillColor value="{colour}"/>
    <content>Hello</content>
    {effect}
  </text>
</scene>"##
        );
        parse_scene(&xml).expect("parses")
    }

    fn ink_pixels(frame: &Frame, bg: [u8; 3]) -> usize {
        frame
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0..3] != bg)
            .count()
    }

    /// A text layer must draw letters, not the placeholder box. Both have ink,
    /// so the test has to look at the *shape*: letters leave gaps between them,
    /// a filled box does not.
    #[test]
    fn a_text_layer_draws_letters() {
        let scene = text_scene("Arial", "#FFFFFFFF", "");
        let frame = render_with(&scene, 500.0, None, None);
        let bg = [
            to_u8(scene.bg_color.r),
            to_u8(scene.bg_color.g),
            to_u8(scene.bg_color.b),
        ];
        let ink = ink_pixels(&frame, bg);
        assert!(ink > 200, "expected letters, got {ink} lit pixels");

        // A box covering the block would be nearly solid; letters leave empty
        // pixels inside the block's rows.
        let mut row_has_gap = false;
        for y in 0..frame.height {
            let lit: Vec<u32> = (0..frame.width)
                .filter(|x| frame.get(*x, y)[0..3] != bg)
                .collect();
            if lit.len() > 4 {
                let span = lit[lit.len() - 1] - lit[0];
                if (span as usize + 1) > lit.len() * 2 {
                    row_has_gap = true;
                    break;
                }
            }
        }
        assert!(row_has_gap, "no gaps between strokes: this is not text");
    }

    #[test]
    fn text_takes_the_fill_colour() {
        let scene = text_scene("Arial", "#FFFF0000", "");
        let frame = render_with(&scene, 500.0, None, None);
        let reddish = frame
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 200 && p[1] < 80 && p[2] < 80)
            .count();
        assert!(reddish > 100, "letters should be red, {reddish} red pixels");
    }

    /// The point of rasterising text into the layer rather than drawing it on
    /// top: the effect chain has to apply to the letters.
    #[test]
    fn a_blur_on_a_text_layer_smears_the_letters() {
        let sharp = render_with(
            &text_scene("Arial", "#FFFFFFFF", ""),
            500.0,
            Some(gpu()),
            None,
        );
        let bg = [0u8, 0, 0];
        let soft = render_with(
            &text_scene(
                "Arial",
                "#FFFFFFFF",
                r##"<effect id="com.alightcreative.effects.gaussianblur" locallyApplied="true">
      <property name="strength" type="float" value="2.0"/></effect>"##,
            ),
            500.0,
            Some(gpu()),
            None,
        );

        let edge = |frame: &Frame| {
            frame
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 8 && p[0] < 247)
                .count()
        };
        // A blur turns hard edges into gradients, so the count of in-between
        // values has to go up. If the effect were skipped this would not move.
        assert!(
            edge(&soft) > edge(&sharp) * 2,
            "blur did not reach the text: {} soft vs {} sharp partial pixels",
            edge(&soft),
            edge(&sharp)
        );
        // Blur spreads ink, so more pixels end up partially lit than either
        // fully lit or fully dark.
        assert!(
            ink_pixels(&soft, bg) > ink_pixels(&sharp, bg),
            "blur should spread the letters wider: {} soft vs {} sharp",
            ink_pixels(&soft, bg),
            ink_pixels(&sharp, bg)
        );
    }

    /// No font, no letters — but the layer must still show something, the way a
    /// missing picture falls back to a tint.
    #[test]
    fn a_text_layer_without_its_font_still_draws_the_box() {
        let scene = text_scene("Definitely Not Installed", "#FFFFFFFF", "");
        let frame = render_with(&scene, 500.0, None, None);
        let bg = [
            to_u8(scene.bg_color.r),
            to_u8(scene.bg_color.g),
            to_u8(scene.bg_color.b),
        ];
        assert!(
            ink_pixels(&frame, bg) > 100,
            "the placeholder box should still be drawn"
        );
    }

    // ------------------------------------------------------------- layer box

    /// The box an effect measures from has to be the layer's own, carried
    /// through the transform. A bounding box of the drawn polygon would be a
    /// square here, because a 240x60 rectangle at 45 degrees has square bounds —
    /// which is exactly the bug this test exists to catch.
    #[test]
    fn layer_box_follows_the_layer_through_rotation() {
        let angle = std::f32::consts::FRAC_PI_4;
        let (c, s) = (angle.cos(), angle.sin());
        // Rotate by 45 degrees about the canvas centre.
        let mat = Mat([c, s, -c, s, 200.0, 200.0]);
        let local = vec![
            [-120.0, -30.0],
            [120.0, -30.0],
            [120.0, 30.0],
            [-120.0, 30.0],
        ];
        let box_ = layer_box(&local, |p| mat.apply(p), 400, 400);

        let len = |v: [f32; 2]| (v[0] * v[0] + v[1] * v[1]).sqrt();
        // 120 px half-width and 30 px half-height, normalised by 400.
        assert!(
            (len(box_.ex) - 120.0 / 400.0).abs() < 1e-3,
            "ex should be half the long side: {:?}",
            box_.ex
        );
        assert!(
            (len(box_.ey) - 30.0 / 400.0).abs() < 1e-3,
            "ey should be half the short side: {:?}",
            box_.ey
        );
        // The axes must be perpendicular and at 45 degrees, i.e. carried by the
        // rotation rather than left axis-aligned.
        assert!(box_.ex[0].abs() > 0.2 && box_.ey[1].abs() > 0.05);
        assert!(
            (box_.ex[0].abs() - box_.ex[1].abs()).abs() < 1e-3,
            "ex should sit on the diagonal: {:?}",
            box_.ex
        );
        assert!((box_.size()[0] / box_.size()[1] - 4.0).abs() < 0.05);
    }

    /// The falloff has to use the layer's own box. A 240x60 layer at 45
    /// degrees has square *bounds*, so an axis-aligned box makes the vignette
    /// fade by screen position instead of by the layer's shape. Two points at
    /// the same fraction of their own axis must therefore come out the same
    /// colour, and the same points under an axis-aligned box would not.
    #[test]
    fn vignette_measures_the_rotated_layer_not_its_bounds() {
        let scene = am_import::parse_scene(
            r##"<scene width="400" height="400" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color">
    <transform>
      <location value="200,200"/><rotation value="45"/><scale value="1,1"/><anchor value="0,0"/>
    </transform>
    <fillColor value="#FFFFFFFF"/>
    <path d="M -120 -30L 120 -30L 120 30L -120 30Z"/>
    <effect id="com.alightcreative.effects.vignette" locallyApplied="true">
      <property name="scale" type="float" value="1.0"/>
      <property name="roundness" type="float" value="0.0"/>
      <property name="feather" type="float" value="0.2"/>
      <property name="strength" type="float" value="1.0"/>
    </effect>
  </shape>
</scene>"##,
        )
        .expect("parses");
        let frame = render_with(&scene, 500.0, Some(gpu()), None);
        let lum = |c: [u8; 3]| c[0] as u32 + c[1] as u32 + c[2] as u32;

        // 110 px along the long axis (s = 110/120) and 27.5 px along the short
        // one (t = 27.5/30) — both at the same 0.92 of their half-extent, both
        // well inside the shape.
        let along_the_length = corner(&frame, 278, 278);
        let across_the_width = corner(&frame, 181, 219);

        assert!(
            lum(along_the_length) > 0 && lum(across_the_width) > 0,
            "both samples must be inside the layer: {along_the_length:?} {across_the_width:?}"
        );
        assert!(
            lum(along_the_length).abs_diff(lum(across_the_width)) < 24,
            "the same fraction of each axis should shade the same, got              {} along the length and {} across the width",
            lum(along_the_length),
            lum(across_the_width)
        );
        // ...and the effect has to have done something at all.
        assert!(lum(along_the_length) < 3 * 255);
    }

    // -------------------------------------------------------------- gradient

    /// A square layer filling the middle of the canvas, with a gradient fill.
    fn gradient_scene(
        kind: &str,
        from: &str,
        to: &str,
        start: &str,
        end: &str,
        rot: f32,
    ) -> am_core::scene::Scene {
        let xml = format!(
            r##"<scene title="g" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="g" startTime="0" endTime="1000" fillType="gradient">
    <transform>
      <location value="100.000000,100.000000"/>
      <rotation value="{rot}"/>
      <scale value="1,1"/>
      <anchor value="0,0"/>
    </transform>
    <gradient type="{kind}" startColor="{from}" endColor="{to}" start="{start}" end="{end}"/>
    <path d="M -90.0 -90.0L 90.0 -90.0L 90.0 90.0L -90.0 90.0Z"/>
  </shape>
</scene>"##
        );
        am_import::parse_scene(&xml).expect("parses")
    }

    fn corner(frame: &Frame, x: u32, y: u32) -> [u8; 3] {
        let p = frame.get(x, y);
        [p[0], p[1], p[2]]
    }

    /// The old behaviour painted one flat average colour, so "is it a gradient"
    /// is exactly this: the left edge and the right edge must differ.
    #[test]
    fn a_linear_gradient_varies_across_the_layer() {
        let scene = gradient_scene(
            "linear",
            "#FFFF0000",
            "#FF0000FF",
            "0.0,0.5",
            "1.0,0.5",
            0.0,
        );
        let frame = render_with(&scene, 500.0, None, None);

        let left = corner(&frame, 20, 100);
        let mid = corner(&frame, 100, 100);
        let right = corner(&frame, 180, 100);

        assert!(
            left[0] > 200 && left[2] < 40,
            "left should be red: {left:?}"
        );
        assert!(
            right[2] > 200 && right[0] < 40,
            "right should be blue: {right:?}"
        );
        assert!(
            mid[0] > 80 && mid[0] < 200 && mid[2] > 80 && mid[2] < 200,
            "the middle should be a mix: {mid:?}"
        );
    }

    /// Direction comes from `start`/`end`, not from the box: flipping the axis
    /// has to flip the ramp.
    #[test]
    fn a_reversed_gradient_axis_reverses_the_ramp() {
        let fwd = render_with(
            &gradient_scene(
                "linear",
                "#FFFF0000",
                "#FF0000FF",
                "0.0,0.5",
                "1.0,0.5",
                0.0,
            ),
            500.0,
            None,
            None,
        );
        let rev = render_with(
            &gradient_scene(
                "linear",
                "#FFFF0000",
                "#FF0000FF",
                "1.0,0.5",
                "0.0,0.5",
                0.0,
            ),
            500.0,
            None,
            None,
        );
        let y = 100;
        assert!(corner(&fwd, 20, y)[0] > 200, "fwd left red");
        assert!(corner(&rev, 20, y)[2] > 200, "rev left blue");
        assert!(corner(&rev, 180, y)[0] > 200, "rev right red");
    }

    /// Rotation must carry the gradient, because the sampling runs through the
    /// layer's inverse transform. Rotating 90 degrees turns a left-to-right
    /// ramp into a top-to-bottom one.
    #[test]
    fn rotation_carries_the_gradient() {
        let frame = render_with(
            &gradient_scene(
                "linear",
                "#FFFF0000",
                "#FF0000FF",
                "0.0,0.5",
                "1.0,0.5",
                90.0,
            ),
            500.0,
            None,
            None,
        );
        // 90 degrees clockwise: the low end of the axis now points up.
        let top = corner(&frame, 100, 20);
        let bottom = corner(&frame, 100, 180);
        assert!(
            top[0] > 150 && bottom[2] > 150,
            "ramp should run top to bottom, got top {top:?} bottom {bottom:?}"
        );
    }

    #[test]
    fn a_radial_gradient_is_brightest_at_its_centre() {
        let frame = render_with(
            &gradient_scene(
                "radial",
                "#FFFF0000",
                "#FF0000FF",
                "0.5,0.5",
                "1.0,0.5",
                0.0,
            ),
            500.0,
            None,
            None,
        );
        let centre = corner(&frame, 100, 100);
        let edge = corner(&frame, 175, 100);
        assert!(centre[0] > 200 && centre[2] < 40, "centre red: {centre:?}");
        assert!(
            edge[2] > 180 && edge[0] < 80,
            "edge should be bluer: {edge:?}"
        );
    }

    /// A zero-length axis is a real state (the handle has not been dragged yet).
    /// It must not produce NaN, and the layer must still be painted.
    #[test]
    fn a_degenerate_gradient_still_fills_the_shape() {
        let scene = gradient_scene(
            "linear",
            "#FFFF0000",
            "#FF0000FF",
            "0.5,0.5",
            "0.5,0.5",
            0.0,
        );
        let frame = render_with(&scene, 500.0, None, None);
        let lit = frame
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .count();
        assert!(lit > 5000, "shape should be filled, got {lit} pixels");
        // With a zero-length axis the ramp collapses, so every covered pixel
        // must be the same colour. Noise or a half-filled shape here would mean
        // the division by a zero-length axis leaked through.
        let bg = [
            to_u8(scene.bg_color.r),
            to_u8(scene.bg_color.g),
            to_u8(scene.bg_color.b),
        ];
        let mut colours: Vec<[u8; 4]> = frame
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            // Fully covered pixels only: the edges carry partial coverage and
            // the backdrop is opaque too, so both would show up as "distinct".
            .filter(|p| p[3] == 255 && p[0..3] != bg)
            .collect();
        colours.sort_unstable();
        colours.dedup();
        assert_eq!(
            colours.len(),
            1,
            "a collapsed gradient should be one flat colour, got {} distinct",
            colours.len()
        );
    }

    #[test]
    fn a_sweep_gradient_wraps_around_its_handle() {
        let frame = render_with(
            &gradient_scene("sweep", "#FFFF0000", "#FF0000FF", "0.5,0.5", "1.0,0.5", 0.0),
            500.0,
            None,
            None,
        );
        // Opposite sides of the wheel are half a turn apart, so their colours
        // must differ as much as the two end stops do.
        let right = corner(&frame, 170, 100);
        let left = corner(&frame, 30, 100);
        let sum = |c: [u8; 3]| c.iter().map(|v| *v as i32).sum::<i32>();
        assert!(
            (sum(right) - sum(left)).abs() > 80 || (right[0] as i32 - left[0] as i32).abs() > 80,
            "sweep should differ across the wheel: {right:?} vs {left:?}"
        );
    }

    // ------------------------------------------------------- tier A (part 4)

    /// The ids and property names come from the preset itself, so a mapping
    /// typo here would leave the effect silently unapplied — the layer would
    /// just look untouched.
    #[test]
    fn the_new_effects_resolve_from_a_preset() {
        let scene = am_import::parse_scene(
            r##"<scene width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100,100"/><scale value="1,1"/><anchor value="0,0"/></transform>
    <fillColor value="#FF808080"/>
    <path d="M -80 -80L 80 -80L 80 80L -80 80Z"/>
    <effect id="com.alightcreative.gradientmap" locallyApplied="true">
      <property name="color1" type="color" value="#FFFF0000"/>
      <property name="color2" type="color" value="#FF0000FF"/>
    </effect>
    <effect id="com.alightcreative.effects.dblur" locallyApplied="true">
      <property name="strength" type="float" value="0.1"/>
      <property name="angle" type="float" value="90.0"/>
    </effect>
    <effect id="com.alightcreative.effects.zoomblur2" locallyApplied="true">
      <property name="strength" type="float" value="0.1"/>
      <property name="centerPoint" type="point" value="0,0"/>
      <property name="adaptive" type="switch" value="true"/>
    </effect>
    <effect id="com.alightcreative.effects.dissolve" locallyApplied="true">
      <property name="amount" type="float" value="0.0"/>
      <property name="seed" type="float" value="0.0"/>
    </effect>
  </shape>
</scene>"##,
        )
        .expect("parses");
        let effects = pixel_effects(&scene.layers[0], 500.0, true, 0.0, [1080.0, 1920.0]);
        assert_eq!(effects.len(), 4, "all four should resolve: {effects:?}");
        assert!(matches!(effects[0], PixelEffect::GradientMap { .. }));
        assert!(matches!(effects[1], PixelEffect::DirectionalBlur { .. }));
        assert!(matches!(effects[2], PixelEffect::ZoomBlur { .. }));
        assert!(matches!(effects[3], PixelEffect::Dissolve { .. }));
    }

    /// End to end: a mid-grey layer through a red-to-blue gradient map must come
    /// out in between, not grey.
    #[test]
    fn gradientmap_recolours_a_scene() {
        let scene = am_import::parse_scene(
            r##"<scene width="160" height="160" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color">
    <transform><location value="80,80"/><scale value="1,1"/><anchor value="0,0"/></transform>
    <fillColor value="#FF808080"/>
    <path d="M -60 -60L 60 -60L 60 60L -60 60Z"/>
    <effect id="com.alightcreative.gradientmap" locallyApplied="true">
      <property name="color1" type="color" value="#FFFF0000"/>
      <property name="color2" type="color" value="#FF000080"/>
    </effect>
  </shape>
</scene>"##,
        )
        .expect("parses");
        let frame = render_with(&scene, 500.0, Some(gpu()), None);
        let c = corner(&frame, 80, 80);
        assert!(
            c[0] > 120 && c[2] > 40 && (c[0] as i32 - c[2] as i32).abs() < 200,
            "grey through red-to-navy should be a mix of the two: {c:?}"
        );
    }

    // ------------------------------------------------------- precompositions

    /// A precomposition is drawn into its own picture at its own size, then
    /// placed by the embedScene layer's transform. Hoisting its children into
    /// the parent instead would read their coordinates in the wrong space.
    #[test]
    fn a_nested_scene_draws_inside_its_own_box() {
        let scene = am_import::parse_scene(
            r##"<scene width="200" height="200" totalTime="1000" fps="30">
  <embedScene id="1" startTime="0" endTime="1000">
    <transform><location value="100,100"/><scale value="1,1"/><anchor value="0,0"/></transform>
    <scene width="100" height="100" totalTime="1000" fps="30" bgcolor="#00000000">
      <shape id="2" startTime="0" endTime="1000" fillType="color">
        <transform><location value="50,50"/><scale value="1,1"/><anchor value="0,0"/></transform>
        <fillColor value="#FFFF0000"/>
        <path d="M -50 -50L 50 -50L 50 50L -50 50Z"/>
      </shape>
    </scene>
  </embedScene>
</scene>"##,
        )
        .expect("parses");
        let frame = render_with(&scene, 500.0, None, None);

        assert_eq!(
            corner(&frame, 100, 100),
            [255, 0, 0],
            "the precomp's centre"
        );
        assert_eq!(corner(&frame, 60, 60), [255, 0, 0], "inside the 100px box");
        let outside = corner(&frame, 10, 10);
        assert!(
            outside[0] < 40,
            "outside the precomp's box must stay clear, got {outside:?}"
        );
    }

    // ------------------------------------------------------- clipping masks

    fn clip_scene(masked: bool, hide_below: bool) -> am_core::scene::Scene {
        let clip = if masked {
            r#" clippingMask="true""#
        } else {
            ""
        };
        let hidden = if hide_below { r#" hidden="true""# } else { "" };
        am_import::parse_scene(&format!(
            r##"<scene width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" startTime="0" endTime="1000" fillType="color"{hidden}>
    <transform><location value="100,100"/><scale value="1,1"/><anchor value="0,0"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <path d="M -100 -100L 0 -100L 0 100L -100 100Z"/>
  </shape>
  <shape id="2" startTime="0" endTime="1000" fillType="color"{clip}>
    <transform><location value="100,100"/><scale value="1,1"/><anchor value="0,0"/></transform>
    <fillColor value="#FFFF0000"/>
    <path d="M -100 -100L 100 -100L 100 100L -100 100Z"/>
  </shape>
</scene>"##
        ))
        .expect("parses")
    }

    /// The clipped layer covers the whole frame, so without the mask it paints
    /// everywhere. With it, only the half where the layer below shows.
    #[test]
    fn a_clipping_mask_keeps_only_what_the_layer_below_covers() {
        let unmasked = render_with(&clip_scene(false, false), 500.0, None, None);
        assert_eq!(
            corner(&unmasked, 50, 100),
            [255, 0, 0],
            "control: red on the left"
        );
        assert_eq!(
            corner(&unmasked, 150, 100),
            [255, 0, 0],
            "control: red on the right"
        );

        let masked = render_with(&clip_scene(true, false), 500.0, None, None);
        assert_eq!(
            corner(&masked, 50, 100),
            [255, 0, 0],
            "kept where the mask is"
        );
        let right = corner(&masked, 150, 100);
        assert!(
            right[0] < 40,
            "clipped away where the layer below is absent, got {right:?}"
        );
    }

    /// The mask is the layer *rendered*, not its outline: hiding it leaves the
    /// clipped layer with nothing to show through.
    #[test]
    fn a_clipping_mask_follows_a_hidden_layer_and_hides_the_result() {
        let frame = render_with(&clip_scene(true, true), 500.0, None, None);
        // Red specifically: the backdrop is opaque too, so a coverage count
        // would just be counting the whole frame.
        let red = frame
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 40)
            .count();
        assert_eq!(red, 0, "nothing should survive, got {red} red pixels");
    }

    // ------------------------------------------------------- colour effects

    /// A full-frame layer of `fill` carrying one effect, rendered once.
    /// Returns the centre pixel, which the effect has had all to itself.
    fn one_effect(id: &str, props: &str, fill: &str) -> [u8; 4] {
        let xml = format!(
            r##"<scene title="fx" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="a" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100.000000,100.000000"/></transform>
    <fillColor value="{fill}"/>
    <path d="M -100.0 -100.0L 100.0 -100.0L 100.0 100.0L -100.0 100.0L -100.0 -100.0Z"/>
    <effect id="com.alightcreative.effects.{id}" locallyApplied="true">{props}</effect>
  </shape>
</scene>"##
        );
        let scene = parse_scene(&xml).expect("parses");
        render_with(&scene, 100.0, Some(gpu()), None).get(100, 100)
    }

    fn prop(name: &str, value: &str) -> String {
        format!(r#"<property name="{name}" type="float" value="{value}"/>"#)
    }

    /// 180 degrees around the chroma plane takes red to its complement. In YUV
    /// that is `(u, v)` negated, which lands on a teal — not the green that
    /// naive hue arithmetic would predict, because the U/V axes are not evenly
    /// spaced in hue.
    #[test]
    fn hue_shift_half_a_turn_complements_red() {
        let out = one_effect("hueshift", &prop("hue", "180.0"), "#FFFF0000");
        assert_eq!(out[0], 0, "red must be gone, got {out:?}");
        assert!(
            (out[1] as i32 - out[2] as i32).abs() <= 2,
            "complement of red has equal green and blue, got {out:?}"
        );
        assert!(out[1] > 120, "and it should be bright, got {out:?}");
    }

    /// A gamma of 2 is a square root: mid grey 128 lifts to about 181.
    #[test]
    fn rgb_gamma_moves_the_midtones() {
        let out = one_effect(
            "rgb-gamma",
            &format!(
                "{}{}{}",
                prop("redGamma", "2.0"),
                prop("greenGamma", "2.0"),
                prop("blueGamma", "2.0")
            ),
            "#FF808080",
        );
        assert!(
            (out[0] as i32 - 181).abs() <= 2,
            "sqrt(128/255)*255 is 181, got {}",
            out[0]
        );
    }

    /// One stop of exposure doubles the linear-ish value.
    #[test]
    fn exposure_doubles_at_one_stop() {
        let out = one_effect("exposure", &prop("exposure", "0.5"), "#FF808080");
        assert!(
            (out[0] as i32 - 181).abs() <= 2,
            "128 * 2^0.5 is 181, got {}",
            out[0]
        );
        let blown = one_effect("exposure", &prop("exposure", "2.0"), "#FF808080");
        assert_eq!(blown[0], 255, "two stops from mid grey clips to white");
    }

    /// Mode 0 replaces the picture with the mask: above the threshold is white,
    /// below it is black.
    #[test]
    fn threshold_splits_at_the_midpoint() {
        let white = one_effect("threshold", &prop("threshold", "0.5"), "#FFC8C8C8");
        let black = one_effect("threshold", &prop("threshold", "0.5"), "#FF646464");
        assert_eq!(&white[0..3], &[255, 255, 255]);
        assert_eq!(&black[0..3], &[0, 0, 0]);
    }

    /// The tests below are the ones that catch a mis-wired uniform: each of
    /// these effects is an identity at its declared defaults, so anything other
    /// than an unchanged pixel means a slot is being filled from the wrong
    /// parameter.
    #[test]
    fn these_effects_are_identity_at_their_defaults() {
        let cases: [(&str, String); 3] = [
            (
                "highlight-shadow",
                format!("{}{}", prop("highlights", "1.0"), prop("shadows", "1.0")),
            ),
            ("colortemperature", prop("strength", "0.0")),
            (
                "vibrance-saturation",
                format!("{}{}", prop("vib", "1.0"), prop("saturation", "0.0")),
            ),
        ];
        for (id, props) in cases {
            let out = one_effect(id, &props, "#FFB46450");
            assert_eq!(
                &out[0..3],
                &[180, 100, 80],
                "{id} should not touch the picture at its defaults, got {out:?}"
            );
        }
    }

    /// Sharpening with zero strength has no side weight to apply, so the centre
    /// weight is 1 and the picture must come back byte-identical. This is also
    /// the test that would catch the neighbour taps being read out of bounds.
    #[test]
    fn sharpen_at_zero_strength_is_a_passthrough() {
        let out = one_effect("sharpen", &prop("strength", "0.0"), "#FFB46450");
        assert_eq!(&out[0..3], &[180, 100, 80]);
    }

    // ------------------------------------------------------ UV-remap effects

    /// Left half red, right half blue: a picture whose seam can be located, so
    /// a remap test can say *where* the seam ended up instead of only that the
    /// bytes changed.
    fn two_tone() -> Frame {
        let mut f = Frame::new(200, 200);
        for y in 0..200 {
            for x in 0..200 {
                f.set(
                    x,
                    y,
                    if x < 100 {
                        [255, 0, 0, 255]
                    } else {
                        [0, 0, 255, 255]
                    },
                );
            }
        }
        f
    }

    fn through(effect: PixelEffect) -> Frame {
        let g = gpu();
        let box_ = LayerBox::default();
        let out = am_render::apply_chain(g, g.upload(&two_tone()), &[effect], box_, None);
        g.read(&out)
    }

    fn near(a: [u8; 4], b: [u8; 4]) -> bool {
        a[0..3]
            .iter()
            .zip(&b[0..3])
            .all(|(x, y)| (*x as i32 - *y as i32).abs() <= 2)
    }

    /// One segment means the whole circle is a single mirror image of itself,
    /// so folding the angle and unfolding it must give the picture back. This is
    /// the check that the angle fold is a bijection and not a half-turn.
    #[test]
    fn kaleidoscope_with_one_segment_replays_the_picture() {
        let out = through(PixelEffect::Kaleidoscope {
            segments: 1.0,
            center: [0.0, 0.0],
            offset_angle: 0.0,
            mirror: false,
        });
        let src = two_tone();
        for (x, y) in [(50, 100), (150, 100), (30, 40), (170, 160)] {
            assert!(
                near(out.get(x, y), src.get(x, y)),
                "at ({x},{y}) expected {:?}, got {:?}",
                src.get(x, y),
                out.get(x, y)
            );
        }
    }

    /// Scrolling by half the layer with wrap-around moves the seam to the other
    /// side, which a passthrough or a clamped shift cannot fake.
    #[test]
    fn offset_wraps_the_picture_around() {
        let out = through(PixelEffect::Offset {
            offset: [500.0, 0.0],
            feather: 0.0,
            mask: false,
        });
        assert_eq!(
            &out.get(50, 100)[0..3],
            &[0, 0, 255],
            "left half is now blue"
        );
        assert_eq!(
            &out.get(150, 100)[0..3],
            &[255, 0, 0],
            "right half is now red"
        );
    }

    /// A zero offset has nothing to blend over, so the picture comes back
    /// untouched. Catches the mask and feather terms stealing coverage.
    #[test]
    fn offset_by_nothing_is_a_passthrough() {
        let out = through(PixelEffect::Offset {
            offset: [0.0, 0.0],
            feather: 0.0,
            mask: false,
        });
        let src = two_tone();
        for (x, y) in [(50, 100), (150, 100), (10, 190)] {
            assert!(near(out.get(x, y), src.get(x, y)), "at ({x},{y})");
        }
    }

    // ---------------------------------------------------------------- backdrop

    /// Two layers: a full-frame backdrop, and a left-half layer carrying a
    /// `blend-*` effect. The left half's colour is what the blend produced.
    fn blend_scene(mode: &str, backdrop: &str, top: &str) -> String {
        format!(
            r##"<scene title="blend" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="bg" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100.000000,100.000000"/></transform>
    <fillColor value="{backdrop}"/>
    <path d="M -100.0 -100.0L 100.0 -100.0L 100.0 100.0L -100.0 100.0L -100.0 -100.0Z"/>
  </shape>
  <shape id="2" label="top" startTime="0" endTime="1000" fillType="color">
    <transform><location value="50.000000,100.000000"/></transform>
    <fillColor value="{top}"/>
    <path d="M -50.0 -100.0L 50.0 -100.0L 50.0 100.0L -50.0 100.0L -50.0 -100.0Z"/>
    <effect id="com.alightcreative.effects.blend-{mode}" locallyApplied="true"/>
  </shape>
</scene>"##
        )
    }

    /// `blend-darken` with a lighter layer over a darker backdrop must show the
    /// *backdrop's* value, which it can only do by reading the composite.
    ///
    /// The assertion is chosen to fail in the interesting way: with no backdrop
    /// bound, `bot` would be zero and `min(top, 0)` would be black. Seeing 100
    /// is proof the canvas arrived; seeing 0 would mean the binding is a stub.
    #[test]
    fn blend_darken_shows_the_backdrop_it_read() {
        let scene = parse_scene(&blend_scene("darken", "#FF646464", "#FFC8C8C8")).expect("parses");
        let frame = render_with(&scene, 100.0, Some(gpu()), None);

        let inside = frame.get(40, 100);
        let backdrop = frame.get(160, 100);
        assert_eq!(&backdrop[0..3], &[100, 100, 100], "backdrop is grey 100");
        assert!(
            (inside[0] as i32 - 100).abs() <= 2,
            "darken(200, 100) is 100, got {} — 0 would mean no backdrop was bound",
            inside[0]
        );

        // The same scene without the effect keeps the layer's own colour, so the
        // test is measuring the blend and not just the fill.
        let plain = parse_scene(&blend_scene("darken", "#FF646464", "#FFC8C8C8").replace(
            r##"<effect id="com.alightcreative.effects.blend-darken" locallyApplied="true"/>"##,
            "",
        ))
        .expect("parses");
        let plain = render_with(&plain, 100.0, Some(gpu()), None);
        assert_eq!(&plain.get(40, 100)[0..3], &[200, 200, 200]);
    }

    /// Changing only the backdrop must change the result, which rules out a
    /// constant that merely happens to equal the expected number.
    #[test]
    fn blend_tracks_the_backdrop_not_a_constant() {
        let dark = parse_scene(&blend_scene("lighten", "#FF646464", "#FFC8C8C8")).expect("parses");
        let bright =
            parse_scene(&blend_scene("lighten", "#FFE6E6E6", "#FFC8C8C8")).expect("parses");

        let dark = render_with(&dark, 100.0, Some(gpu()), None).get(40, 100);
        let bright = render_with(&bright, 100.0, Some(gpu()), None).get(40, 100);

        assert!((dark[0] as i32 - 200).abs() <= 2, "lighten(200, 100) = 200");
        assert!(
            (bright[0] as i32 - 230).abs() <= 2,
            "lighten(200, 230) = 230, got {}",
            bright[0]
        );
    }

    /// A layer that is hidden, or whose window has not opened yet, must not
    /// touch the composite. The sample preset puts fifteen `exposure` effects on
    /// layers that are still off screen; running them washed the frame out to
    /// white, which is how this was found.
    #[test]
    fn a_stack_effect_runs_only_while_its_layer_is_on_screen() {
        let scene = |extra: &str| {
            format!(
                r##"<scene title="off" width="100" height="100" totalTime="1000" fps="30">
  <shape id="1" label="bg" startTime="0" endTime="1000" fillType="color">
    <transform><location value="50,50"/></transform>
    <fillColor value="#FF404040"/>
    <path d="M -50 -50L 50 -50L 50 50L -50 50L -50 -50Z"/>
  </shape>
  <shape id="2" label="ghost" startTime="0" endTime="1000" fillType="color"{extra}>
    <transform><location value="50,50"/></transform>
    <fillColor value="#FF000000"/>
    <path d="M -50 -50L 50 -50L 50 50L -50 50L -50 -50Z"/>
    <effect id="com.alightcreative.effects.lift" locallyApplied="false"/>
    <effect id="com.alightcreative.effects.exposure" locallyApplied="false">
      <property name="exposure" type="float" value="3.0"/>
    </effect>
  </shape>
</scene>"##
            )
        };

        let hidden = render_with(
            &parse_scene(&scene(r#" hidden="true""#)).expect("parses"),
            100.0,
            Some(gpu()),
            None,
        )
        .get(50, 50);
        assert!(
            (hidden[0] as i32 - 64).abs() <= 2,
            "a hidden layer's exposure must not brighten the backdrop, got {}",
            hidden[0]
        );

        // The same layer, visible, is what proves the effect is otherwise live:
        // `lift` copies the backdrop into it, the way adjustment layers do.
        let shown = render_with(
            &parse_scene(&scene("")).expect("parses"),
            100.0,
            Some(gpu()),
            None,
        )
        .get(80, 80);
        assert!(
            shown[0] > 200,
            "a visible adjustment layer should brighten what it lifted, got {}",
            shown[0]
        );
    }

    /// `locallyApplied="false"` means the effect belongs to the composite, not
    /// to its own layer. The effect sits on a small red square in the corner but
    /// must reach the backdrop in the middle of the canvas.
    #[test]
    fn a_stack_effect_reaches_past_its_own_layer() {
        const STACK: &str = r##"<scene title="stack" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="bg" startTime="0" endTime="1000" fillType="color">
    <transform><location value="100.000000,100.000000"/></transform>
    <fillColor value="#FF808080"/>
    <path d="M -100.0 -100.0L 100.0 -100.0L 100.0 100.0L -100.0 100.0L -100.0 -100.0Z"/>
  </shape>
  <shape id="2" label="corner" startTime="0" endTime="1000" fillType="color">
    <transform><location value="20.000000,20.000000"/></transform>
    <fillColor value="#FFFF0000"/>
    <path d="M -10.0 -10.0L 10.0 -10.0L 10.0 10.0L -10.0 10.0L -10.0 -10.0Z"/>
    <effect id="com.alightcreative.effects.invert" locallyApplied="false">
      <property name="invertRed" type="float" value="1.0"/>
      <property name="invertGreen" type="float" value="1.0"/>
      <property name="invertBlue" type="float" value="1.0"/>
    </effect>
  </shape>
</scene>"##;

        let frame = render_with(
            &parse_scene(STACK).expect("parses"),
            100.0,
            Some(gpu()),
            None,
        );
        let middle = frame.get(100, 100);
        assert!(
            (middle[0] as i32 - 127).abs() <= 2,
            "the backdrop's 128 should read 127 once the stack is inverted, got {}",
            middle[0]
        );

        // Without the effect the middle is untouched, proving the 127 came from
        // the stack pass and not from the backdrop layer being drawn inverted.
        let plain =
            parse_scene(&STACK.replace("locallyApplied=\"false\"", "locallyApplied=\"true\""))
                .expect("parses");
        let plain = render_with(&plain, 100.0, Some(gpu()), None);
        assert_eq!(plain.get(100, 100)[0], 128);
    }

    #[test]
    fn transform_effects_change_the_frame_over_time() {
        let scene = parse_scene(SHAKY).expect("parses");
        let a = render_with(&scene, 100.0, None, None);
        let b = render_with(&scene, 450.0, None, None);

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
        let a = render_with(&scene, 100.0, None, None);
        let b = render_with(&scene, 450.0, None, None);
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

        let frame = render_with(&scene, 100.0, Some(gpu()), None);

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

        let frame = render_with(&scene, 100.0, Some(gpu()), None);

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

    /// A blended layer mixes with the backdrop instead of covering it. Multiply
    /// of red over mid-grey keeps the grey in the red channel and kills the
    /// others, which no amount of alpha can produce.
    #[test]
    fn a_multiply_layer_mixes_with_what_is_beneath_it() {
        let scene = parse_scene(
            r##"<scene title="blend" width="100" height="100" bgcolor="#ff808080" totalTime="1000" fps="30">
  <shape id="1" label="red" startTime="0" endTime="1000" fillType="color" blending="multiply" s=".rect">
    <transform><location value="50.0,50.0" /></transform>
    <fillColor value="#ffff0000" />
    <property name="size" type="vec2" value="50.0,50.0" />
  </shape>
</scene>"##,
        )
        .expect("parses");

        let frame = render_with(&scene, 100.0, None, None);
        let px = frame.get(50, 50);
        assert_eq!(px[3], 255, "still opaque: {px:?}");
        assert_eq!(px[0], 128, "red channel keeps the grey: {px:?}");
        assert!(
            px[1] < 6 && px[2] < 6,
            "the other channels go to zero: {px:?}"
        );
    }

    /// `blending="exclude"` punches a hole: the layer takes the canvas away
    /// instead of painting on it, and what shows through is the background.
    /// Confirmed against the app's own preview — this is how the editor's mask
    /// is drawn, and it is not the Exclusion blend of the same name.
    #[test]
    fn an_exclude_layer_cuts_a_hole_through_the_backdrop() {
        let scene = parse_scene(
            r##"<scene title="mask" width="100" height="100" bgcolor="#ffd8d8d8" totalTime="1000" fps="30">
  <shape id="1" label="plate" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="50.0,50.0" /></transform>
    <fillColor value="#ffbf6cd2" />
    <property name="size" type="vec2" value="50.0,50.0" />
  </shape>
  <shape id="2" label="mask" startTime="0" endTime="1000" fillType="color" blending="exclude" s=".rect">
    <transform><location value="50.0,50.0" /></transform>
    <fillColor value="#ff91d45b" />
    <property name="size" type="vec2" value="10.0,10.0" />
  </shape>
</scene>"##,
        )
        .expect("parses");

        let frame = render_with(&scene, 100.0, None, None);
        let hole = frame.get(50, 50);
        assert_eq!(
            &hole[0..3],
            &[216, 216, 216],
            "the hole shows the background"
        );
        let plate = frame.get(10, 10);
        assert_eq!(
            &plate[0..3],
            &[191, 108, 210],
            "the plate survives beside it"
        );
    }

    /// `repeat` draws the layer more than once. Each copy is a real draw with
    /// its own transform, which is why the effect cannot be a shader pass.
    #[test]
    fn repeat_draws_one_copy_per_count() {
        let xml = |effect: &str| {
            format!(
                r##"<scene title="r" width="400" height="200" bgcolor="#ff000000" totalTime="1000" fps="30">
  <shape id="1" label="bar" startTime="0" endTime="1000" fillType="color" s=".rect">
    <transform><location value="100.0,100.0,0.0" /></transform>
    <fillColor value="#ffffffff" />
    <property name="size" type="vec2" value="40.0,40.0" />
    {effect}
  </shape>
</scene>"##
            )
        };
        // `size` is half extents, so one bar covers 60..140 and a copy every 130
        // lands clear of the one before it: three separate spans across the row.
        let runs = |effect: &str| {
            let scene = parse_scene(&xml(effect)).expect("parses");
            let frame = render_with(&scene, 100.0, None, None);
            let mut runs = 0;
            let mut inside = false;
            for x in 0..400 {
                // A white bar on a black background: the canvas itself is
                // opaque, so brightness is what says whether the layer is here.
                let lit = frame.get(x, 100)[0] > 128;
                if lit && !inside {
                    runs += 1;
                }
                inside = lit;
            }
            runs
        };

        assert_eq!(runs(""), 1, "one layer, one bar");
        assert_eq!(runs(""), 1, "one layer, one bar");
        {
            let sc = parse_scene(&xml("")).expect("parses");
            let f = render_with(&sc, 100.0, None, None);
            let cols: Vec<u32> = (0..400).filter(|&x| f.get(x, 100)[3] > 128).collect();
            eprintln!("plain cols {cols:?}");
            eprintln!(
                "poly {:?}",
                layer_polygon(
                    &sc.layers[0],
                    &Ctx {
                        canvas_w: 400,
                        canvas_h: 200,
                        scale: 1.0,
                        bg: [0.0; 4],
                        scene_center: [200.0, 100.0],
                        fps: 30.0
                    }
                )
            );
        }
        assert_eq!(
            runs(
                r##"<effect id="com.alightcreative.effects.repeat.line">
      <property name="count" type="spinner" value="3"/>
      <property name="position" type="point" value="130.0,0.0"/>
      <property name="alpha" type="spinner" value="1.0"/>
    </effect>"##
            ),
            3,
            "three copies along the line"
        );
    }

    /// The copies are placed by the effect's own geometry: a line walks, a
    /// radial sits on a circle, a scatter spreads over a disc without moving
    /// between frames.
    #[test]
    fn repeat_places_copies_by_its_own_variant() {
        let xf = am_core::TransformSample::default();
        let base = Repeat {
            count: 4,
            step: [10.0, 0.0],
            shrink: 1.0,
            fade: 1.0,
            lag_ms: 0.0,
            radial: None,
            scatter: None,
        };
        assert_eq!(base.copy(&xf, 2).location, [20.0, 0.0], "a line walks");

        let radial = Repeat {
            radial: Some([100.0, 0.0, 360.0]),
            ..base
        };
        // Four copies over a full turn: the second one is a quarter of the way
        // round, which the transform measures clockwise from the top.
        let right = radial.copy(&xf, 1).location;
        assert!(
            (right[0] - 100.0).abs() < 1.0 && right[1].abs() < 1.0,
            "sits on the circle, got {right:?}"
        );

        let scatter = Repeat {
            scatter: Some([100.0, 7.0]),
            ..base
        };
        let a = scatter.copy(&xf, 2).location;
        let b = scatter.copy(&xf, 2).location;
        assert_eq!(a, b, "the same copy stays put");
        assert!(
            a[0].hypot(a[1]) <= 100.0 * 1.5,
            "and lands near the disc, got {a:?}"
        );

        let faded = Repeat {
            fade: 0.5,
            shrink: 0.5,
            ..base
        };
        let copy = faded.copy(&xf, 2);
        assert!(
            (copy.opacity - 0.25).abs() < 1.0e-6,
            "alpha falls off per copy"
        );
        assert!(
            (copy.scale[0] - 0.25).abs() < 1.0e-6,
            "and so does the scale"
        );
    }

    /// A precomposition must draw its contents. The mask project is exactly
    /// this shape: a plateau inside an `<embedScene>` with a hole cut in it.
    #[test]
    fn a_nested_scene_draws_what_is_inside_it() {
        let scene = parse_scene(
            r##"<scene title="nested" width="1080" height="1080" bgcolor="#ffd8d8d8" totalTime="2032" fps="30">
  <embedScene id="9" label="kelompok" startTime="0" endTime="2032" fillType="intrinsic">
    <transform><location value="540.0,540.0,0.0" /></transform>
    <fillColor value="#ff000000" />
    <scene title="" width="1080" height="1080" bgcolor="#00000000" totalTime="2032" fps="30">
      <shape id="1" label="plate" startTime="0" endTime="2032" fillType="color" s=".rect">
        <transform><location value="540.0,540.0,0.0" /><scale value="5.4,5.4" /></transform>
        <fillColor value="#ffbf6cd2" />
        <property name="size" type="vec2" value="100.0,100.0" />
      </shape>
    </scene>
  </embedScene>
</scene>"##,
        )
        .expect("parses");

        let frame = render_with(&scene, 400.0, None, None);
        let middle = frame.get(540, 540);
        assert!(
            middle[0] > 120 && middle[2] > 150 && middle[1] < 150,
            "the plate should be purple here, got {middle:?}"
        );

        // And at a preview scale, where a picture measured in pixels and a layer
        // measured in scene units stop being the same number.
        let small = render_sized(&scene, 400.0, None, None, 540, 540);
        let middle = small.get(270, 270);
        assert!(
            middle[0] > 120 && middle[2] > 150 && middle[1] < 150,
            "the plate should still cover the frame at 540 px, got {middle:?}"
        );
    }

    /// A layer added from the Add menu shows up where it was put, and one put
    /// under a null object, then moved with it, follows it.
    #[test]
    fn added_shapes_are_drawn_and_a_child_follows_its_null() {
        let xml = r##"<scene width="200" height="200" totalTime="1000" fps="30" bgcolor="#FF000000"></scene>"##;
        let mut xml = xml.to_string();
        let mut ids = Vec::new();
        for kind in am_import::edit::NewLayer::ALL {
            let (next, id) = am_import::edit::add_layer(&xml, kind, (0, 1000)).unwrap();
            xml = next;
            ids.push((kind, id));
        }
        let scene = am_import::parse_scene(&xml).unwrap();
        // Everything but the null is blue where the middle is, drawn one on top
        // of another, so what is checked is the top one and that it is not black.
        let frame = render_sized(&scene, 100.0, None, None, 200, 200);
        let middle = frame.get(100, 100);
        assert!(middle[2] > 150, "the middle should be blue: {middle:?}");
        // One shape alone, under a null that has been moved 60 across.
        let (alone, shape) = am_import::edit::add_layer(
            r##"<scene width="200" height="200" totalTime="1000" fps="30" bgcolor="#FF000000"></scene>"##,
            am_import::edit::NewLayer::Ellipse,
            (0, 1000),
        )
        .unwrap();
        let (alone, null) = am_import::edit::add_layer(&alone, am_import::edit::NewLayer::Null, (0, 1000)).unwrap();
        let under = am_import::edit::set_parent(&alone, shape, Some(null)).unwrap();
        let moved = am_import::edit::offset_layers(&under, &[(null, [60.0, 0.0])]).unwrap();
        let before = render_sized(&am_import::parse_scene(&under).unwrap(), 100.0, None, None, 200, 200);
        let after = render_sized(&am_import::parse_scene(&moved).unwrap(), 100.0, None, None, 200, 200);
        assert!(before.get(100, 100)[2] > 150, "it stays put when it goes under the null");
        assert!(after.get(100, 100)[2] < 50, "it left the middle");
        assert!(after.get(160, 100)[2] > 150, "it went 60 along with the null");
    }

    /// Putting layers in a group changes nothing on screen, and taking a moved,
    /// turned group apart leaves each layer where the group had it.
    #[test]
    fn grouping_and_ungrouping_keep_layers_where_they_are() {
        use am_import::edit;
        let base = r##"<scene width="200" height="200" totalTime="1000" fps="30" bgcolor="#FF000000"></scene>"##;
        let (xml, a) = edit::add_layer(base, edit::NewLayer::Triangle, (0, 1000)).unwrap();
        let xml = edit::offset_layers(&xml, &[(a, [-50.0, 20.0])]).unwrap();
        let (xml, b) = edit::add_layer(&xml, edit::NewLayer::Hexagon, (0, 1000)).unwrap();
        let xml = edit::offset_layers(&xml, &[(b, [40.0, -30.0])]).unwrap();
        let draw = |xml: &str| render_sized(&am_import::parse_scene(xml).unwrap(), 100.0, None, None, 200, 200);
        let before = draw(&xml);
        let (grouped, group) = edit::group_layers(&xml, &[a, b]).unwrap();
        let after = draw(&grouped);
        assert_eq!(before.data, after.data, "grouping moved something");
        // Now move and turn the group, then take it apart: the picture is the same.
        let moved = edit::offset_layers(&grouped, &[(group, [30.0, 10.0])]).unwrap();
        let moved = edit::turn_layers(&moved, &[group], 25.0).unwrap();
        let moved = edit::scale_layers(&moved, &[group], 0.8).unwrap();
        let with_group = draw(&moved);
        let (apart, _) = edit::ungroup_layer(&moved, group).unwrap();
        let without = draw(&apart);
        let differing = with_group
            .data
            .iter()
            .zip(&without.data)
            .filter(|(x, y)| x.abs_diff(**y) > 8)
            .count();
        let bbox = |f: &Frame| {
            let (mut x0, mut y0, mut x1, mut y1) = (999, 999, 0, 0);
            for y in 0..200u32 {
                for x in 0..200u32 {
                    if f.get(x, y)[2] > 100 {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x);
                        y1 = y1.max(y);
                    }
                }
            }
            (x0, y0, x1, y1)
        };
        assert!(differing < 40, "{differing} bytes differ after taking the group apart: {:?} vs {:?}\n{apart}", bbox(&with_group), bbox(&without));
    }

    /// A text layer turned into shapes puts its letters where the words were,
    /// with the same ink, and holes stay open (the `o` of "Hello").
    #[test]
    fn text_as_shapes_looks_like_the_text() {
        let scene = text_scene("Arial", "#FFFFFFFF", "");
        let xml = r##"<scene title="t" width="400" height="200" totalTime="1000" fps="30">
  <text id="1" label="cap" startTime="0" endTime="1000" fillType="color"
        size="40.000000" font="Arial" wrapWidth="0" align="center">
    <transform><location value="200.000000,100.000000"/></transform>
    <fillColor value="#FFFFFFFF"/>
    <content>Hello</content>
  </text>
</scene>"##;
        let layer = scene.layers[0].clone();
        let pieces = text_outlines(&layer, 500.0).expect("letters");
        assert!(pieces.len() >= 5, "{} pieces", pieces.len());
        let (shapes, n) = am_import::edit::text_to_shapes(xml, 1, &pieces).unwrap();
        assert_eq!(n, pieces.len());
        let converted = am_import::parse_scene(&shapes).unwrap();
        assert!(matches!(converted.layers[0].kind, LayerKind::Group));
        assert_eq!(converted.layers[0].children.len(), n);
        let a = render_with(&scene, 500.0, None, None);
        let b = render_with(&converted, 500.0, None, None);
        let lit = |f: &Frame| -> Vec<bool> { f.data.as_chunks::<4>().0.iter().map(|p| p[0] > 128).collect() };
        let (la, lb) = (lit(&a), lit(&b));
        let both = la.iter().zip(&lb).filter(|(x, y)| **x && **y).count();
        let either = la.iter().zip(&lb).filter(|(x, y)| **x || **y).count();
        assert!(either > 200, "no ink at all");
        let overlap = both as f32 / either as f32;
        assert!(overlap > 0.85, "the shapes cover {:.0}% of what the text did", overlap * 100.0);
    }

    /// A single `<media>` layer must show its picture, not a tint. The test
    /// picture is four differently-coloured quadrants, so the rendered frame
    /// says both *that* the texture was used and which way up it went.
    #[test]
    fn a_media_layer_draws_its_picture() {
        use am_media::MediaStore;

        // 2x2: red, green / blue, white.
        let mut rgba = Vec::new();
        for px in [
            [255u8, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 255, 255],
        ] {
            rgba.extend_from_slice(&px);
        }
        let buffer = image::RgbaImage::from_raw(2, 2, rgba).expect("buffer");
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode png");

        let mut store = MediaStore::new();
        store.insert("AABBCCDDEEFF0011", Some("image/png"), png);

        let scene = parse_scene(
            r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="media" width="200" height="200" totalTime="1000" fps="30">
  <media uri="am-internal:///AABBCCDDEEFF0011.png" type="image/png"
         sig="AABBCCDDEEFF0011"/>
  <shape id="1" label="pic" startTime="0" endTime="1000" fillType="media"
         fillImage="am-internal:///AABBCCDDEEFF0011.png">
    <transform><location value="100.000000,100.000000"/></transform>
    <path d="M -100.0 -100.0L 100.0 -100.0L 100.0 100.0L -100.0 100.0L -100.0 -100.0Z"/>
  </shape>
</scene>"##,
        )
        .expect("parses");

        let frame = render_with(&scene, 100.0, None, Some(&store));

        // Sampled a quarter of the way into each quadrant, away from the seam
        // between them, because bilinear filtering blurs across it by design.
        assert_eq!(frame.get(25, 25)[0..3], [255, 0, 0], "top left is red");
        assert_eq!(frame.get(175, 25)[0..3], [0, 255, 0], "top right is green");
        assert_eq!(frame.get(25, 175)[0..3], [0, 0, 255], "bottom left is blue");
        assert_eq!(
            frame.get(175, 175)[0..3],
            [255, 255, 255],
            "bottom right is white"
        );
    }

    /// `mediaFillMode="fill"` crops instead of stretching, so a photo whose
    /// shape is not the layer's does not arrive squashed. The picture here is
    /// twice as wide as tall; in a square box, cover shows only its middle half.
    #[test]
    fn fill_mode_crops_the_picture_instead_of_stretching_it() {
        use am_media::MediaStore;

        // 4x2, one column per colour: red, green, blue, white.
        let columns = [
            [255u8, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 255, 255],
        ];
        let mut rgba = Vec::new();
        for _row in 0..2 {
            for px in columns {
                rgba.extend_from_slice(&px);
            }
        }
        let buffer = image::RgbaImage::from_raw(4, 2, rgba).expect("buffer");
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode png");

        let mut store = MediaStore::new();
        store.insert("0123456789ABCDEF", Some("image/png"), png);
        let stat = |mode: &str| {
            let xml = format!(
                r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="cover" width="200" height="200" totalTime="1000" fps="30">
  <media uri="am-internal:///0123456789ABCDEF.png" type="image/png"
         sig="0123456789ABCDEF"/>
  <shape id="1" label="pic" startTime="0" endTime="1000" fillType="media"
         fillImage="am-internal:///0123456789ABCDEF.png" mediaFillMode="{mode}">
    <transform><location value="100.000000,100.000000"/></transform>
    <path d="M -100.0 -100.0L 100.0 -100.0L 100.0 100.0L -100.0 100.0L -100.0 -100.0Z"/>
  </shape>
</scene>"##
            );
            let scene = parse_scene(&xml).expect("parses");
            render_with(&scene, 100.0, None, Some(&store)).get(150, 100)[0..3].to_vec()
        };

        // Three quarters across: stretch has reached the blue/white seam and
        // blurred between them, cover is squarely inside the blue column.
        assert!(
            stat("stretch")[0] > 60,
            "stretch drags the neighbour in: {:?}",
            stat("stretch")
        );
        let fill = stat("fill");
        assert!(
            fill[2] == 255 && fill[0] < 10,
            "cover sits inside the blue column, got {fill:?}"
        );
    }

    /// Without the bytes, the layer falls back to its placeholder tint rather
    /// than vanishing — a missing asset should not look like a missing layer.
    #[test]
    fn a_media_layer_without_bytes_still_shows_something() {
        let scene = parse_scene(
            r##"<?xml version='1.0' encoding='UTF-8' ?>
<scene title="media" width="200" height="200" totalTime="1000" fps="30">
  <shape id="1" label="pic" startTime="0" endTime="1000" fillType="media"
         fillImage="am-internal:///NOTINTHEPACKAGE.png">
    <transform><location value="100.000000,100.000000"/></transform>
    <path d="M -40.0 -40.0L 40.0 -40.0L 40.0 40.0L -40.0 40.0L -40.0 -40.0Z"/>
  </shape>
</scene>"##,
        )
        .expect("parses");

        let store = am_media::MediaStore::new();
        let frame = render_with(&scene, 100.0, None, Some(&store));
        let centre = frame.get(100, 100);
        assert_ne!(
            centre[0..3],
            [0, 0, 0],
            "placeholder tint expected, got {centre:?}"
        );
    }

    /// The inverse of a transform has to undo it, or textured layers land in the
    /// wrong place the moment they are rotated.
    #[test]
    fn matrix_inverse_round_trips() {
        let m = Mat::translate([37.0, -12.0])
            .mul(Mat::rotate(31.0))
            .mul(Mat::scale([1.7, 0.6]));
        let inverse = m.inverse();
        for p in [[0.0, 0.0], [10.0, -4.0], [-100.0, 55.0]] {
            let there = m.apply(p);
            let back = inverse.apply(there);
            assert!(
                (back[0] - p[0]).abs() < 1e-3 && (back[1] - p[1]).abs() < 1e-3,
                "round trip failed for {p:?}: got {back:?}"
            );
        }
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

        let frame = render_with(&scene, 100.0, Some(gpu()), None);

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

/// Which distance field a `Shape3D` effect asks for. The number is the shader's
/// own switch: `shape3d` is one pass with sixteen solids behind one index.
pub fn shape_index(id: &str) -> f32 {
    match id.rsplit('.').next().unwrap_or("") {
        "ellipsoid" | "360-reorient-sphere" => 1.0,
        "cylinder" => 2.0,
        "torus" => 3.0,
        "pyramid" => 4.0,
        "octahedron" => 5.0,
        "hexprism" => 6.0,
        "triprism" | "triprism2" => 7.0,
        "starpoly" => 8.0,
        "ring" => 9.0,
        "heart" | "heart2" => 10.0,
        "plus" => 11.0,
        "hollowbox" => 12.0,
        "extrude" => 13.0,
        "starprism" => 14.0,
        _ => 0.0,
    }
}
