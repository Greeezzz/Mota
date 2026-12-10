//! `am-studio` — a GPUI player for Alight Motion presets.
//!
//! Each frame is rasterised and composited on the CPU, with supported effects
//! (currently gaussian blur) run as wgpu shader passes, then handed to GPUI as
//! an image. Effects that are not implemented still show their layer unblurred
//! rather than hiding it.
//!
//! Keys: Space play/pause · ←/→ one frame · Home/End · R restart.

mod export;
mod path;
mod raster;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use am_core::scene::Scene;
use am_import::{open_package, parse_scene};
use am_media::MediaStore;
use am_render::{Frame, Gpu};
use gpui::{
    div, img, prelude::*, px, rgb, size, App, Application, Bounds, Context, KeyDownEvent,
    ObjectFit, Render, RenderImage, Window, WindowBounds, WindowOptions,
};

struct Loaded {
    scene: Scene,
    source: PathBuf,
    missing_media: usize,
    /// Decoded-on-demand pictures for the layers that reference media.
    media: MediaStore,
    /// Fonts the scene asks for that this machine cannot supply. Reported at
    /// load time because a preset never carries its fonts: without them the
    /// text renders in whatever the system falls back to, which is a silent
    /// wrong answer rather than a visible failure.
    missing_fonts: Vec<String>,
}

/// Opens a package or a bare XML and renders it to video.
///
/// A bare XML carries no media, so its layers draw their placeholder tint —
/// said out loud rather than exporting a file that quietly looks wrong.
fn export_to(source: &std::path::Path, options: &export::Options) -> Result<u32, String> {
    let gpu = Gpu::new();
    let is_xml = source
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xml"));
    let (scene, media) = if is_xml {
        let text =
            std::fs::read_to_string(source).map_err(|e| format!("{}: {e}", source.display()))?;
        (
            parse_scene(&text).map_err(|e| format!("{e:?}"))?,
            MediaStore::new(),
        )
    } else {
        let pkg = open_package(&source.to_string_lossy()).map_err(|e| format!("{e:?}"))?;
        if !pkg.missing.is_empty() {
            eprintln!(
                "warning: {} media file(s) missing from the package: {}",
                pkg.missing.len(),
                pkg.missing.join(", ")
            );
        }
        let store = media_store_for(&pkg);
        (pkg.scene, store)
    };
    if is_xml {
        eprintln!("note: an XML alone carries no media; layers will show placeholder tints");
    }
    export::run(&scene, &media, gpu.as_ref(), options)
}

struct Player {
    loaded: Option<Loaded>,
    /// Playhead in milliseconds from the scene start.
    playhead_ms: f64,
    playing: bool,
    last_tick: Option<Instant>,
    error: Option<String>,
    gpu: Option<Gpu>,
    /// Adapter name, or why effects are off, for the status line.
    gpu_note: String,
    /// The image painted last frame. GPUI keys its sprite atlas by image id and
    /// assigns a fresh id to every `RenderImage`, so without dropping the old
    /// one the atlas keeps one full-size texture per frame ever drawn.
    last_image: Option<Arc<RenderImage>>,
}

/// Hands the package's media bytes to a store, keyed by content hash, so the
/// renderer can sample them. Split out of `load` so it can be tested without a
/// window.
/// The fonts this scene needs and this machine cannot supply. Kept next to the
/// media check because the two fail the same way: the scene still renders, but
/// with a stand-in, so the only honest move is to say so.
fn missing_fonts_in(scene: &Scene, fonts: &am_text::FontStore) -> Vec<String> {
    let specs = am_text::specs_in_scene(scene);
    fonts.missing(specs.iter())
}

fn media_store_for(pkg: &am_import::Package) -> MediaStore {
    let mut media = MediaStore::new();
    for reference in &pkg.scene.media {
        let Some(hash) = reference.content_hash() else {
            continue;
        };
        if let Some(bytes) = pkg.media.get(&hash.to_uppercase()) {
            media.insert(hash, reference.mime.as_deref(), bytes.clone());
            // Layers name media either by hash or by the file's own name; both
            // have to reach the same bytes.
            if let Some((_, name)) = reference.uri.rsplit_once(':') {
                media.alias(name, hash);
            }
        }
    }
    media
}

impl Player {
    fn new(source: Option<PathBuf>) -> Self {
        // A machine without a usable GPU adapter still plays the scene; it just
        // shows no effects.
        let (gpu, gpu_note) = match Gpu::new() {
            Some(gpu) => {
                let note = gpu.adapter_info.name.clone();
                (Some(gpu), note)
            }
            None => (None, "no GPU adapter - effects disabled".to_string()),
        };
        println!("renderer: {gpu_note}");

        let mut player = Self {
            loaded: None,
            playhead_ms: 0.0,
            playing: true,
            last_tick: None,
            error: None,
            gpu,
            gpu_note,
            last_image: None,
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
                .map(|scene| {
                    let missing_fonts = missing_fonts_in(&scene, crate::raster::font_store());
                    Loaded {
                        scene,
                        source: path.to_path_buf(),
                        // A bare XML has no package to take bytes from, so media
                        // layers fall back to their placeholder tint.
                        missing_media: 0,
                        media: MediaStore::new(),
                        missing_fonts,
                    }
                })
        } else {
            open_package(&path.to_string_lossy())
                .map(|pkg| {
                    let media = media_store_for(&pkg);
                    let missing_fonts = missing_fonts_in(&pkg.scene, crate::raster::font_store());
                    Loaded {
                        scene: pkg.scene,
                        source: path.to_path_buf(),
                        missing_media: pkg.missing.len(),
                        media,
                        missing_fonts,
                    }
                })
                .map_err(|e| e.to_string())
        };

        match result {
            Ok(loaded) => {
                for font in &loaded.missing_fonts {
                    println!("missing font: {font}  (am-cli fonts get \"{font}\")");
                }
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

/// Converts a rendered frame into the format GPUI uploads. GPUI's
/// `RenderImage` is documented as BGRA, so red and blue swap on the way out.
fn to_render_image(frame: &Frame) -> Arc<RenderImage> {
    let mut buffer = image::RgbaImage::new(frame.width, frame.height);
    let raw: &mut [u8] = buffer.as_mut();
    for (i, px) in frame.data.chunks_exact(4).enumerate() {
        raw[i * 4] = px[2];
        raw[i * 4 + 1] = px[1];
        raw[i * 4 + 2] = px[0];
        raw[i * 4 + 3] = px[3];
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]))
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick();
        if self.playing && self.loaded.is_some() {
            window.request_animation_frame();
        }

        let header = self.header_text();
        let status = self.status_text();

        // Release last frame's atlas entry before allocating this one, so the
        // sprite atlas holds at most one preview image at a time.
        if let Some(previous) = self.last_image.take() {
            let _ = window.drop_image(previous);
        }

        let picture = self.loaded.as_ref().map(|l| {
            to_render_image(&raster::render_with(
                &l.scene,
                self.playhead_ms,
                self.gpu.as_ref(),
                Some(&l.media),
            ))
        });
        self.last_image = picture.clone();

        let mut stage = div().flex().items_center().justify_center().size_full();
        match picture {
            Some(picture) => {
                stage = stage.child(img(picture).object_fit(ObjectFit::Contain).size_full());
            }
            None => {
                stage = stage.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0x8a8a96))
                        .child("pass a preset .xml or project .alight on the command line"),
                );
            }
        }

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
            .child(div().flex_1().min_h_0().child(stage))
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
            None => "am-studio".into(),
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
        let mut missing = String::new();
        if l.missing_media > 0 {
            missing.push_str(&format!("  ·  {} media missing", l.missing_media));
        }
        if !l.missing_fonts.is_empty() {
            missing.push_str(&format!("  ·  {} font missing", l.missing_fonts.len()));
        }
        format!(
            "{:.0} / {:.0} ms  ·  {:.0} fps  ·  {}/{} layers visible  ·  {} effect kinds  ·  {}{}",
            self.playhead_ms,
            l.scene.total_time_ms as f64,
            l.scene.fps,
            visible,
            l.scene.all_layers().len(),
            l.scene.effect_usage().len(),
            self.gpu_note,
            missing
        )
    }
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let source = args.next().map(PathBuf::from);
    // `--export out.mp4 [--fps N] [--long-side PX] [--from MS] [--to MS]`
    // renders instead of opening a window: the same pipeline, no window, so a
    // headless machine can produce video.
    let mut options: Option<export::Options> = None;
    while let Some(flag) = args.next() {
        let mut value = || args.next().unwrap_or_default();
        match flag.as_str() {
            "--export" => {
                options = Some(export::Options {
                    out: value(),
                    fps: None,
                    long_side: None,
                    from_ms: None,
                    to_ms: None,
                })
            }
            "--fps" => {
                if let Some(o) = options.as_mut() {
                    o.fps = value().parse().ok();
                }
            }
            "--long-side" => {
                if let Some(o) = options.as_mut() {
                    o.long_side = value().parse().ok();
                }
            }
            "--from" => {
                if let Some(o) = options.as_mut() {
                    o.from_ms = value().parse().ok();
                }
            }
            "--to" => {
                if let Some(o) = options.as_mut() {
                    o.to_ms = value().parse().ok();
                }
            }
            other => eprintln!("ignoring unknown flag {other}"),
        }
    }
    if let (Some(source), Some(options)) = (&source, options) {
        std::process::exit(match export_to(source, &options) {
            Ok(frames) => {
                println!("wrote {} frames to {}", frames, options.out);
                0
            }
            Err(message) => {
                eprintln!("export failed: {message}");
                1
            }
        });
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const HASH: &str = "AAAABBBBCCCCDDDDEEEEFFFF00001111";

    /// The whole load path, not just the pieces: a `.alight` on disk, its media
    /// matched by hash, and a layer that then renders its picture instead of a
    /// tint. A hash mismatch anywhere would show up here as a tint.
    #[test]
    fn a_package_resolves_its_media_for_rendering() {
        // Two pixels: red then blue.
        let rgba = vec![255u8, 0, 0, 255, 0, 0, 255, 255];
        let buffer = image::RgbaImage::from_raw(2, 1, rgba).expect("buffer");
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode png");

        let scene = format!(
            r##"<scene title="pkg" width="200" height="100" totalTime="1000" fps="30">
  <media uri="am-internal:///{HASH}.png" type="image/png" sig="{HASH}"/>
  <shape id="1" label="pic" startTime="0" endTime="1000" fillType="media"
         fillImage="am-internal:///{HASH}.png">
    <transform><location value="100.000000,50.000000"/></transform>
    <path d="M -100.0 -50.0L 100.0 -50.0L 100.0 50.0L -100.0 50.0L -100.0 -50.0Z"/>
  </shape>
</scene>"##
        );

        let mut zip_bytes = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
            zip.start_file("project/scene.xml", options).unwrap();
            zip.write_all(scene.as_bytes()).unwrap();
            zip.start_file(format!("media/{HASH}.png"), options)
                .unwrap();
            zip.write_all(&png).unwrap();
            zip.finish().unwrap();
        }

        let dir = std::env::temp_dir().join("am-studio-test-package");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("media-test.alight");
        std::fs::write(&path, &zip_bytes).unwrap();

        let pkg = open_package(&path.to_string_lossy()).expect("opens");
        assert_eq!(pkg.scene.media.len(), 1);
        assert!(pkg.missing.is_empty(), "media should have resolved");

        let store = media_store_for(&pkg);
        assert_eq!(store.len(), 1, "one media file reached the store");

        let frame = crate::raster::render_with(&pkg.scene, 0.0, None, Some(&store));
        // Sampled inside each half rather than beside the seam: bilinear
        // filtering legitimately blurs one pixel either side of the boundary.
        assert_eq!(frame.get(20, 50)[0..3], [255, 0, 0], "left half is red");
        assert_eq!(frame.get(180, 50)[0..3], [0, 0, 255], "right half is blue");

        let _ = std::fs::remove_file(&path);
    }
}
