//! Keeping projects: a file opened once becomes a project of Mota's own, every
//! edit is saved into it on its own, and it is on the first screen next time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_core::scene::Scene;
use am_import::save::{build_project, write_package, Paste, Project};
use am_import::{open_package_bytes, parse_scene};
use am_media::MediaStore;
use am_render::Gpu;

use crate::store::{self, Entry, Meta};
use crate::{media_store_for, raster, swaps_of_parts, Player};

/// Quiet time after an edit before it is written.
const SETTLE: Duration = Duration::from_millis(1200);
/// Long side of a project's thumbnail.
const THUMB_SIDE: f32 = 360.0;

/// Everything saving needs, copied out so that a worker can do it.
struct SaveJob {
    xml: Arc<String>,
    scene: Scene,
    media: MediaStore,
    replaced: BTreeMap<String, PathBuf>,
    pastes: Vec<Paste>,
    xml_name: String,
    entry: Entry,
}

impl SaveJob {
    fn run(mut self, gpu: Option<&Gpu>) -> Result<(), String> {
        let swaps = swaps_of_parts(&self.replaced, &self.media);
        let project = build_project(&self.xml, &self.scene, &swaps, &self.pastes, |uri| {
            self.media.bytes(uri)
        })
        .map_err(|e| e.to_string())?;
        let package = write_package(&self.xml_name, &project).map_err(|e| e.to_string())?;
        store::write_whole(&self.entry.project(), &package).map_err(|e| e.to_string())?;
        keep_in_library(&self.entry, &project);
        describe(&mut self.entry.meta, &self.scene);
        self.entry.meta.used = store::now_ms();
        self.entry.write_meta().map_err(|e| e.to_string())?;
        draw_thumbnail(&self.entry, &self.scene, &self.media, gpu);
        Ok(())
    }
}

fn describe(meta: &mut Meta, scene: &Scene) {
    meta.width = scene.width as u32;
    meta.height = scene.height as u32;
    meta.duration_ms = scene.total_time_ms;
    meta.layers = scene.all_layers().len();
}

/// Every photo, video and sound a project holds stays in its library, so one
/// taken out of the timeline can be put back.
fn keep_in_library(entry: &Entry, project: &Project) {
    for file in &project.files {
        if store::Kind::of(&file.name).is_some() {
            if let Err(e) = store::add_to_library(&entry.library(), &file.name, &file.bytes) {
                eprintln!("library: {}: {e}", file.name);
            }
        }
    }
}

/// A frame a third of the way in, for the project page.
fn draw_thumbnail(entry: &Entry, scene: &Scene, media: &MediaStore, gpu: Option<&Gpu>) {
    let scale = THUMB_SIDE / scene.width.max(scene.height).max(1.0);
    let (w, h) = (
        (scene.width * scale).round().max(1.0) as u32,
        (scene.height * scale).round().max(1.0) as u32,
    );
    let at = scene.total_time_ms as f64 * 0.35;
    let frame = raster::render_sized(scene, at, gpu, Some(media), w, h);
    let Some(picture) = image::RgbaImage::from_raw(frame.width, frame.height, frame.data) else {
        return;
    };
    let mut png = std::io::Cursor::new(Vec::new());
    if picture.write_to(&mut png, image::ImageFormat::Png).is_ok() {
        let _ = store::write_whole(&entry.thumb(), png.get_ref());
    }
}

/// Turns the file at `path` into a project, or finds the one made from it
/// before. The second value says whether it was already there.
pub(crate) fn keep(root: &Path, path: &Path) -> Result<(Entry, bool), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("could not read the file: {e}"))?;
    let source = store::hash(&bytes);
    if let Some(entry) = store::find_by_source(root, &source) {
        return Ok((entry, true));
    }
    let file_name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let is_xml = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xml"));
    let (scene, package, files) = if is_xml {
        // A bare preset is wrapped, so every project is the same kind of file.
        let xml = String::from_utf8(bytes).map_err(|_| "that XML is not text".to_string())?;
        let scene = parse_scene(&xml).map_err(|e| e.to_string())?;
        let project =
            build_project(&xml, &scene, &[], &[], |_| None).map_err(|e| e.to_string())?;
        let package = write_package(&file_name, &project).map_err(|e| e.to_string())?;
        (scene, package, None)
    } else {
        let package = open_package_bytes(&bytes).map_err(|e| e.to_string())?;
        let media = media_store_for(&package);
        let project = build_project(&package.xml, &package.scene, &[], &[], |uri| {
            media.bytes(uri)
        })
        .map_err(|e| e.to_string())?;
        (package.scene, bytes, Some(project))
    };
    let mut meta = Meta {
        name: name_for(&scene, path),
        source,
        ..Default::default()
    };
    describe(&mut meta, &scene);
    let entry = store::create(root, meta, &package)
        .map_err(|e| format!("could not keep the project: {e}"))?;
    if let Some(project) = files {
        keep_in_library(&entry, &project);
    }
    Ok((entry, false))
}

/// The preset's own title, or the file it came from.
fn name_for(scene: &Scene, path: &Path) -> String {
    if let Some(title) = scene.title.as_deref().map(str::trim) {
        if !title.is_empty() {
            return title.to_string();
        }
    }
    match path.file_stem().map(|s| s.to_string_lossy().into_owned()) {
        // The name downloads are saved under says nothing.
        Some(stem) if stem != "mota-import" => stem,
        _ => "Imported project".into(),
    }
}

impl Player {
    /// The project page's list, read again from disk.
    pub(crate) fn refresh_projects(&mut self) {
        self.projects = store::list(&store::data_dir());
        self.confirm_remove = None;
        // Thumbnails are redrawn as projects are saved.
        self.card_thumbs.clear();
    }

    /// The first run of a Mota that keeps projects: the last thing downloaded
    /// by one that did not is still in the temp folder, so it is taken in.
    pub(crate) fn adopt_last_download(&mut self) {
        let root = store::data_dir();
        if root.join("projects").exists() {
            return;
        }
        let _ = std::fs::create_dir_all(root.join("projects"));
        for name in ["mota-import.alight", "mota-import.xml"] {
            let path = std::env::temp_dir().join(name);
            if path.is_file() {
                if let Err(e) = keep(&root, &path) {
                    println!("could not keep {name}: {e}");
                }
            }
        }
    }

    /// Opens a file from outside: it is kept as a project first.
    pub(crate) fn import(&mut self, path: &Path) {
        match keep(&store::data_dir(), path) {
            Ok((entry, known)) => {
                let name = entry.meta.name.clone();
                if self.open_project(entry) {
                    self.url_open = false;
                    self.url_text.clear();
                    self.url_error = None;
                    self.notice = Some(if known {
                        format!("{name} is already in your projects")
                    } else {
                        format!("added {name} to your projects")
                    });
                }
            }
            Err(e) => {
                println!("failed to import {}: {e}", path.display());
                self.notice = Some(e.clone());
                self.url_error = Some(e);
            }
        }
    }

    pub(crate) fn open_project(&mut self, mut entry: Entry) -> bool {
        self.flush();
        let before = self.opened;
        self.load(&entry.project());
        if self.opened == before {
            self.notice = self.error.clone();
            return false;
        }
        entry.meta.used = store::now_ms();
        if let Err(e) = entry.write_meta() {
            println!("could not note the project as used: {e}");
        }
        let thumbless = !entry.thumb().exists();
        self.current = Some(entry);
        self.confirm_remove = None;
        self.refresh_library();
        // Nothing has changed, but a project with no picture yet gets one.
        if thumbless {
            self.dirty = Some(Instant::now());
        }
        true
    }

    /// Back to the project page.
    pub(crate) fn close_project(&mut self) {
        self.flush();
        self.audio = None;
        if let Some(old) = self.loaded.take() {
            for path in old.soundtrack.into_iter().chain(self.old_sounds.drain(..)) {
                let _ = std::fs::remove_file(path);
            }
        }
        self.history = None;
        self.preview.forget();
        self.current = None;
        self.selected = None;
        self.also.clear();
        self.thumbs.clear();
        self.library.clear();
        self.library_thumbs.clear();
        self.playing = false;
        self.playhead_ms = 0.0;
        self.mark = None;
        self.drag = None;
        self.gesture = None;
        self.style_open = false;
        self.error = None;
        self.notice = None;
        self.refresh_projects();
    }

    pub(crate) fn remove_project(&mut self, entry: &Entry) {
        match store::remove(&store::data_dir(), entry) {
            Ok(()) => self.notice = Some(format!("removed {} (kept in trash)", entry.meta.name)),
            Err(e) => self.notice = Some(format!("could not remove it: {e}")),
        }
        self.refresh_projects();
    }

    fn save_job(&self) -> Option<SaveJob> {
        let loaded = self.loaded.as_ref()?;
        Some(SaveJob {
            xml: loaded.xml.clone(),
            scene: loaded.scene.clone(),
            media: loaded.media.snapshot(),
            replaced: loaded.replaced.clone(),
            pastes: loaded.pastes.clone(),
            xml_name: loaded.xml_name.clone(),
            entry: self.current.clone()?,
        })
    }

    /// Writes an edit that has settled. Returns whether there is news to show.
    pub(crate) fn autosave(&mut self) -> bool {
        if self.saving.as_ref().is_some_and(|s| s.is_finished()) {
            let done = self.saving.take().and_then(|s| s.join().ok());
            if let Some(Err(e)) = done {
                self.notice = Some(format!("autosave failed: {e}"));
            }
            self.refresh_library();
            return true;
        }
        let settled = self.dirty.is_some_and(|at| at.elapsed() >= SETTLE);
        if settled && self.saving.is_none() && self.drag.is_none() {
            self.dirty = None;
            if let Some(job) = self.save_job() {
                let gpu = self.gpu.clone();
                self.saving = std::thread::Builder::new()
                    .name("autosave".into())
                    .spawn(move || job.run(gpu.as_deref()))
                    .ok();
            }
        }
        false
    }

    /// Writes whatever is not written yet, now: before the project is closed.
    pub(crate) fn flush(&mut self) {
        if let Some(Ok(Err(e))) = self.saving.take().map(|s| s.join()) {
            eprintln!("autosave failed: {e}");
            self.dirty = Some(Instant::now());
        }
        if self.dirty.take().is_some() {
            if let Some(job) = self.save_job() {
                if let Err(e) = job.run(self.gpu.as_deref()) {
                    eprintln!("save failed: {e}");
                    self.notice = Some(format!("save failed: {e}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<scene title="Coba" width="100" height="200" totalTime="4000" fps="30">
  <shape id="1" startTime="0" endTime="4000" fillType="color" s=".rect">
    <property name="size" type="vec2" value="20,20" />
  </shape>
</scene>"#;

    #[test]
    fn a_file_becomes_a_project_once() {
        let root = std::env::temp_dir().join(format!("mota-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("preset.xml");
        std::fs::write(&file, XML).unwrap();

        let (entry, known) = keep(&root, &file).unwrap();
        assert!(!known);
        assert_eq!(entry.meta.name, "Coba");
        assert_eq!((entry.meta.width, entry.meta.height), (100, 200));
        assert_eq!(entry.meta.layers, 1);
        let package = am_import::open_package(&entry.project().to_string_lossy()).unwrap();
        assert_eq!(package.scene.all_layers().len(), 1);

        let (again, known) = keep(&root, &file).unwrap();
        assert!(known);
        assert_eq!(again.dir, entry.dir);
        assert_eq!(store::list(&root).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
