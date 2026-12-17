//! `am-studio` — a GPUI player for Alight Motion presets.
//!
//! Each frame is rasterised and composited on the CPU, with supported effects
//! (currently gaussian blur) run as wgpu shader passes, then handed to GPUI as
//! an image. Effects that are not implemented still show their layer unblurred
//! rather than hiding it.
//!
//! Keys: Space play/pause · ←/→ one frame · Home/End · R restart.

// The released app is a window of its own, with no console behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod mix;
mod edges;
mod export;
mod path;
mod raster;
mod history;
mod library;
mod project;
mod prof;
mod store;
mod range;
mod variants;
mod versions;
mod preview;
mod slots;
mod effect_catalog;
mod support;
mod arrange;
mod gesture;
mod ui;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use am_core::scene::Scene;
use am_import::save::{build_project, copy_clip, write_package, Clip, Paste, Swap};
use am_import::{open_package, parse_scene};
use am_media::MediaStore;
use am_render::{Frame, Gpu};
use gpui::{
    px, size, App, AppContext, Application, Bounds, Context, IntoElement, Render, RenderImage,
    Window, WindowBounds, WindowOptions,
};

impl std::fmt::Debug for Work {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Work::Load(_) => "Work::Load",
            Work::Opened(_) => "Work::Opened",
            _ => "Work",
        })
    }
}

/// Something that had to run off the UI thread: a download, or a file picker.
pub(crate) enum Work {
    /// Read this file in as a project and open it.
    Load(PathBuf),
    /// A file kept as a project and read, ready to open.
    Opened(Box<project::Opened>),
    /// Put these files in the library.
    Add(Vec<PathBuf>),
    /// Put these files in the library, the first as a new layer too.
    AddLayer(Vec<PathBuf>),
    /// Write the project, edits and all, here.
    Save(PathBuf),
    /// Write the copied effects and movement here, to reuse later.
    SaveClip(PathBuf),
    /// Read effects and movement back from a file.
    LoadClip(PathBuf),
    /// Put this file where the preset's media of this URI was.
    Replace(String, PathBuf),
    /// Frames written, and where.
    Exported(u32, PathBuf),
    /// One frame saved as a picture, and where.
    FramePng(PathBuf),
    /// Something else written whole, said in words, and where.
    Written(String, PathBuf),
    /// Photos picked for a batch.
    VariantFiles(Vec<PathBuf>),
    /// Where a batch's videos go.
    VariantFolder(PathBuf),
    /// A font file the user picked, and its bytes.
    Font(PathBuf, Vec<u8>),
}

struct Loaded {
    scene: Scene,
    source: PathBuf,
    missing_media: usize,
    /// Decoded-on-demand pictures for the layers that reference media.
    /// Shared with the preview and the undo history, so a swap makes a new
    /// store rather than changing this one.
    media: Arc<MediaStore>,
    /// Fonts the scene asks for that this machine cannot supply. Reported at
    /// load time because a preset never carries its fonts: without them the
    /// text renders in whatever the system falls back to, which is a silent
    /// wrong answer rather than a visible failure.
    missing_fonts: Vec<String>,
    /// The soundtrack unpacked to a temp file, kept for `audio::Preview` and
    /// removed when the next project replaces it.
    soundtrack: Option<PathBuf>,
    /// Where on the timeline the soundtrack starts.
    soundtrack_delay_ms: i64,
    /// The XML the project came from and its name, which saving starts from.
    xml: Arc<String>,
    xml_name: String,
    /// Tells one opened project from the next, for what was copied out of it.
    serial: u64,
    /// Effects and movement copied between layers, in order.
    pastes: Vec<Paste>,
    /// Media the person has put in: the preset's URI to the file they picked.
    replaced: std::collections::BTreeMap<String, PathBuf>,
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
    let result = export::run(&scene, &media, gpu.as_ref(), options, audio.as_ref(), None);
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
    // A name of its own: the project being closed removes its soundtrack after
    // this one is written, and a shared name would take the new file with it.
    let path = temp_file("mota-audio", ext);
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
    preview: preview::Preview,
    history: Option<history::History>,
    /// The last frame-arrived count the window was repainted for.
    seen_frames: u64,
    /// Soundtrack copies an undo may still go back to.
    old_sounds: Vec<PathBuf>,
    /// Adapter name, or why effects are off, for the status line.
    gpu_note: String,
    /// The soundtrack under the preview, if the project has one and the machine
    /// has an audio device.
    audio: Option<audio::Preview>,
    /// The sound of the video layers, mixed with the song.
    mix: mix::State,
    /// The image painted last frame. GPUI keys its sprite atlas by image id and
    /// assigns a fresh id to every `RenderImage`, so without dropping the old
    /// one the atlas keeps one full-size texture per frame ever drawn.
    last_image: Option<Arc<RenderImage>>,
    /// The layer the inspector follows, by `Layer::id`.
    selected: Option<u32>,
    /// The rest of the selection, when Shift has added to it.
    also: Vec<u32>,
    /// Layers copied with Ctrl+C. Like `clip`, it outlives the project.
    pub(crate) board: Option<arrange::Board>,
    /// Whether the "paste style" sheet is up, and what was last ticked on it.
    pub(crate) style_open: bool,
    pub(crate) want: am_import::edit::Style,
    /// A drag on the preview, while the button is held.
    pub(crate) drag: Option<arrange::Drag>,
    /// The lines a move in progress has lined up with.
    pub(crate) guides: Vec<arrange::Guide>,
    /// The mouse pointer over the preview: it says what a press there does.
    pub(crate) cursor: gpui::CursorStyle,
    /// Where the preview's picture area was last painted.
    pub(crate) stage: std::rc::Rc<std::cell::RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// Projects opened so far.
    opened: u64,
    /// Effects and movement picked up to put elsewhere, and where from. It
    /// outlives the project, so it can be carried into another.
    clip: Option<(String, Clip)>,
    /// Which shelf the left panel shows, and which tool the right one.
    pub(crate) shelf: ui::library::Shelf,
    pub(crate) tool: ui::inspector::Tool,
    /// What a held button is doing to the timeline.
    pub(crate) gesture: Option<gesture::Gesture>,
    /// Where the timeline was last painted.
    pub(crate) track: gesture::Track,
    pub(crate) thumbs: std::collections::HashMap<String, Arc<RenderImage>>,
    /// Window shortcuts need the root to hold focus.
    root_focus: gpui::FocusHandle,
    /// The export that is running (or just ended), shown as a card.
    pub(crate) export: Option<Arc<export::Progress>>,
    /// The frame count the card was last painted for, so it repaints on change.
    export_seen: u32,
    /// The list of formats to take the project out as is open.
    pub(crate) export_menu: bool,
    /// The part of the project an export is cut to: the serial of the project
    /// it was set in, and the in and out times. Another project ignores it.
    pub(crate) export_range: Option<(u64, f64, f64)>,
    pub(crate) add_menu: bool,
    pub(crate) effect_menu: bool,
    /// The kind the Effect menu is narrowed to; `None` shows them all.
    pub(crate) effect_group: Option<&'static str>,
    /// The Markers panel, and the marker (by its millisecond) being named.
    pub(crate) markers_open: bool,
    pub(crate) marker_editing: Option<i64>,
    pub(crate) marker_focus: gpui::FocusHandle,
    /// The Versions panel, with the versions it lists.
    pub(crate) versions_open: bool,
    pub(crate) version_list: Vec<versions::Version>,
    /// The Variants panel: what a batch will do, the batch under way, and how
    /// the last one ended.
    pub(crate) variants_open: bool,
    pub(crate) variant_plan: variants::Plan,
    pub(crate) variant_run: Option<variants::Run>,
    pub(crate) variant_report: Option<variants::Report>,
    /// Edits at the playhead put keys on what is already animated.
    pub(crate) autokey: bool,
    /// Work finished by a worker thread, picked up by the poll loop.
    job: Arc<Mutex<Option<Result<Work, String>>>>,
    /// The import-from-link sheet, and what has been typed into it.
    pub(crate) url_open: bool,
    pub(crate) url_text: String,
    pub(crate) url_error: Option<String>,
    /// A link being fetched or a file being read, for the progress card.
    pub(crate) importing: Option<project::Importing>,
    url_focus: gpui::FocusHandle,
    /// The new-project sheet: its choices and the fields that take typing.
    pub(crate) blank: project::Blank,
    blank_focus: [gpui::FocusHandle; 4],
    /// The inspector's text field, for the content of a text layer.
    text_focus: gpui::FocusHandle,
    size_focus: gpui::FocusHandle,
    color_focus: gpui::FocusHandle,
    /// One line of feedback after an import or a relink.
    pub(crate) notice: Option<String>,
    /// The keyframe picked on the timeline: its layer, property, and the
    /// normalised time the scene stores it at.
    pub(crate) mark: Option<(u32, Prop, f32)>,
    /// The projects on the first screen.
    pub(crate) projects: Vec<store::Entry>,
    /// The one that is open.
    pub(crate) current: Option<store::Entry>,
    pub(crate) card_thumbs: std::collections::HashMap<PathBuf, Option<Arc<RenderImage>>>,
    /// The project whose remove button was pressed once.
    pub(crate) confirm_remove: Option<PathBuf>,
    /// The open project's library.
    pub(crate) library: Vec<store::Item>,
    pub(crate) library_thumbs: std::collections::HashMap<PathBuf, Option<Arc<RenderImage>>>,
    /// When the last edit that is not on disk yet was made.
    dirty: Option<Instant>,
    saving: Option<std::thread::JoinHandle<Result<(), String>>>,
    gpu: Option<Arc<Gpu>>,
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

/// Where a link is downloaded to: the same name every time, by kind.
pub(crate) fn download_path(url: &str) -> PathBuf {
    let trimmed = url.trim();
    let trimmed = share_package_url(trimmed).unwrap_or_else(|| trimmed.to_string());
    let ext = if trimmed.to_lowercase().contains(".xml") {
        "xml"
    } else {
        "alight"
    };
    std::env::temp_dir().join(format!("mota-import.{ext}"))
}

/// The part of a link worth showing: its host.
fn link_label(url: &str) -> String {
    url.trim()
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .filter(|host| !host.is_empty())
        .unwrap_or("the link")
        .to_string()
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
    let out = download_path(trimmed);
    let output = am_media::quiet("curl")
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
            // Depth is written inside a position keyframe, so the position's
            // diamond stands for both. A second one on top of it would edit
            // only half of the keyframe, which cannot be saved.
            let part_of_position = prop == Prop::Z
                && layer
                    .transform
                    .location
                    .keyframes()
                    .iter()
                    .any(|k| (k.time - kf.time).abs() < 1e-4);
            if part_of_position {
                continue;
            }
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

/// Video is decoded no larger than this for the preview.
const PREVIEW_VIDEO_SIDE: u32 = 1280;

fn state_of(loaded: &Loaded) -> history::State {
    history::State {
        scene: Arc::new(loaded.scene.clone()),
        media: loaded.media.clone(),
        replaced: loaded.replaced.clone(),
        pastes: loaded.pastes.clone(),
        soundtrack: loaded.soundtrack.clone(),
        soundtrack_delay_ms: loaded.soundtrack_delay_ms,
        xml: loaded.xml.clone(),
    }
}

/// The files the person has put in, described for saving.
fn swaps_of(loaded: &Loaded) -> Vec<Swap> {
    swaps_of_parts(&loaded.replaced, &loaded.media)
}

fn swaps_of_parts(
    replaced: &std::collections::BTreeMap<String, PathBuf>,
    media: &MediaStore,
) -> Vec<Swap> {
    replaced
        .iter()
        .filter_map(|(uri, file)| {
            let bytes = media.bytes(uri)?.to_vec();
            // The copy in memory is what is saved; the person's file is only
            // read for its size and length, if it is still there.
            let (dimensions, duration_us) = am_media::describe(file);
            Some(Swap {
                uri: uri.clone(),
                name: file.file_name()?.to_string_lossy().into_owned(),
                mime: mime_of(file).unwrap_or("application/octet-stream").into(),
                bytes,
                dimensions,
                duration_us,
            })
        })
        .collect()
}

/// Takes the channels the clip moves; the rest of the layer stays where it was.
fn paste_motion(
    into: &mut am_core::scene::Transform,
    from: &am_core::scene::Transform,
    clip: &Clip,
) {
    if clip.moves("location") {
        // Depth is written inside the position, so the two travel together.
        into.location = from.location.clone();
        into.z = from.z.clone();
    }
    if clip.moves("z") {
        into.z = from.z.clone();
    }
    if clip.moves("scale") {
        into.scale = from.scale.clone();
    }
    if clip.moves("rotation") {
        into.rotation = from.rotation.clone();
    }
    if clip.moves("anchor") {
        into.anchor = from.anchor.clone();
    }
    if clip.moves("opacity") {
        into.opacity = from.opacity.clone();
    }
    if clip.moves("skew") {
        into.skew = from.skew.clone();
    }
}

/// Moves one keyframe of `prop` from `from` to `to`. False when there is no
/// keyframe at `from` any more.
fn retime_prop(layer: &mut am_core::scene::Layer, prop: Prop, from: f32, to: f32) -> bool {
    use am_core::keyframe::retime;
    let moved = match prop {
        Prop::Location => {
            if let Some(k) = layer.transform.z.keyframes_mut() {
                retime(k, from, to);
            }
            layer
                .transform
                .location
                .keyframes_mut()
                .map(|k| retime(k, from, to))
        }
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
        Prop::Location => {
            if let Some(k) = layer.transform.z.keyframes_mut() {
                remove(k, at, tolerance);
            }
            layer
                .transform
                .location
                .keyframes_mut()
                .map(|k| remove(k, at, tolerance))
        }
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
        let gpu = gpu.map(Arc::new);

        let mut player = Self {
            loaded: None,
            playhead_ms: 0.0,
            playing: false,
            last_tick: None,
            error: None,
            preview: {
                let mut preview = preview::Preview::new(gpu.clone());
                if let Some(quality) = store::setting("preview")
                    .as_deref()
                    .and_then(preview::Quality::from_key)
                {
                    preview.set_quality(quality);
                }
                preview
            },
            projects: Vec::new(),
            current: None,
            card_thumbs: Default::default(),
            confirm_remove: None,
            library: Vec::new(),
            library_thumbs: Default::default(),
            dirty: None,
            saving: None,
            gpu,
            history: None,
            seen_frames: 0,
            old_sounds: Vec::new(),
            gpu_note,
            audio: None,
            mix: Default::default(),
            last_image: None,
            selected: None,
            also: Vec::new(),
            board: None,
            style_open: false,
            want: am_import::edit::Style {
                effects: true,
                ..Default::default()
            },
            drag: None,
            guides: Vec::new(),
            cursor: gpui::CursorStyle::Arrow,
            stage: Default::default(),
            opened: 0,
            clip: None,
            shelf: Default::default(),
            tool: Default::default(),
            gesture: None,
            track: Default::default(),
            thumbs: Default::default(),
            root_focus: cx.focus_handle(),
            export: None,
            export_seen: 0,
            export_menu: false,
            export_range: None,
            add_menu: false,
            effect_menu: false,
            effect_group: None,
            markers_open: false,
            marker_editing: None,
            marker_focus: cx.focus_handle(),
            versions_open: false,
            version_list: Vec::new(),
            variants_open: false,
            variant_plan: variants::Plan::default(),
            variant_run: None,
            variant_report: None,
            autokey: false,
            job: Arc::new(Mutex::new(None)),
            // `MOTA_SHEET=1` opens the import sheet at launch: a way to see it
            // without a pointer, and to prove it paints.
            url_open: std::env::var("MOTA_SHEET").is_ok(),
            url_text: String::new(),
            url_error: None,
            importing: None,
            url_focus: cx.focus_handle(),
            // `MOTA_NEW=1` opens the new-project sheet at launch, like `MOTA_SHEET`.
            blank: project::Blank {
                open: std::env::var("MOTA_NEW").is_ok(),
                ..Default::default()
            },
            blank_focus: [
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
            ],
            text_focus: cx.focus_handle(),
            size_focus: cx.focus_handle(),
            color_focus: cx.focus_handle(),
            notice: None,
            mark: None,
        };
        player.start_polling(cx);
        player.adopt_last_download();
        player.refresh_projects();
        if let Some(p) = source {
            player.begin_import(p);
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
                .timer(Duration::from_millis(30))
                .await;
            let alive = this
                .update(cx, |this, cx| {
                    let drawn = this.preview.revision();
                    let fresh = std::mem::replace(&mut this.seen_frames, drawn) != drawn;
                    let saved = this.autosave();
                    let exporting = this.poll_export();
                    let mixed = this.tick_mix();
                    let importing = this.importing.is_some();
                    if this.poll_job() || fresh || saved || exporting || mixed || importing {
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

    /// True when the export card has something new to show.
    fn poll_export(&mut self) -> bool {
        let Some(progress) = &self.export else {
            return false;
        };
        if progress.outcome() == Some(export::Outcome::Cancelled) {
            self.export = None;
            return true;
        }
        let done = progress.done.load(std::sync::atomic::Ordering::Relaxed);
        std::mem::replace(&mut self.export_seen, done) != done
    }

    fn poll_job(&mut self) -> bool {
        let job = self.job.lock().ok().and_then(|mut slot| slot.take());
        let Some(job) = job else { return false };
        match job {
            Ok(Work::Load(path)) => self.begin_import(path),
            Ok(Work::Opened(opened)) => self.finish_import(*opened),
            Ok(Work::Add(paths)) => self.drop_files(&paths, None),
            Ok(Work::AddLayer(paths)) => {
                let at_ms = self.playhead_ms as i64;
                self.drop_files(&paths, Some(library::Onto::New { at_ms }));
            }
            Ok(Work::Replace(uri, path)) => self.replace_media(&uri, &path),
            Ok(Work::VariantFiles(files)) => self.add_variant_files(files),
            Ok(Work::VariantFolder(folder)) => self.variant_plan.folder = Some(folder),
            Ok(Work::SaveClip(path)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.notice = Some(match self.save_clip(&path) {
                    Ok(()) => format!("saved preset {name}"),
                    Err(e) => e,
                });
            }
            Ok(Work::LoadClip(path)) => self.load_clip(&path),
            Ok(Work::Save(path)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.notice = Some(match self.save(&path) {
                    Ok(()) => format!("saved {name}"),
                    Err(e) => e,
                });
            }
            Ok(Work::Font(path, bytes)) => self.take_font(&path, bytes),
            Ok(Work::FramePng(path)) => {
                self.notice = Some(format!(
                    "saved the frame as {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
            Ok(Work::Written(what, path)) => {
                self.notice = Some(format!(
                    "saved {what} as {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
            Ok(Work::Exported(frames, path)) => {
                self.notice = Some(format!(
                    "wrote {frames} frames to {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
                self.variant_step(Ok(()));
            }
            Err(message) if self.variant_run.is_some() && message.starts_with("export ") => {
                self.notice = Some(message.clone());
                self.variant_step(Err(message));
            }
            Err(message) => {
                self.importing = None;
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
        self.notice = None;
        let target = download_path(&url);
        // A leftover from an earlier link would otherwise read as progress.
        let _ = std::fs::remove_file(&target);
        self.importing = Some(project::Importing::new(
            project::ImportStep::Download,
            link_label(&url),
            Some(target),
        ));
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

    /// Opens the Export menu.
    pub(crate) fn begin_export(&mut self) {
        if self.loaded.is_none() {
            self.notice = Some("nothing to export".into());
            return;
        }
        self.export_menu = true;
    }

    /// Takes the project out as `format`, asking where to put it.
    pub(crate) fn export_as(&mut self, format: export::Format) {
        use export::Format;
        self.export_menu = false;
        match format {
            Format::Png => self.begin_frame_png(),
            Format::Mp3 => self.begin_export_sound(),
            Format::Xml => self.begin_export_xml(),
            video => self.begin_export_video(video),
        }
    }

    /// The scene's XML, as it is now, to a file of the person's choosing.
    fn begin_export_xml(&mut self) {
        let Some(loaded) = &self.loaded else { return };
        let xml = match Self::xml_now(loaded) {
            Ok(xml) => xml,
            Err(e) => {
                self.notice = Some(e.to_string());
                return;
            }
        };
        let suggested = format!("{}.xml", self.file_stem_for(&loaded.source));
        let job = self.job.clone();
        self.notice = Some("choosing where to save...".into());
        std::thread::spawn(move || {
            let outcome = match rfd::FileDialog::new()
                .set_file_name(&suggested)
                .add_filter("project XML", &["xml"])
                .save_file()
            {
                None => Err("not saved".into()),
                Some(out) => {
                    let out = export::named_for(&out, export::Format::Xml);
                    std::fs::write(&out, xml)
                        .map(|()| Work::Written("the project XML".into(), out.clone()))
                        .map_err(|e| format!("could not save: {e}"))
                }
            };
            if let Ok(mut slot) = job.lock() {
                *slot = Some(outcome);
            }
        });
    }

    /// Only the sound, as an mp3: what the videos say, mixed with the song.
    fn begin_export_sound(&mut self) {
        let Some((sound, delay_ms)) = self.export_sound() else {
            self.notice = Some("there is no sound in this project".into());
            return;
        };
        let Some(loaded) = &self.loaded else { return };
        let total_ms = loaded.scene.total_time_ms;
        let suggested = format!("{}.mp3", self.file_stem_for(&loaded.source));
        // A copy, so opening another project cannot take it away mid-way.
        let ext = sound.extension().and_then(|e| e.to_str()).unwrap_or("wav");
        let copy = temp_file("mota-sound", ext);
        if std::fs::copy(&sound, &copy).is_err() {
            self.notice = Some("could not read the sound".into());
            return;
        }
        let job = self.job.clone();
        self.notice = Some("choosing where to save...".into());
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_file_name(&suggested)
                .add_filter("MP3", &["mp3"])
                .save_file();
            let outcome = match picked {
                None => Err("not saved".into()),
                Some(out) => {
                    let out = export::named_for(&out, export::Format::Mp3);
                    export::write_mp3(&copy, delay_ms, total_ms, &out)
                        .map(|()| Work::Written("the sound".into(), out.clone()))
                }
            };
            let _ = std::fs::remove_file(&copy);
            if let Ok(mut slot) = job.lock() {
                *slot = Some(outcome);
            }
        });
    }

    /// Renders the project to a video or an animated picture, on a worker
    /// thread.
    ///
    /// The worker gets a copy of the scene and media as they are now, so what
    /// was replaced and retyped is what comes out.
    fn begin_export_video(&mut self, format: export::Format) {
        self.begin_export_video_to(format, None);
    }

    /// As `begin_export_video`, to a file already named when `to` is given,
    /// with no dialog.
    pub(crate) fn begin_export_video_to(&mut self, format: export::Format, to: Option<PathBuf>) {
        if self
            .export
            .as_ref()
            .is_some_and(|p| p.outcome().is_none())
        {
            self.notice = Some("an export is already running".into());
            return;
        }
        if self.loaded.is_none() {
            self.notice = Some("nothing to export".into());
            return;
        }
        let sound = self.export_sound();
        let Some(loaded) = &self.loaded else {
            return;
        };
        let source = loaded.source.clone();
        let scene = loaded.scene.clone();
        let mut media = loaded.media.snapshot();
        media.set_video_side(None);
        // A copy, so opening another project cannot delete it mid-export.
        let audio = sound.and_then(|(path, delay_ms)| {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("m4a");
            let copy = temp_file("mota-export", ext);
            std::fs::copy(&path, &copy).ok()?;
            Some(export::Audio {
                path: copy,
                delay_ms,
            })
        });
        let window = self.export_window();
        let suggested = format!("{}.{}", self.file_stem_for(&source), format.ext());
        let job = self.job.clone();
        let progress = export::Progress::new();
        self.export = Some(progress.clone());
        self.export_seen = 0;
        // The box in the middle says what is going on; nothing behind it needs
        // the processor for a preview nobody can see.
        self.notice = None;
        self.playing = false;
        self.last_tick = None;
        std::thread::spawn(move || {
            // A save dialog on the UI thread freezes the window while Explorer
            // is open, so it runs here with the rest of the work.
            // `MOTA_EXPORT_FILE` names the file up front: a way to run an
            // export without a pointer, and to prove the progress card paints.
            let picked = to
                .or_else(|| std::env::var_os("MOTA_EXPORT_FILE").map(PathBuf::from))
                .or_else(|| {
                    rfd::FileDialog::new()
                        .set_file_name(&suggested)
                        .add_filter(format.label(), &[format.ext()])
                        .save_file()
                });
            let picked = picked.map(|out| export::named_for(&out, format));
            let Some(out) = picked else {
                progress.finish(export::Outcome::Cancelled);
                if let Some(audio) = &audio {
                    let _ = std::fs::remove_file(&audio.path);
                }
                if let Ok(mut slot) = job.lock() {
                    *slot = Some(Err("export cancelled".into()));
                }
                return;
            };
            let options = export::Options {
                out: out.to_string_lossy().to_string(),
                fps: None,
                long_side: None,
                from_ms: window.map(|(from, _)| from),
                to_ms: window.map(|(_, to)| to),
            };
            let gpu = Gpu::new();
            let result = export::run(
                &scene,
                &media,
                gpu.as_ref(),
                &options,
                audio.as_ref(),
                Some(&progress),
            );
            if let Some(audio) = &audio {
                let _ = std::fs::remove_file(&audio.path);
            }
            let name = out
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let outcome = match &result {
                Ok(_) => export::Outcome::Saved(name),
                Err(e) if e == "cancelled" => export::Outcome::Cancelled,
                Err(e) => export::Outcome::Failed(e.clone()),
            };
            let job_result = match result {
                Ok(frames) => Ok(Work::Exported(frames, out.clone())),
                Err(e) if e == "cancelled" => Err("export cancelled".into()),
                Err(error) => Err(format!("export failed: {error}")),
            };
            progress.finish(outcome);
            if let Ok(mut slot) = job.lock() {
                *slot = Some(job_result);
            }
        });
    }

    /// Light, Normal, Sharp, and round again; kept for next time.
    pub(crate) fn cycle_preview_quality(&mut self) {
        let next = self.preview.quality().next();
        self.preview.set_quality(next);
        let _ = store::set_setting("preview", next.key());
        self.notice = Some(format!("preview: {}", next.label().to_lowercase()));
    }

    /// The frame under the playhead, at the scene's own size, as a PNG.
    pub(crate) fn begin_frame_png(&mut self) {
        let Some(loaded) = &self.loaded else {
            self.notice = Some("nothing to save".into());
            return;
        };
        let scene = loaded.scene.clone();
        let mut media = loaded.media.snapshot();
        media.set_video_side(None);
        let at_ms = self.playhead_ms;
        let frame_no = (at_ms / self.frame_step_ms().max(0.001)).round() as u64;
        let suggested = format!("{}-frame-{frame_no}.png", self.file_stem_for(&loaded.source));
        let job = self.job.clone();
        self.notice = Some("saving the frame...".into());
        std::thread::spawn(move || {
            // `MOTA_PNG_FILE` names the file up front, like `MOTA_EXPORT_FILE`.
            let picked = std::env::var_os("MOTA_PNG_FILE")
                .map(PathBuf::from)
                .or_else(|| {
                    rfd::FileDialog::new()
                        .set_file_name(&suggested)
                        .add_filter("picture", &["png"])
                        .save_file()
                });
            let outcome = match picked {
                None => Err("frame not saved".into()),
                Some(out) => {
                    let (w, h) = (scene.width.round().max(1.0) as u32, scene.height.round().max(1.0) as u32);
                    let gpu = Gpu::new();
                    let frame = raster::render_sized(&scene, at_ms, gpu.as_ref(), Some(&media), w, h);
                    image::save_buffer(
                        &out,
                        &straight(&frame),
                        frame.width,
                        frame.height,
                        image::ColorType::Rgba8,
                    )
                    .map(|_| Work::FramePng(out.clone()))
                    .map_err(|e| format!("could not save the frame: {e}"))
                }
            };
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
        self.preview.redraw();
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

    /// Picks up fonts installed since the project was opened.
    pub(crate) fn refresh_fonts(&mut self) {
        crate::raster::refresh_fonts();
        self.preview.redraw();
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        loaded.missing_fonts = missing_fonts_in(&loaded.scene);
        self.notice = Some(if loaded.missing_fonts.is_empty() {
            "fonts refreshed: every font now resolves".into()
        } else {
            format!(
                "fonts refreshed, still missing: {}",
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

    /// Keeps the editor's state as an undo step if it changed, and hands the
    /// preview the new one to draw. `typing` folds keystrokes together.
    pub(crate) fn commit(&mut self, typing: bool) {
        let (Some(loaded), Some(history)) = (&self.loaded, &mut self.history) else {
            return;
        };
        if !history.differs(
            &loaded.scene,
            &loaded.media,
            &loaded.replaced,
            loaded.pastes.len(),
            &loaded.xml,
        ) {
            return;
        }
        history.record(state_of(loaded), typing);
        self.dirty = Some(Instant::now());
        let now = history.now();
        self.preview.show(now.scene.clone(), now.media.clone());
    }

    pub(crate) fn undo(&mut self) {
        self.commit(false);
        match self.history.as_mut().and_then(history::History::undo) {
            Some(state) => {
                self.restore(state);
                self.notice = Some("undone".into());
            }
            None => self.notice = Some("nothing to undo".into()),
        }
    }

    pub(crate) fn redo(&mut self) {
        self.commit(false);
        match self.history.as_mut().and_then(history::History::redo) {
            Some(state) => {
                self.restore(state);
                self.notice = Some("redone".into());
            }
            None => self.notice = Some("nothing to redo".into()),
        }
    }

    fn restore(&mut self, state: history::State) {
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        self.dirty = Some(Instant::now());
        let sound_changed = loaded.soundtrack != state.soundtrack;
        self.preview.show(state.scene.clone(), state.media.clone());
        loaded.scene = (*state.scene).clone();
        loaded.media = state.media;
        loaded.replaced = state.replaced;
        loaded.pastes = state.pastes;
        loaded.xml = state.xml;
        loaded.missing_fonts = missing_fonts_in(&loaded.scene);
        loaded.soundtrack_delay_ms = state.soundtrack_delay_ms;
        if let Some(path) = std::mem::replace(&mut loaded.soundtrack, state.soundtrack) {
            if sound_changed {
                self.old_sounds.push(path);
            }
        }
        if sound_changed {
            self.audio = None;
            if std::env::var_os("MOTA_NO_AUDIO").is_none() {
                self.audio = loaded
                    .soundtrack
                    .clone()
                    .and_then(|path| audio::Preview::open(path).ok());
            }
        }
        self.thumbs.clear();
        self.mark = None;
    }

    /// Picks up the selected layer's effects and movement.
    pub(crate) fn copy_style(&mut self) {
        let (Some(loaded), Some(id)) = (&self.loaded, self.selected) else {
            return;
        };
        let name = loaded
            .scene
            .all_layers()
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.label.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| format!("layer {id}"));
        match copy_clip(&loaded.xml, &loaded.scene, &loaded.pastes, id) {
            Ok(clip) if clip.has_motion() || clip.effect_count() > 0 => {
                self.notice = Some(format!("copied from {name}"));
                self.clip = Some((name, clip));
            }
            Ok(_) => self.notice = Some(format!("{name} has no effects or movement")),
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    /// Puts a loaded preset onto every selected layer.
    pub(crate) fn paste_style(&mut self, motion: bool, effects: bool) {
        let ids = self.selection();
        let (Some(loaded), Some((_, clip))) = (self.loaded.as_mut(), self.clip.as_ref()) else {
            return;
        };
        let (transform, applied) = match clip.values() {
            Ok(values) => values,
            Err(e) => {
                self.notice = Some(e.to_string());
                return;
            }
        };
        let mut done = 0;
        for id in ids {
            let Some(layer) = layer_mut(&mut loaded.scene.layers, id) else {
                continue;
            };
            if motion {
                paste_motion(&mut layer.transform, &transform, clip);
            }
            if effects && !applied.is_empty() {
                layer.effects = applied.clone();
            }
            loaded.pastes.push(Paste {
                to: id,
                clip: clip.clone(),
                motion,
                effects,
            });
            done += 1;
        }
        self.mark = None;
        self.notice = Some(if done == 0 {
            "select a layer to apply it to".into()
        } else {
            "applied".into()
        });
    }

    /// Keeps the selected layer's effects and movement as a preset file.
    pub(crate) fn begin_save_preset(&mut self) {
        let before = self.clip.take();
        self.copy_style();
        if self.clip.is_some() {
            self.begin_save_clip();
        } else {
            self.clip = before;
        }
    }

    /// Asks where to keep the copied effects and movement.
    pub(crate) fn begin_save_clip(&mut self) {
        let job = self.job.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_file_name("preset.motapreset")
                .add_filter("Mota preset", &["motapreset"])
                .save_file();
            if let Ok(mut slot) = job.lock() {
                *slot = Some(match picked {
                    Some(path) => Ok(Work::SaveClip(path)),
                    None => Err("preset not saved".into()),
                });
            }
        });
    }

    pub(crate) fn begin_load_clip(&mut self) {
        let job = self.job.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .add_filter("Mota preset", &["motapreset"])
                .pick_file();
            if let Ok(mut slot) = job.lock() {
                *slot = Some(match picked {
                    Some(path) => Ok(Work::LoadClip(path)),
                    None => Err("no preset picked".into()),
                });
            }
        });
    }

    fn save_clip(&mut self, path: &std::path::Path) -> Result<(), String> {
        let (_, clip) = self.clip.as_ref().ok_or("nothing copied")?;
        let xml = clip.to_xml().map_err(|e| e.to_string())?;
        std::fs::write(path, xml).map_err(|e| format!("could not save: {e}"))
    }

    fn load_clip(&mut self, path: &std::path::Path) {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let clip = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|xml| Clip::from_xml(&xml).map_err(|e| e.to_string()));
        match clip {
            Ok(clip) => {
                self.notice = Some(format!("loaded preset {name}"));
                self.clip = Some((name, clip));
            }
            Err(e) => self.notice = Some(e),
        }
    }

    /// Asks where to save the project, on a worker thread.
    /// What to call a file made from this project.
    fn file_stem_for(&self, source: &std::path::Path) -> String {
        let name = match &self.current {
            Some(entry) => entry.meta.name.clone(),
            None => source
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let clean: String = name
            .chars()
            .filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control())
            .collect();
        match clean.trim().trim_end_matches("-mota") {
            "" => "project".into(),
            stem => stem.to_string(),
        }
    }

    pub(crate) fn begin_save(&mut self) {
        let Some(loaded) = &self.loaded else {
            self.notice = Some("nothing to save".into());
            return;
        };
        let stem = self.file_stem_for(&loaded.source);
        let job = self.job.clone();
        self.notice = Some("choosing where to save...".into());
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_file_name(format!("{stem}-mota.alight"))
                .add_filter("Alight Motion project", &["alight"])
                .save_file();
            if let Ok(mut slot) = job.lock() {
                *slot = Some(match picked {
                    Some(path) => Ok(Work::Save(path)),
                    None => Err("not saved".into()),
                });
            }
        });
    }

    fn save(&mut self, path: &std::path::Path) -> Result<(), String> {
        let loaded = self.loaded.as_ref().ok_or("nothing to save")?;
        let swaps = swaps_of(loaded);
        let project = build_project(&loaded.xml, &loaded.scene, &swaps, &loaded.pastes, |uri| {
            loaded.media.bytes(uri)
        })
        .map_err(|e| e.to_string())?;
        let bytes = write_package(&loaded.xml_name, &project).map_err(|e| e.to_string())?;
        // Written beside and moved into place, so a failure half way leaves the
        // previous save as it was.
        let part = path.with_extension("alight.part");
        std::fs::write(&part, bytes)
            .and_then(|()| std::fs::rename(&part, path))
            .map_err(|e| format!("could not save: {e}"))
    }

    /// Asks for a file to put in one media slot, on a worker thread.
    pub(crate) fn begin_replace(&mut self, uri: String, kind: slots::SlotKind) {
        let job = self.job.clone();
        self.notice = Some("choosing a file...".into());
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new();
            let dialog = match kind {
                slots::SlotKind::Audio => {
                    dialog.add_filter("audio or video", &["mp3", "m4a", "aac", "wav", "mp4"])
                }
                _ => dialog.add_filter(
                    "photo or video",
                    &[
                        "png", "jpg", "jpeg", "webp", "gif", "bmp", "mp4", "mov", "m4v", "webm", "mkv",
                    ],
                ),
            };
            if let Ok(mut slot) = job.lock() {
                *slot = Some(match dialog.pick_file() {
                    Some(path) => Ok(Work::Replace(uri, path)),
                    None => Err("nothing picked".into()),
                });
            }
        });
    }

    /// Replaces whatever a layer is filled with.
    pub(crate) fn begin_relink(&mut self, layer_id: u32) {
        let uri = self.loaded.as_ref().and_then(|l| {
            l.scene
                .all_layers()
                .into_iter()
                .find(|layer| layer.id == layer_id)
                .and_then(media_uri_of)
        });
        match uri {
            Some(uri) => self.begin_replace(uri, slots::SlotKind::Photo),
            None => self.notice = Some("this layer has no media to replace".into()),
        }
    }

    fn replace_media(&mut self, uri: &str, path: &std::path::Path) {
        self.put_media(uri, path, true);
    }

    /// Puts this file where the media of `uri` was. `keep` also adds it to the
    /// library and says so; a batch does neither. False when it did not go in.
    pub(crate) fn put_media(&mut self, uri: &str, path: &std::path::Path, keep: bool) -> bool {
        let Some(loaded) = self.loaded.as_mut() else {
            return false;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.notice = Some(format!("could not read {name}: {e}"));
                return false;
            }
        };
        let is_sound = loaded.scene.audio.iter().any(|clip| clip.src == uri);
        let mut next = loaded.media.snapshot();
        if !next.replace(uri, mime_of(path), bytes) {
            self.notice = Some("that slot cannot take a file".into());
            return false;
        }
        // The old store stays in the history; its decoded frames need not.
        std::mem::replace(&mut loaded.media, Arc::new(next)).trim();
        loaded.replaced.insert(uri.to_string(), path.to_path_buf());
        self.thumbs.remove(uri);
        if keep {
            self.add_to_library(&[path.to_path_buf()]);
            self.notice = Some(format!("put in {}", ui::shorten(&name, 22)));
        }
        if is_sound {
            self.reload_soundtrack(uri, path);
        }
        true
    }

    /// The preview and the export both read the sound from a file of our own,
    /// so the person can move or delete theirs.
    fn reload_soundtrack(&mut self, uri: &str, path: &std::path::Path) {
        self.audio = None;
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        let Some(clip) = loaded.scene.audio.iter().find(|clip| clip.src == uri) else {
            return;
        };
        loaded.soundtrack_delay_ms = clip.start_time;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("m4a");
        let copy = temp_file("mota-audio", ext);
        if let Err(e) = std::fs::copy(path, &copy) {
            self.notice = Some(format!("could not copy the sound: {e}"));
            return;
        }
        self.old_sounds.extend(loaded.soundtrack.replace(copy.clone()));
        if std::env::var_os("MOTA_NO_AUDIO").is_none() {
            match audio::Preview::open(copy) {
                Ok(preview) => self.audio = Some(preview),
                Err(reason) => {
                    self.notice = Some(format!("in the export, but no preview: {reason}"))
                }
            }
        }
    }

    /// Selects a slot's layer and shows the moment it is on screen.
    pub(crate) fn show_slot(&mut self, layer: Option<u32>, at_ms: i64) {
        if let Some(id) = layer {
            self.select(id);
        }
        self.playing = false;
        self.playhead_ms = (at_ms as f64 + 300.0).min(self.duration_ms());
    }

    /// Small pictures for the media list, decoded once each.
    pub(crate) fn make_thumbnails(&mut self) {
        let Some(loaded) = &self.loaded else { return };
        for slot in slots::media_slots(&loaded.scene, &loaded.media) {
            if !slot.filled || slot.kind == slots::SlotKind::Audio {
                continue;
            }
            if self.thumbs.contains_key(&slot.uri) {
                continue;
            }
            let picture = loaded
                .media
                .video_frame(&slot.uri, 0.0)
                .or_else(|| loaded.media.image(&slot.uri));
            if let Some(picture) = picture {
                self.thumbs.insert(slot.uri, thumbnail(&picture));
            }
        }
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
        self.select(mark.layer);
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

    fn load(&mut self, path: &std::path::Path) {
        self.take_loaded(path, read_loaded(path));
    }

    /// Takes what `read_loaded` made as the open project.
    pub(crate) fn take_loaded(&mut self, path: &std::path::Path, result: Result<Loaded, String>) {
        match result {
            Ok(mut loaded) => {
                self.opened += 1;
                loaded.serial = self.opened;
                self.drag = None;
                self.style_open = false;
                self.also.clear();
                for font in &loaded.missing_fonts {
                    println!("missing font: {font}  (am-cli fonts get \"{font}\")");
                }
                for (id, layers) in support::unhandled(&loaded.scene) {
                    println!("effect not supported: {id}  ({layers} layers)");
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
                self.mix.forget();
                if let Some(old) = self.loaded.take() {
                    for path in old.soundtrack.into_iter().chain(self.old_sounds.drain(..)) {
                        let _ = std::fs::remove_file(path);
                    }
                }
                self.history = Some(history::History::new(state_of(&loaded)));
                self.preview.forget();
                self.preview.show(
                    Arc::new(loaded.scene.clone()),
                    loaded.media.clone(),
                );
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
                self.selected = ui::flatten(&loaded.scene.layers).first().map(|(_, l)| l.id);
                // Empty slots are the first thing to deal with.
                self.shelf = if slots::media_slots(&loaded.scene, &loaded.media)
                    .iter()
                    .any(|slot| !slot.filled)
                {
                    ui::library::Shelf::Project
                } else {
                    Default::default()
                };
                self.gesture = None;
                self.thumbs.clear();
                self.loaded = Some(loaded);
                self.playhead_ms = 0.0;
                // A project opens paused, on its first frame; play is the person's call.
                self.playing = false;
                self.last_tick = None;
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
        self.select(ids[next]);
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
fn mime_of(path: &std::path::Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "wav" => "audio/wav",
        _ => return None,
    })
}

/// Reads a project file into what the editor holds. Touches no UI state, so a
/// worker thread can do it while the screen keeps moving.
fn read_loaded(path: &std::path::Path) -> Result<Loaded, String> {
        let is_xml = path.extension().and_then(|e| e.to_str()) == Some("xml");
        if is_xml {
            std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|xml| {
                    let scene = parse_scene(&xml).map_err(|e| e.to_string())?;
                    Ok((xml, scene))
                })
                .map(|(xml, scene)| {
                    let missing_fonts = missing_fonts_in(&scene);
                    Loaded {
                        scene,
                        source: path.to_path_buf(),
                        // A bare XML has no package to take bytes from, so media
                        // layers fall back to their placeholder tint.
                        missing_media: 0,
                        media: Arc::new(MediaStore::new()),
                        missing_fonts,
                        soundtrack: None,
                        soundtrack_delay_ms: 0,
                        replaced: Default::default(),
                        xml: Arc::new(xml),
                        serial: 0,
                        xml_name: path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        pastes: Vec::new(),
                    }
                })
        } else {
            open_package(&path.to_string_lossy())
                .map(|pkg| {
                    let mut media = media_store_for(&pkg);
                    media.set_video_side(Some(PREVIEW_VIDEO_SIDE));
                    // A preset may point at font bytes it carries
                    // (`am-internal:///<sha1>`) instead of a Google family;
                    // those have to be in the store before the missing list is
                    // worked out, or a font that is right there reads as absent.
                    install_package_fonts(&pkg);
                    let missing_fonts = missing_fonts_in(&pkg.scene);
                    let sound = audio_temp_for(&pkg.scene, &pkg);
                    let soundtrack_delay_ms = sound.as_ref().map_or(0, |a| a.delay_ms);
                    let soundtrack = sound.map(|a| a.path);
                    Loaded {
                        scene: pkg.scene,
                        source: path.to_path_buf(),
                        missing_media: pkg.missing.len(),
                        media: Arc::new(media),
                        missing_fonts,
                        soundtrack,
                        soundtrack_delay_ms,
                        replaced: Default::default(),
                        xml: Arc::new(pkg.xml),
                        serial: 0,
                        xml_name: pkg.xml_name,
                        pastes: Vec::new(),
                    }
                })
                .map_err(|e| e.to_string())
        }
}

/// A temp file nobody else is using.
fn temp_file(stem: &str, ext: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("{stem}-{}-{n}.{ext}", std::process::id()))
}

/// The middle square of a picture, 88 pixels a side, in GPUI's BGRA order.
fn thumbnail(picture: &am_media::Image) -> Arc<RenderImage> {
    const SIDE: u32 = 88;
    let crop = picture.width.min(picture.height).max(1);
    let (left, top) = (
        (picture.width - crop) / 2,
        (picture.height.max(1) - crop) / 2,
    );
    let buffer = image::RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let sx = left + x * crop / SIDE;
        let sy = top + y * crop / SIDE;
        let at = ((sy * picture.width + sx) * 4) as usize;
        let px = &picture.rgba[at..at + 4];
        image::Rgba([px[2], px[1], px[0], px[3]])
    });
    Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// The frame's pixels as a picture file wants them. The canvas is premultiplied;
/// over an opaque background nothing changes, and over a see-through one the
/// colour has to be divided by its coverage or the edges come out dark.
fn straight(frame: &Frame) -> Vec<u8> {
    let mut out = frame.data.clone();
    for px in out.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    out
}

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
        let unread = support::unhandled(&l.scene).len();
        if unread > 0 {
            missing.push_str(&format!("  ·  {unread} effects not supported"));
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

/// A windowed program has no console. When it was started from one (`cargo
/// run`, or `Mota.exe --export` typed in a terminal) its messages go there.
fn attach_to_parent_console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(process: u32) -> i32;
        }
        const PARENT: u32 = u32::MAX;
        // SAFETY: takes no pointers; failing just means there is no console.
        unsafe {
            AttachConsole(PARENT);
        }
    }
}

/// Started by double-click there is nowhere to see a crash, so it is also
/// written beside the projects.
fn log_crashes() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = store::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("crash.log"), format!("{info}\n"));
        before(info);
    }));
}

fn main() {
    attach_to_parent_console();
    log_crashes();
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

    Application::new().with_assets(ui::icons::Assets).run(move |cx: &mut App| {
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
                let closing = player.clone();
                window.on_window_should_close(cx, move |_, cx| {
                    closing.update(cx, |player, _| player.finish());
                    true
                });
                player
            },
        )
        .unwrap();
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_saved_frame_is_straight_colour_not_premultiplied() {
        let mut frame = Frame::new(3, 1);
        // Opaque stays as it is, empty stays empty, half-covered is brightened back.
        frame.data = vec![10, 20, 30, 255, 0, 0, 0, 0, 50, 100, 0, 128];
        let out = straight(&frame);
        assert_eq!(&out[..8], &frame.data[..8]);
        assert_eq!(&out[8..], &[100, 199, 0, 128]);
    }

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

    /// Opening a second project removes the first one's soundtrack after the
    /// new one has been unpacked, so the two must never be the same file.
    #[test]
    fn each_loaded_soundtrack_gets_its_own_file() {
        let scene = parse_scene(
            r##"<scene width="10" height="10" totalTime="1000" fps="30">
  <media uri="amproj:song.mp4" filename="song.mp4" sig="ABC"/>
  <audio id="1" startTime="0" endTime="1000" src="amproj:song.mp4"/>
</scene>"##,
        )
        .expect("parses");
        let pkg = am_import::Package {
            scene,
            xml: String::new(),
            xml_name: String::new(),
            media: [("ABC".to_string(), b"not really a song".to_vec())].into(),
            missing: Vec::new(),
            entries: Vec::new(),
        };
        let first = audio_temp_for(&pkg.scene, &pkg).expect("unpacks").path;
        let second = audio_temp_for(&pkg.scene, &pkg).expect("unpacks").path;
        assert_ne!(first, second);
        std::fs::remove_file(&first).unwrap();
        assert!(second.exists(), "closing the first keeps the second");
        std::fs::remove_file(&second).unwrap();
    }
}
