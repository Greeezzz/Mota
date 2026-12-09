//! `am-studio` — a GPUI player for Alight Motion presets.
//!
//! The window paints the scene's layers as filled polygons, transformed by their
//! own keyframes at the current playhead. Effects are counted and listed but not
//! yet rendered: the parameter catalogue exists, the WGSL passes do not.
//!
//! Keys: Space play/pause · ←/→ one frame · Home/End · R restart.

mod path;

use std::path::PathBuf;
use std::time::Instant;

use am_core::scene::{Fill, Layer, LayerKind, Scene};
use am_core::{Color, TransformSample};
use am_import::{open_package, parse_scene};
use gpui::{
    canvas, div, point, prelude::*, px, rgb, size, App, Application, Bounds, Context, KeyDownEvent,
    PathBuilder, Render, Window, WindowBounds, WindowOptions,
};

struct Loaded {
    scene: Scene,
    source: PathBuf,
    missing_media: usize,
}

struct Player {
    loaded: Option<Loaded>,
    /// Playhead in milliseconds from the scene start.
    playhead_ms: f64,
    playing: bool,
    last_tick: Option<Instant>,
    error: Option<String>,
}

impl Player {
    fn new(source: Option<PathBuf>) -> Self {
        let mut player = Self {
            loaded: None,
            playhead_ms: 0.0,
            playing: true,
            last_tick: None,
            error: None,
        };
        if let Some(p) = source {
            player.load(&p);
        }
        player
    }

    fn load(&mut self, path: &std::path::Path) {
        let is_xml = path.extension().and_then(|e| e.to_str()) == Some("xml");
        let result = if is_xml {
            std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|xml| parse_scene(&xml).map_err(|e| e.to_string()))
                .map(|scene| Loaded {
                    scene,
                    source: path.to_path_buf(),
                    missing_media: 0,
                })
        } else {
            open_package(&path.to_string_lossy())
                .map(|pkg| Loaded {
                    scene: pkg.scene,
                    source: path.to_path_buf(),
                    missing_media: pkg.missing.len(),
                })
                .map_err(|e| e.to_string())
        };

        match result {
            Ok(loaded) => {
                println!(
                    "loaded {}: {} layers, {:.2}s, {} fps, {} effect kinds",
                    path.display(),
                    loaded.scene.all_layers().len(),
                    loaded.scene.duration_secs(),
                    loaded.scene.fps,
                    loaded.scene.effect_usage().len()
                );
                self.loaded = Some(loaded);
                self.playhead_ms = 0.0;
                self.error = None;
            }
            Err(e) => {
                println!("failed to load {}: {e}", path.display());
                self.error = Some(e);
            }
        }
    }

    fn duration_ms(&self) -> f64 {
        self.loaded
            .as_ref()
            .map(|l| l.scene.total_time_ms as f64)
            .unwrap_or(0.0)
    }

    fn frame_step_ms(&self) -> f64 {
        self.loaded
            .as_ref()
            .map(|l| 1000.0 / l.scene.fps.max(1.0) as f64)
            .unwrap_or(33.3)
    }

    /// Advances the playhead by wall-clock time and wraps at the end.
    fn tick(&mut self) {
        let now = Instant::now();
        let prev = self.last_tick.replace(now);
        if !self.playing {
            return;
        }
        let Some(prev) = prev else { return };
        let total = self.duration_ms();
        if total <= 0.0 {
            return;
        }
        self.playhead_ms += now.duration_since(prev).as_secs_f64() * 1000.0;
        while self.playhead_ms > total {
            self.playhead_ms -= total;
        }
    }

    fn step_frames(&mut self, frames: f64) {
        let total = self.duration_ms();
        if total <= 0.0 {
            return;
        }
        self.playhead_ms = (self.playhead_ms + frames * self.frame_step_ms()).clamp(0.0, total);
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick();
        if self.playing && self.loaded.is_some() {
            window.request_animation_frame();
        }

        let header = self.header_text();
        let status = self.status_text();
        let scene = self.loaded.as_ref().map(|l| l.scene.clone());
        let playhead = self.playhead_ms;

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1b1b1f))
            .text_color(rgb(0xe6e0da))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px_4()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(rgb(0x33333a))
                    .child(div().text_lg().child(header))
                    .child(div().text_xs().text_color(rgb(0x8a8a96)).child(status)),
            )
            .child(
                div().flex_1().min_h_0().child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            if let Some(scene) = scene.as_ref() {
                                paint_scene(scene, playhead, bounds, window);
                            }
                        },
                    )
                    .size_full(),
                ),
            )
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _window, cx| {
                match ev.keystroke.key.as_str() {
                    "space" => this.playing = !this.playing,
                    "left" => {
                        this.playing = false;
                        this.step_frames(-1.0);
                    }
                    "right" => {
                        this.playing = false;
                        this.step_frames(1.0);
                    }
                    "home" => {
                        this.playing = false;
                        this.playhead_ms = 0.0;
                    }
                    "end" => {
                        this.playing = false;
                        this.playhead_ms = this.duration_ms();
                    }
                    "r" => {
                        this.playhead_ms = 0.0;
                        this.playing = true;
                    }
                    _ => {}
                }
                cx.notify();
            }))
    }
}

impl Player {
    fn header_text(&self) -> String {
        match &self.loaded {
            Some(l) => format!(
                "{}  ·  {:.2}s  ·  {} layers",
                l.source
                    .file_name()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_default(),
                l.scene.duration_secs(),
                l.scene.all_layers().len()
            ),
            None => "am-studio — pass a preset .xml or project .alight on the command line".into(),
        }
    }

    fn status_text(&self) -> String {
        if let Some(e) = &self.error {
            return format!("error: {e}");
        }
        let Some(l) = &self.loaded else {
            return "no scene loaded".to_string();
        };
        let visible = l.scene.layers_at(self.playhead_ms).len();
        format!(
            "{:.0} / {:.0} ms  ·  {:.0} fps  ·  {}/{} layers visible  ·  {} effect kinds{}",
            self.playhead_ms,
            l.scene.total_time_ms as f64,
            l.scene.fps,
            visible,
            l.scene.all_layers().len(),
            l.scene.effect_usage().len(),
            if l.missing_media > 0 {
                format!("  ·  {} media missing", l.missing_media)
            } else {
                String::new()
            }
        )
    }
}

fn paint_scene(scene: &Scene, playhead_ms: f64, bounds: Bounds<gpui::Pixels>, window: &mut Window) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 1.0 || h <= 1.0 {
        return;
    }

    let scene_w = scene.width.max(1.0);
    let scene_h = scene.height.max(1.0);
    let fit = (w / scene_w).min(h / scene_h);
    let offset_x = (w - scene_w * fit) / 2.0;
    let offset_y = (h - scene_h * fit) / 2.0;

    // Scene backdrop.
    window.paint_quad(gpui::quad(
        Bounds {
            origin: point(
                bounds.origin.x + px(offset_x),
                bounds.origin.y + px(offset_y),
            ),
            size: size(px(scene_w * fit), px(scene_h * fit)),
        },
        px(0.),
        to_rgba(scene.bg_color, 1.0),
        px(0.),
        gpui::transparent_black(),
        Default::default(),
    ));

    let center = [scene_w / 2.0, scene_h / 2.0];

    for layer in scene.all_layers() {
        let Some(t) = layer.local_time(playhead_ms) else {
            continue;
        };
        if layer.hidden {
            continue;
        }
        let Some(poly) = layer_polygon(layer, scene) else {
            continue;
        };
        let Some(fill) = fill_color(layer, t) else {
            continue;
        };

        let xf = layer.transform.sample(t);
        let alpha = (fill.a * xf.opacity).clamp(0.0, 1.0);
        if alpha <= 0.002 {
            continue;
        }

        let mut builder = PathBuilder::fill();
        let mut first = true;
        for p in &poly {
            let [sx, sy] = apply_transform(*p, &xf, center);
            let x = bounds.origin.x + px(offset_x + sx * fit);
            let y = bounds.origin.y + px(offset_y + sy * fit);
            if first {
                builder.move_to(point(x, y));
                first = false;
            } else {
                builder.line_to(point(x, y));
            }
        }
        builder.close();
        if let Ok(p) = builder.build() {
            window.paint_path(p, to_rgba(fill, alpha));
        }
    }
}

/// A layer's geometry as a polygon in layer-local coordinates.
///
/// Layers with an explicit `<path>` use it. Shape layers without one get a box
/// sized from the shape's own bounds so they still show up as something.
fn layer_polygon(layer: &Layer, scene: &Scene) -> Option<Vec<[f32; 2]>> {
    if let Some(d) = &layer.path {
        if let Some(p) = path::parse(d) {
            return Some(p.points);
        }
    }
    // Half-extent of the placeholder box, as a fraction of the scene.
    let half = match &layer.kind {
        LayerKind::Text(_) => [scene.width * 0.18, scene.height * 0.035],
        LayerKind::Shape | LayerKind::Solid => [scene.width * 0.09, scene.height * 0.09],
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

/// Applies anchor, scale, rotation and location to a layer-local point.
fn apply_transform(p: [f32; 2], xf: &TransformSample, center: [f32; 2]) -> [f32; 2] {
    let local = [p[0] - xf.anchor[0], p[1] - xf.anchor[1]];
    let scaled = [local[0] * xf.scale[0], local[1] * xf.scale[1]];
    let (sin, cos) = xf.rotation.to_radians().sin_cos();
    let rotated = [
        scaled[0] * cos - scaled[1] * sin,
        scaled[0] * sin + scaled[1] * cos,
    ];
    // `location` is in scene pixels with the origin at the top-left.
    [
        rotated[0] + xf.location[0] - center[0],
        rotated[1] + xf.location[1] - center[1],
    ]
}

fn to_rgba(c: Color, alpha: f32) -> gpui::Rgba {
    gpui::Rgba {
        r: c.r.clamp(0.0, 1.0),
        g: c.g.clamp(0.0, 1.0),
        b: c.b.clamp(0.0, 1.0),
        a: alpha,
    }
}

fn main() {
    let source = std::env::args().nth(1).map(PathBuf::from);
    if let Some(p) = &source {
        println!("opening {}", p.display());
    }

    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Player::new(source.clone())),
        )
        .unwrap();
        cx.activate(true);
    });
}
