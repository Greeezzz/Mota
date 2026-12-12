//! `am-studio` — a GPUI player for Alight Motion presets.
//!
//! Each frame is rasterised and composited on the CPU, with supported effects
//! (currently gaussian blur) run as wgpu shader passes, then handed to GPUI as
//! an image. Effects that are not implemented still show their layer unblurred
//! rather than hiding it.
//!
//! Keys: Space play/pause · ←/→ one frame · Home/End · R restart.

mod audio;
mod export;
mod path;
mod raster;
mod ui;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use am_core::scene::Scene;
use am_import::{open_package, parse_scene};
use am_media::MediaStore;
use am_render::{Frame, Gpu};
use gpui::{
    px, size, App, AppContext, Application, Bounds, Context, IntoElement, Render, RenderImage,
    Window, WindowBounds, WindowOptions,
};

/// Something that had to run off the UI thread: a download, or a file picker.
#[derive(Debug)]
pub(crate) enum Work {
    /// Open this project.
    Load(PathBuf),
    /// Put this picture in place of the one `u32` layer was authored with.
    Relink(u32, PathBuf),
    /// Frames written, and where.
    Exported(u32, PathBuf),
    /// A font file the user picked, and its bytes.
    Font(PathBuf, Vec<u8>),
}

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
    /// The soundtrack unpacked to a temp file, kept for `audio::Preview` and
    /// removed when the next project replaces it.
    soundtrack: Option<PathBuf>,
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
    let (scene, media, audio) = if is_xml {
        let text =
            std::fs::read_to_string(source).map_err(|e| format!("{}: {e}", source.display()))?;
        (
            parse_scene(&text).map_err(|e| format!("{e:?}"))?,
            MediaStore::new(),
            None,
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
        // ffmpeg needs a path, so the soundtrack is unpacked first and removed
        // again once the mux is done.
        let audio = audio_temp_for(&pkg.scene, &pkg);
        (pkg.scene, store, audio)
    };
    if is_xml {
        eprintln!("note: an XML alone carries no media; layers will show placeholder tints");
    }
    let result = export::run(&scene, &media, gpu.as_ref(), options, audio.as_ref());
    if let Some(audio) = &audio {
        let _ = std::fs::remove_file(&audio.path);
    }
    result
}

/// Unpacks the scene's first audio clip to a temp file, so ffmpeg can mux it.
///
/// Only the first clip is used: one track, no layering, no fade. Enough for a
/// preset whose whole soundtrack is one song.
fn audio_temp_for(
    scene: &am_core::scene::Scene,
    pkg: &am_import::Package,
) -> Option<export::Audio> {
    // ponytail: first clip only, no `in_time` trim. Add when a preset arrives
    // that starts its song mid-file.
    let clip = scene.audio.first()?;
    let name = clip
        .src
        .rsplit_once(':')
        .map_or(clip.src.as_str(), |(_, n)| n);
    let reference = scene
        .media
        .iter()
        .find(|m| m.filename.as_deref() == Some(name) || m.uri.ends_with(&format!(":{name}")))?;
    let hash = reference.content_hash()?;
    let bytes = pkg.media.get(&hash.to_uppercase())?;
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("m4a");
    let path = std::env::temp_dir().join(format!("mota-audio-{}.{ext}", std::process::id()));
    std::fs::write(&path, bytes).ok()?;
    Some(export::Audio {
        path,
        delay_ms: clip.start_time,
    })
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
    /// The soundtrack under the preview, if the project has one and the machine
    /// has an audio device.
    audio: Option<audio::Preview>,
    /// The image painted last frame. GPUI keys its sprite atlas by image id and
    /// assigns a fresh id to every `RenderImage`, so without dropping the old
    /// one the atlas keeps one full-size texture per frame ever drawn.
    last_image: Option<Arc<RenderImage>>,
    /// The layer the inspector follows, by `Layer::id`.
    selected: Option<u32>,
    /// Window shortcuts need the root to hold focus.
    root_focus: gpui::FocusHandle,
    /// Work finished by a worker thread, picked up by the poll loop.
    job: Arc<Mutex<Option<Result<Work, String>>>>,
    /// The import-from-link sheet, and what has been typed into it.
    pub(crate) url_open: bool,
    pub(crate) url_text: String,
    pub(crate) url_error: Option<String>,
    url_focus: gpui::FocusHandle,
    /// The inspector's text field, for the content of a text layer.
    text_focus: gpui::FocusHandle,
    size_focus: gpui::FocusHandle,
    color_focus: gpui::FocusHandle,
    /// One line of feedback after an import or a relink.
    pub(crate) notice: Option<String>,
    /// The keyframe picked on the timeline: its layer, property, and the
    /// normalised time the scene stores it at.
    pub(crate) mark: Option<(u32, Prop, f32)>,
}

/// Hands the package's media bytes to a store, keyed by content hash, so the
/// renderer can sample them. Split out of `load` so it can be tested without a
/// window.
/// The fonts this scene needs and this machine cannot supply. Kept next to the
/// media check because the two fail the same way: the scene still renders, but
/// with a stand-in, so the only honest move is to say so.
fn missing_fonts_in(scene: &Scene) -> Vec<String> {
    let specs = am_text::specs_in_scene(scene);
    crate::raster::fonts().missing(specs.iter())
}

/// Downloads a project link to a temporary file and returns where it landed.
///
/// `curl` rather than an HTTP client: it is present on Windows, follows the
/// redirects file hosts hand out, and this runs once per import.
/// Rewrites an Alight Motion share link into the package it stands for.
///
/// The page is only a landing card; the archive lives in the public bucket at
/// `share/u/<user>/p/<project>/projectfiles.zip`, with no token, which is why
/// the phone app can fetch it too.
fn share_package_url(link: &str) -> Option<String> {
    let path = link.split(['?', '#']).next()?;
    let host = path.split('/').nth(2)?.to_ascii_lowercase();
    if host != "alightcreative.com" && host != "www.alightcreative.com" {
        return None;
    }
    let rest = path.split("/am/share/").nth(1)?;
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let (kind, user) = (parts.next()?, parts.next()?);
    let project = match (kind, parts.next(), parts.next()) {
        ("u", Some("p"), Some(id)) => id,
        _ => return None,
    };
    if !user
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || !project
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    let object = format!("share%2Fu%2F{user}%2Fp%2F{project}%2Fprojectfiles.zip");
    Some(format!(
        "https://firebasestorage.googleapis.com/v0/b/alight-creative.appspot.com/o/{object}?alt=media"
    ))
}

pub(crate) fn fetch_project(url: &str) -> Result<PathBuf, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("a link starts with http:// or https://".into());
    }
    // A share page is a landing page; the package itself sits in the same
    // public bucket at a predictable name. `project` is not it - `projectfiles.zip`
    // is - and that name needs no token.
    let trimmed = share_package_url(trimmed).unwrap_or_else(|| trimmed.to_string());
    let trimmed = trimmed.as_str();
    let ext = if trimmed.to_lowercase().contains(".xml") {
        "xml"
    } else {
        "alight"
    };
    let out = std::env::temp_dir().join(format!("mota-import.{ext}"));
    let output = std::process::Command::new("curl")
        .args(["-L", "--fail", "-sS", "-o"])
        .arg(&out)
        .arg(trimmed)
        .output()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "download failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        return Err("the link returned an empty file".into());
    }
    // A share page answers 200 with HTML. Handing that to the package reader
    // produces "invalid zip" and tells the user nothing, so look at the bytes:
    // a package is a zip (PK), a preset is XML.
    let head = std::fs::read(&out).unwrap_or_default();
    let head = &head[..head.len().min(512)];
    let looks_xml = head.starts_with(b"<?xml") || head.starts_with(b"<scene") || {
        let text = String::from_utf8_lossy(head).to_lowercase();
        text.contains("<scene")
    };
    let looks_zip = head.starts_with(b"PK");
    if !looks_xml && !looks_zip {
        let text = String::from_utf8_lossy(head).to_lowercase();
        if text.contains("<!doctype html") || text.contains("<html") {
            return Err(
                "that is a share page, not a project file - press Import in the Alight Motion app \
                 on the phone to save the .alight, or share a direct file link"
                    .into(),
            );
        }
        return Err("the link did not return a project or a preset".into());
    }
    Ok(out)
}

/// A point size that cannot leave the range the renderer can rasterise.
pub(crate) fn set_text_size(layers: &mut [am_core::scene::Layer], id: u32, size: f32) -> bool {
    let Some(layer) = find_mut(layers, id) else {
        return false;
    };
    let am_core::scene::LayerKind::Text(text) = &mut layer.kind else {
        return false;
    };
    text.size = am_core::keyframe::Animated::Static(size.clamp(1.0, 4000.0));
    true
}

pub(crate) fn set_fill_color(
    layers: &mut [am_core::scene::Layer],
    id: u32,
    color: am_core::keyframe::Color,
) -> bool {
    let Some(layer) = find_mut(layers, id) else {
        return false;
    };
    layer.fill = am_core::scene::Fill::Color(am_core::keyframe::Animated::Static(color));
    true
}

/// Walks to a layer and hands its text to a closure.
fn with_text(player: &mut Player, id: u32, f: impl FnOnce(&mut am_core::scene::TextContent)) {
    let Some(loaded) = player.loaded.as_mut() else {
        return;
    };
    let Some(layer) = find_mut(&mut loaded.scene.layers, id) else {
        return;
    };
    if let am_core::scene::LayerKind::Text(text) = &mut layer.kind {
        f(text);
    }
}

fn find_mut<'a>(
    layers: &'a mut [am_core::scene::Layer],
    id: u32,
) -> Option<&'a mut am_core::scene::Layer> {
    for layer in layers.iter_mut() {
        if layer.id == id {
            return Some(layer);
        }
        if let Some(hit) = find_mut(&mut layer.children, id) {
            return Some(hit);
        }
    }
    None
}

/// Rewrites the content of one text layer, wherever it sits in the tree.
///
/// A preset's words are the thing people change; this is the only mutation the
/// editor performs on a scene, and it is kept separate from the window so it can
/// be tested without one.
pub(crate) fn set_text(layers: &mut [am_core::scene::Layer], id: u32, value: &str) -> bool {
    for layer in layers.iter_mut() {
        if layer.id == id {
            if let am_core::scene::LayerKind::Text(text) = &mut layer.kind {
                text.content = value.to_string();
                return true;
            }
            return false;
        }
        if set_text(&mut layer.children, id, value) {
            return true;
        }
    }
    false
}

/// A property the timeline can show markers for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Prop {
    Location,
    Scale,
    Rotation,
    Anchor,
    Opacity,
    Skew,
    Z,
}

/// One keyframe where the timeline needs it: which layer, which property, the
/// normalised `t` the scene stores, and where that lands on the scene clock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark {
    pub layer: u32,
    pub prop: Prop,
    pub time: f32,
    pub ms: f64,
}

/// Every keyframe on one layer, in the order the properties are declared.
fn marks_on(layer: &am_core::scene::Layer) -> Vec<Mark> {
    let props: [(Prop, &am_core::keyframe::Animated<[f32; 2]>); 3] = [
        (Prop::Location, &layer.transform.location),
        (Prop::Scale, &layer.transform.scale),
        (Prop::Anchor, &layer.transform.anchor),
    ];
    let scalars: [(Prop, &am_core::keyframe::Animated<f32>); 4] = [
        (Prop::Rotation, &layer.transform.rotation),
        (Prop::Opacity, &layer.transform.opacity),
        (Prop::Skew, &layer.transform.skew),
        (Prop::Z, &layer.transform.z),
    ];
    let mut out = Vec::new();
    for (prop, animated) in props {
        for kf in animated.keyframes() {
            out.push(Mark {
                layer: layer.id,
                prop,
                time: kf.time,
                ms: layer.keyframe_ms(kf.time),
            });
        }
    }
    for (prop, animated) in scalars {
        for kf in animated.keyframes() {
            out.push(Mark {
                layer: layer.id,
                prop,
                time: kf.time,
                ms: layer.keyframe_ms(kf.time),
            });
        }
    }
    out
}

/// Every keyframe in the scene, including nested groups.
pub(crate) fn marks_in(layers: &[am_core::scene::Layer]) -> Vec<Mark> {
    let mut out = Vec::new();
    for layer in layers {
        out.extend(marks_on(layer));
        out.extend(marks_in(&layer.children));
    }
    out
}

/// A layer anywhere in the tree, mutably.
fn layer_mut<'a>(
    layers: &'a mut [am_core::scene::Layer],
    id: u32,
) -> Option<&'a mut am_core::scene::Layer> {
    for layer in layers.iter_mut() {
        if layer.id == id {
            return Some(layer);
        }
        if let Some(found) = layer_mut(&mut layer.children, id) {
            return Some(found);
        }
    }
    None
}

/// Moves one keyframe of `prop` from `from` to `to`. False when there is no
/// keyframe at `from` any more.
fn retime_prop(layer: &mut am_core::scene::Layer, prop: Prop, from: f32, to: f32) -> bool {
    use am_core::keyframe::retime;
    let moved = match prop {
        Prop::Location => layer
            .transform
            .location
            .keyframes_mut()
            .map(|k| retime(k, from, to)),
        Prop::Scale => layer
            .transform
            .scale
            .keyframes_mut()
            .map(|k| retime(k, from, to)),
        Prop::Rotation => layer
            .transform
            .rotation
            .keyframes_mut()
            .map(|k| retime(k, from, to)),
        Prop::Anchor => layer
            .transform
            .anchor
            .keyframes_mut()
            .map(|k| retime(k, from, to)),
        Prop::Opacity => layer
            .transform
            .opacity
            .keyframes_mut()
            .map(|k| retime(k, from, to)),
        Prop::Skew => layer
            .transform
            .skew
            .keyframes_mut()
            .map(|k| retime(k, from, to)),
        Prop::Z => layer
            .transform
            .z
            .keyframes_mut()
            .map(|k| retime(k, from, to)),
    };
    moved.unwrap_or(false)
}

/// Drops one keyframe of `prop`, within `tolerance` in normalised time.
fn drop_prop(layer: &mut am_core::scene::Layer, prop: Prop, at: f32, tolerance: f32) -> bool {
    use am_core::keyframe::remove;
    let gone = match prop {
        Prop::Location => layer
            .transform
            .location
            .keyframes_mut()
            .map(|k| remove(k, at, tolerance)),
        Prop::Scale => layer
            .transform
            .scale
            .keyframes_mut()
            .map(|k| remove(k, at, tolerance)),
        Prop::Rotation => layer
            .transform
            .rotation
            .keyframes_mut()
            .map(|k| remove(k, at, tolerance)),
        Prop::Anchor => layer
            .transform
            .anchor
            .keyframes_mut()
            .map(|k| remove(k, at, tolerance)),
        Prop::Opacity => layer
            .transform
            .opacity
            .keyframes_mut()
            .map(|k| remove(k, at, tolerance)),
        Prop::Skew => layer
            .transform
            .skew
            .keyframes_mut()
            .map(|k| remove(k, at, tolerance)),
        Prop::Z => layer
            .transform
            .z
            .keyframes_mut()
            .map(|k| remove(k, at, tolerance)),
    };
    gone.unwrap_or(false)
}

/// The media URI a layer draws with, if it draws a picture at all.
fn media_uri_of(layer: &am_core::scene::Layer) -> Option<String> {
    match &layer.fill {
        am_core::scene::Fill::Media { uri, .. } => Some(uri.clone()),
        _ => None,
    }
}

/// Hands the package's own font files to the font store.
fn install_package_fonts(pkg: &am_import::Package) {
    for reference in &pkg.scene.media {
        let by_mime = reference
            .mime
            .as_deref()
            .is_some_and(|m| m.starts_with("font"));
        let by_name = reference.filename.as_deref().is_some_and(|n| {
            let n = n.to_lowercase();
            n.ends_with(".ttf") || n.ends_with(".otf") || n.ends_with(".ttc")
        });
        if !(by_mime || by_name) {
            continue;
        }
        let Some(hash) = reference.content_hash() else {
            continue;
        };
        if let Some(bytes) = pkg.media.get(&hash.to_uppercase()) {
            crate::raster::add_font_asset(hash, bytes.clone());
        }
    }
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
    fn new(source: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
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
            audio: None,
            last_image: None,
            selected: None,
            root_focus: cx.focus_handle(),
            job: Arc::new(Mutex::new(None)),
            // `MOTA_SHEET=1` opens the import sheet at launch: a way to see it
            // without a pointer, and to prove it paints.
            url_open: std::env::var("MOTA_SHEET").is_ok(),
            url_text: String::new(),
            url_error: None,
            url_focus: cx.focus_handle(),
            text_focus: cx.focus_handle(),
            size_focus: cx.focus_handle(),
            color_focus: cx.focus_handle(),
            notice: None,
            mark: None,
        };
        player.start_polling(cx);
        if let Some(p) = source {
            player.load(&p);
        }
        player
    }

    /// Wakes up a few times a second to collect whatever a worker finished.
    ///
    /// Polling rather than an async callback because the UI state is not `Send`:
    /// the worker owns the socket or the dialog, and only the path comes back.
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let alive = this
                .update(cx, |this, cx| {
                    if this.poll_job() {
                        cx.notify();
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        })
        .detach();
    }

    fn poll_job(&mut self) -> bool {
        let job = self.job.lock().ok().and_then(|mut slot| slot.take());
        let Some(job) = job else { return false };
        match job {
            Ok(Work::Load(path)) => {
                self.load(&path);
                self.notice = Some(format!(
                    "opened {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
            Ok(Work::Relink(layer_id, path)) => self.relink(layer_id, &path),
            Ok(Work::Font(path, bytes)) => self.take_font(&path, bytes),
            Ok(Work::Exported(frames, path)) => {
                self.notice = Some(format!(
                    "wrote {frames} frames to {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
            Err(message) => {
                self.notice = Some(message.clone());
                self.url_error = Some(message);
            }
        }
        true
    }

    /// Downloads a project from a link and opens it.
    ///
    /// `curl` rather than an HTTP client: Windows ships it, it follows the
    /// redirects that file hosts hand out, and a project is fetched once.
    pub(crate) fn begin_url_import(&mut self) {
        let url = self.url_text.trim().to_string();
        let job = self.job.clone();
        self.url_error = None;
        self.notice = Some("downloading...".into());
        std::thread::spawn(move || {
            let outcome = match fetch_project(&url) {
                Ok(path) => Ok(Work::Load(path)),
                Err(error) => Err(error),
            };
            if let Ok(mut slot) = job.lock() {
                *slot = Some(outcome);
            }
        });
    }

    /// Renders the project to an mp4 beside it, on a worker thread.
    ///
    /// The worker re-opens the project itself: the scene and its decoded media
    /// live in UI state, which cannot cross a thread boundary, and opening a
    /// package is cheap next to rendering every frame of it.
    pub(crate) fn begin_export(&mut self) {
        let Some(loaded) = &self.loaded else {
            self.notice = Some("nothing to export".into());
            return;
        };
        let source = loaded.source.clone();
        let suggested = source
            .file_stem()
            .map(|stem| format!("{}.mp4", stem.to_string_lossy()))
            .unwrap_or_else(|| "export.mp4".to_string());
        let job = self.job.clone();
        self.notice = Some("choosing where to save...".into());
        std::thread::spawn(move || {
            // A save dialog on the UI thread freezes the window while Explorer
            // is open, so it runs here with the rest of the work.
            let Some(out) = rfd::FileDialog::new()
                .set_file_name(&suggested)
                .add_filter("video", &["mp4"])
                .save_file()
            else {
                if let Ok(mut slot) = job.lock() {
                    *slot = Some(Err("export cancelled".into()));
                }
                return;
            };
            let options = export::Options {
                out: out.to_string_lossy().to_string(),
                fps: None,
                long_side: None,
                from_ms: None,
                to_ms: None,
            };
            let outcome = export_to(&source, &options)
                .map(|frames| Work::Exported(frames, out.clone()))
                .map_err(|error| format!("export failed: {error}"));
            if let Ok(mut slot) = job.lock() {
                *slot = Some(outcome);
            }
        });
    }

    /// A font file from this machine, for a preset whose text is falling back.
    pub(crate) fn begin_add_font(&mut self) {
        let job = self.job.clone();
        self.notice = Some("choosing a font...".into());
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .add_filter("font", &["ttf", "otf", "ttc"])
                .add_filter("all files", &["*"])
                .pick_file();
            let outcome = match picked {
                Some(path) => std::fs::read(&path)
                    .map(|bytes| Work::Font(path, bytes))
                    .map_err(|e| format!("could not read the font: {e}")),
                None => Err("font cancelled".into()),
            };
            if let Ok(mut slot) = job.lock() {
                *slot = Some(outcome);
            }
        });
    }

    /// Keeps a picked font in the cache folder so it survives a restart, loads
    /// it now, then re-checks what the open project still misses.
    fn take_font(&mut self, path: &std::path::Path, bytes: Vec<u8>) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let dir = am_text::default_font_dir();
        if let Err(e) =
            std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(&name), &bytes))
        {
            self.notice = Some(format!("could not copy the font: {e}"));
            return;
        }
        if !crate::raster::add_font(bytes) {
            self.notice = Some(format!("{name} is not a font this build can read"));
            return;
        }
        let Some(loaded) = self.loaded.as_mut() else {
            self.notice = Some(format!("added {name} to {}", dir.display()));
            return;
        };
        loaded.missing_fonts = missing_fonts_in(&loaded.scene);
        self.notice = Some(if loaded.missing_fonts.is_empty() {
            format!("added {name}: every font now resolves")
        } else {
            format!(
                "added {name}, still missing: {}",
                loaded.missing_fonts.join(", ")
            )
        });
    }

    /// A project from this machine.
    pub(crate) fn begin_open_file(&mut self) {
        let job = self.job.clone();
        self.notice = Some("choosing a project...".into());
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .add_filter("project", &["alight", "xml"])
                .add_filter("all files", &["*"])
                .pick_file();
            if let (Some(path), Ok(mut slot)) = (picked, job.lock()) {
                *slot = Some(Ok(Work::Load(path)));
            }
        });
    }

    /// Asks for a picture and puts it where the preset had one.
    pub(crate) fn begin_relink(&mut self, layer_id: u32) {
        let job = self.job.clone();
        self.notice = Some("choosing a picture...".into());
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .add_filter("image", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
                .pick_file();
            if let (Some(path), Ok(mut slot)) = (picked, job.lock()) {
                *slot = Some(Ok(Work::Relink(layer_id, path)));
            }
        });
    }

    /// Rewrites a text layer's content and redraws on the next frame.
    ///
    /// Editing the preset is the point of the editor: a template's words are
    /// what people change, and every keystroke has to land in the scene, not in
    /// a copy of it.
    /// Sets the point size of a text layer. Keyframes on the size are replaced
    /// by the number typed: an edit is a new intent, not a new keyframe.
    pub(crate) fn set_text_size(&mut self, id: u32, size: f32) -> bool {
        let Some(loaded) = self.loaded.as_mut() else {
            return false;
        };
        set_text_size(&mut loaded.scene.layers, id, size)
    }

    /// Sets a layer's flat colour. Text draws its glyphs with it.
    pub(crate) fn set_fill_color(&mut self, id: u32, color: am_core::keyframe::Color) -> bool {
        let Some(loaded) = self.loaded.as_mut() else {
            return false;
        };
        set_fill_color(&mut loaded.scene.layers, id, color)
    }

    pub(crate) fn set_layer_text(&mut self, layer_id: u32, value: &str) -> bool {
        let Some(loaded) = self.loaded.as_mut() else {
            return false;
        };
        set_text(&mut loaded.scene.layers, layer_id, value)
    }

    /// Picks a keyframe marker: parks the playhead on it and remembers it, so
    /// `[`, `]` and Delete know what they are acting on.
    pub(crate) fn pick_mark(&mut self, mark: Mark) {
        self.selected = Some(mark.layer);
        self.mark = Some((mark.layer, mark.prop, mark.time));
        self.playing = false;
        self.last_tick = None;
        self.playhead_ms = mark.ms.max(0.0);
    }

    /// Slides the picked keyframe by whole frames. The playhead follows, so the
    /// canvas shows what just moved.
    pub(crate) fn nudge_mark(&mut self, frames: f64) -> bool {
        let Some((layer_id, prop, time)) = self.mark else {
            return false;
        };
        let Some(loaded) = self.loaded.as_mut() else {
            return false;
        };
        let frame = 1000.0 / loaded.scene.fps.max(1.0) as f64;
        let Some(layer) = layer_mut(&mut loaded.scene.layers, layer_id) else {
            return false;
        };
        let to_ms = layer.keyframe_ms(time) + frames * frame;
        let to = layer.keyframe_t(to_ms);
        if !retime_prop(layer, prop, time, to) {
            return false;
        }
        self.mark = Some((layer_id, prop, to));
        self.playhead_ms = to_ms.max(0.0);
        true
    }

    /// Removes the picked keyframe.
    pub(crate) fn drop_mark(&mut self) -> bool {
        let Some((layer_id, prop, time)) = self.mark else {
            return false;
        };
        let Some(loaded) = self.loaded.as_mut() else {
            return false;
        };
        let Some(layer) = layer_mut(&mut loaded.scene.layers, layer_id) else {
            return false;
        };
        let gone = drop_prop(layer, prop, time, 1e-4);
        if gone {
            self.mark = None;
        }
        gone
    }

    fn relink(&mut self, layer_id: u32, path: &std::path::Path) {
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        let Some(layer) = loaded
            .scene
            .all_layers()
            .into_iter()
            .find(|l| l.id == layer_id)
        else {
            self.notice = Some("that layer is gone".into());
            return;
        };
        let Some(uri) = media_uri_of(layer) else {
            self.notice = Some("this layer has no picture to replace".into());
            return;
        };
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.notice = Some(format!("could not read the picture: {e}"));
                return;
            }
        };
        let mime = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!("image/{}", e.to_lowercase()));
        let replaced = loaded.media.replace(&uri, mime.as_deref(), bytes);
        self.notice = Some(if replaced {
            format!(
                "replaced the picture with {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        } else {
            "this project never had that media; nothing to replace".into()
        });
    }

    fn load(&mut self, path: &std::path::Path) {
        let is_xml = path.extension().and_then(|e| e.to_str()) == Some("xml");
        let result = if is_xml {
            std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|xml| parse_scene(&xml).map_err(|e| e.to_string()))
                .map(|scene| {
                    let missing_fonts = missing_fonts_in(&scene);
                    Loaded {
                        scene,
                        source: path.to_path_buf(),
                        // A bare XML has no package to take bytes from, so media
                        // layers fall back to their placeholder tint.
                        missing_media: 0,
                        media: MediaStore::new(),
                        missing_fonts,
                        soundtrack: None,
                    }
                })
        } else {
            open_package(&path.to_string_lossy())
                .map(|pkg| {
                    let media = media_store_for(&pkg);
                    // A preset may point at font bytes it carries
                    // (`am-internal:///<sha1>`) instead of a Google family;
                    // those have to be in the store before the missing list is
                    // worked out, or a font that is right there reads as absent.
                    install_package_fonts(&pkg);
                    let missing_fonts = missing_fonts_in(&pkg.scene);
                    let soundtrack = audio_temp_for(&pkg.scene, &pkg).map(|a| a.path);
                    Loaded {
                        scene: pkg.scene,
                        source: path.to_path_buf(),
                        missing_media: pkg.missing.len(),
                        media,
                        missing_fonts,
                        soundtrack,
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
                    "loaded {}: {} layers, {:.2}s, {} fps, {} effect kinds, {} keyframes",
                    path.display(),
                    loaded.scene.all_layers().len(),
                    loaded.scene.duration_secs(),
                    loaded.scene.fps,
                    loaded.scene.effect_usage().len(),
                    marks_in(&loaded.scene.layers).len()
                );
                self.audio = None;
                if let Some(old) = self.loaded.take() {
                    if let Some(path) = old.soundtrack {
                        let _ = std::fs::remove_file(path);
                    }
                }
                self.audio = match &loaded.soundtrack {
                    // `MOTA_NO_AUDIO=1` keeps a machine with a broken audio
                    // device usable: the picture is the work, the sound is not.
                    Some(path) if std::env::var_os("MOTA_NO_AUDIO").is_none() => {
                        match audio::Preview::open(path.clone()) {
                            Ok(preview) => {
                                println!("soundtrack: {}", path.display());
                                Some(preview)
                            }
                            Err(reason) => {
                                eprintln!("soundtrack not played: {reason}");
                                None
                            }
                        }
                    }
                    Some(_) => {
                        eprintln!("soundtrack not played: MOTA_NO_AUDIO is set");
                        None
                    }
                    None => None,
                };
                // Something has to be selected on open, or the inspector greets
                // the user with an empty column.
                self.selected = loaded.scene.all_layers().first().map(|layer| layer.id);
                self.loaded = Some(loaded);
                self.playhead_ms = 0.0;
                self.mark = None;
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
            if let Some(audio) = &self.audio {
                audio.pause();
            }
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
        if let Some(audio) = &mut self.audio {
            audio.follow(self.playhead_ms);
        }
    }

    /// Moves the selection through the flattened layer list, so Up/Down walk the
    /// tree in the order it is painted rather than in raw document order.
    fn select_relative(&mut self, delta: i32) {
        let Some(loaded) = &self.loaded else { return };
        let ids: Vec<u32> = ui::flatten(&loaded.scene.layers)
            .into_iter()
            .map(|(_, layer)| layer.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let current = self
            .selected
            .and_then(|id| ids.iter().position(|&x| x == id))
            .map(|i| i as i32)
            .unwrap_or(if delta > 0 { -1 } else { 0 });
        let next = (current + delta).clamp(0, ids.len() as i32 - 1) as usize;
        self.selected = Some(ids[next]);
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
        ui::render(self, window, cx)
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
    // Flags anywhere, one positional project path. Reading the source with
    // `args.next()` before parsing made `--import-url <link>` open a file called
    // "--import-url".
    let mut source: Option<PathBuf> = None;
    let mut options: Option<export::Options> = None;
    let mut import_url: Option<String> = None;
    let mut args = std::env::args().skip(1);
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
            "--import-url" => import_url = Some(value()),
            other if other.starts_with("--") => eprintln!("ignoring unknown flag {other}"),
            other => source = Some(PathBuf::from(other)),
        }
    }

    // `--import-url <link>` fetches the project the way the sheet does, without
    // a window: the same code path, provable from a terminal.
    let source = match (import_url, source) {
        (Some(url), _) => match fetch_project(&url) {
            Ok(path) => Some(path),
            Err(error) => {
                eprintln!("import failed: {error}");
                std::process::exit(1);
            }
        },
        (None, source) => source,
    };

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
        let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Mota");
                let player = cx.new(|cx| Player::new(source.clone(), cx));
                let handle = player.read(cx).root_focus.clone();
                window.focus(&handle);
                player
            },
        )
        .unwrap();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A link has to be a link: guessing at `C:/...` or a bare host would hand
    /// curl something it turns into a file name and then "download".
    #[test]
    fn an_import_link_must_say_how_to_reach_it() {
        for bad in [
            "",
            "example.com/x.alight",
            "ftp://example.com/x",
            "C:/x.alight",
        ] {
            let error = fetch_project(bad).expect_err("refused");
            assert!(error.contains("http"), "{bad}: {error}");
        }
    }

    /// A keyframe `t` is a fraction of its layer's window, not a scene time, so
    /// `t=0.5` on a 3 s layer is 1.5 s. Reading it as seconds puts every marker
    /// of a long preset inside the first second.
    #[test]
    fn markers_land_where_the_layer_clock_puts_them() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/synthetic-preset.xml"
        ))
        .expect("fixture is in the repo");
        let scene = parse_scene(&xml).expect("parses");
        let marks = marks_in(&scene.layers);
        let slider: Vec<f64> = marks
            .iter()
            .filter(|m| m.layer == 1)
            .map(|m| m.ms)
            .collect();
        // location at t=0 and t=1, opacity at t=0, 0.5, 1
        assert_eq!(slider, vec![0.0, 3000.0, 0.0, 1500.0, 3000.0]);
    }

    #[test]
    fn a_keyframe_can_be_nudged_and_dropped() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/synthetic-preset.xml"
        ))
        .expect("fixture is in the repo");
        let mut scene = parse_scene(&xml).expect("parses");
        let fps = scene.fps.max(1.0) as f32;
        let layer = &mut scene.layers[0];
        assert_eq!(layer.transform.location.keyframes().len(), 2);

        let to = 1.0 + 1.0 / fps;
        assert!(
            retime_prop(layer, Prop::Location, 1.0, to),
            "the last keyframe moves, even past the window"
        );
        let times: Vec<f32> = layer
            .transform
            .location
            .keyframes()
            .iter()
            .map(|k| k.time)
            .collect();
        assert_eq!(times.len(), 2, "moving is not duplicating");
        assert!((times[1] - to).abs() < 1e-5, "moved to {to}, got {times:?}");

        assert!(drop_prop(layer, Prop::Location, to, 1e-4));
        assert_eq!(layer.transform.location.keyframes().len(), 1);
        assert!(
            !drop_prop(layer, Prop::Location, to, 1e-4),
            "nothing is there to drop twice"
        );
    }

    /// Size and colour are the two things a typography preset gets re-skinned
    /// with, and both have to land in the frame.
    #[test]
    fn a_text_layer_takes_a_size_and_a_colour() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/synthetic-preset.xml"
        ))
        .expect("fixture is in the repo");
        let mut scene = parse_scene(&xml).expect("parses");
        let ink = |frame: &am_render::Frame| {
            frame
                .data
                .chunks_exact(4)
                .map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64)
                .sum::<u64>()
        };
        let before = ink(&crate::raster::render_with(&scene, 2000.0, None, None));

        assert!(set_text_size(&mut scene.layers, 4, 24.0), "size lands");
        let smaller = ink(&crate::raster::render_with(&scene, 2000.0, None, None));
        assert_ne!(before, smaller, "different words occupy a different box");

        let red = am_core::keyframe::Color::from_hex("#FFFF0000").unwrap();
        assert!(set_fill_color(&mut scene.layers, 4, red), "colour lands");
        let tinted = crate::raster::render_with(&scene, 2000.0, None, None);
        let channel = |frame: &am_render::Frame, i: usize| {
            frame.data.chunks_exact(4).map(|p| p[i] as u64).sum::<u64>()
        };
        // The caption sits on a blue band, so the whole frame is never red;
        // what proves the tint is a pixel that is red *and* nothing else.
        let reddish = |frame: &am_render::Frame| {
            frame
                .data
                .chunks_exact(4)
                .filter(|p| p[0] > p[1] + 80 && p[0] > p[2] + 80)
                .count()
        };
        assert!(reddish(&tinted) > 20, "the glyphs are red now");

        assert!(
            !set_text_size(&mut scene.layers, 999, 10.0),
            "no layer, no edit"
        );
        assert!(
            !set_text_size(&mut scene.layers, 1, 10.0),
            "a shape is not a text layer"
        );
    }

    /// `add_font` is what the picker relies on to tell a font from a renamed
    /// zip; a file that is not a font must not be reported as added.
    #[test]
    fn a_file_that_is_not_a_font_is_refused() {
        assert!(!crate::raster::add_font(vec![0u8; 128]));
    }

    /// A share link stands for a file in a public bucket, and the name is not
    /// `project`: probing that one returned 403 and made the importer give up.
    #[test]
    fn a_share_link_becomes_the_package_url() {
        let link = "https://alightcreative.com/am/share/u/wXIAknBzFrgj4oeLcz4meMJ41Ly2/p/1hQS95KVD1-7f8c077d24e10bff";
        assert_eq!(
            share_package_url(link).unwrap(),
            concat!(
                "https://firebasestorage.googleapis.com/v0/b/alight-creative.appspot.com/o/",
                "share%2Fu%2FwXIAknBzFrgj4oeLcz4meMJ41Ly2%2Fp%2F",
                "1hQS95KVD1-7f8c077d24e10bff%2Fprojectfiles.zip?alt=media"
            )
        );
        assert_eq!(
            share_package_url(&format!("{link}?from=app")).unwrap(),
            share_package_url(link).unwrap(),
            "a query does not change the file"
        );
        assert!(share_package_url("https://alightcreative.com/am/share/u/../p/x").is_none());
        assert!(share_package_url("https://example.com/am/share/u/a/p/b").is_none());
    }

    /// The words in a preset are what gets changed, and the change has to reach
    /// the renderer, not a copy of the scene.
    #[test]
    fn a_text_layer_takes_new_words() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/synthetic-preset.xml"
        ))
        .expect("fixture is in the repo");
        let mut scene = parse_scene(&xml).expect("parses");
        let ink =
            |frame: &am_render::Frame| frame.data.chunks_exact(4).map(|p| p[0] as u64).sum::<u64>();
        let before = ink(&crate::raster::render_with(&scene, 2000.0, None, None));

        assert!(
            set_text(&mut scene.layers, 4, "EDIT CHECK"),
            "the layer is there"
        );
        let after = ink(&crate::raster::render_with(&scene, 2000.0, None, None));
        assert_ne!(before, after, "the frame changed with the words");

        assert!(
            !set_text(&mut scene.layers, 999, "nope"),
            "a missing layer is not silently created"
        );
    }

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
