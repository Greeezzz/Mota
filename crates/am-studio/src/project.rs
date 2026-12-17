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

/// A file kept as a project and read in, on its way to the editor.
pub(crate) struct Opened {
    entry: Entry,
    known: bool,
    loaded: Result<crate::Loaded, String>,
}

/// Where an import has got to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportStep {
    /// A link is being fetched.
    Download,
    /// The file is being kept and read.
    Open,
}

/// An import in flight, for the card that shows it.
pub(crate) struct Importing {
    pub(crate) step: ImportStep,
    /// The host of the link, or the name of the file.
    pub(crate) label: String,
    pub(crate) started: Instant,
    pub(crate) step_started: Instant,
    /// Where the download lands, so its growing size can be read.
    pub(crate) file: Option<PathBuf>,
    /// Size and time of a download that has finished.
    pub(crate) downloaded: Option<(u64, Duration)>,
}

impl Importing {
    pub(crate) fn new(step: ImportStep, label: String, file: Option<PathBuf>) -> Self {
        let now = Instant::now();
        Self {
            step,
            label,
            started: now,
            step_started: now,
            file,
            downloaded: None,
        }
    }
}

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

/// What the new-project sheet holds while it is open.
#[derive(Clone)]
pub(crate) struct Blank {
    pub open: bool,
    pub name: String,
    pub width: String,
    pub height: String,
    pub fps: u32,
    pub seconds: String,
    pub background: usize,
    pub error: Option<String>,
}

impl Default for Blank {
    fn default() -> Self {
        Self {
            open: false,
            name: String::new(),
            width: "1080".into(),
            height: "1920".into(),
            fps: 30,
            seconds: "2".into(),
            background: 0,
            error: None,
        }
    }
}

/// The backgrounds the sheet offers: a name and the colour as RRGGBB.
pub(crate) const BACKGROUNDS: [(&str, &str); 4] = [
    ("Black", "000000"),
    ("White", "FFFFFF"),
    ("Graphite", "1E1E24"),
    ("Cream", "F4EFE6"),
];

/// Longest side Mota lets a new project have, and the longest a project may run.
const MAX_SIDE: u32 = 4096;
const MAX_SECONDS: u32 = 600;

/// The XML of a project with nothing in it yet.
pub(crate) fn blank_xml(name: &str, width: u32, height: u32, fps: u32, seconds: u32, rgb: &str) -> String {
    let title: String = name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            c => c.to_string(),
        })
        .collect();
    format!(
        "<scene title=\"{title}\" width=\"{width}\" height=\"{height}\" fps=\"{fps}\" totalTime=\"{}\" bgcolor=\"#FF{rgb}\"></scene>",
        seconds as u64 * 1000
    )
}

impl Blank {
    /// The numbers the sheet holds, or what is wrong with them.
    fn checked(&self) -> Result<(u32, u32, u32), String> {
        let number = |text: &str, what: &str| -> Result<u32, String> {
            text.trim()
                .parse::<u32>()
                .map_err(|_| format!("{what} needs a whole number"))
        };
        let (w, h) = (number(&self.width, "Width")?, number(&self.height, "Height")?);
        if !(16..=MAX_SIDE).contains(&w) || !(16..=MAX_SIDE).contains(&h) {
            return Err(format!("Width and height go from 16 to {MAX_SIDE}"));
        }
        let secs = number(&self.seconds, "Length")?;
        if !(1..=MAX_SECONDS).contains(&secs) {
            return Err(format!("Length goes from 1 to {MAX_SECONDS} seconds"));
        }
        Ok((w, h, secs))
    }
}

/// Makes the project on disk. The unique `source` keeps two blank projects
/// from being taken for one by the "already in your projects" check.
pub(crate) fn create_blank(root: &Path, blank: &Blank) -> Result<Entry, String> {
    let (w, h, secs) = blank.checked()?;
    let name = match blank.name.trim() {
        "" => "Untitled",
        n => n,
    };
    let rgb = BACKGROUNDS[blank.background.min(BACKGROUNDS.len() - 1)].1;
    let xml = blank_xml(name, w, h, blank.fps, secs, rgb);
    let scene = parse_scene(&xml).map_err(|e| e.to_string())?;
    let project = build_project(&xml, &scene, &[], &[], |_| None).map_err(|e| e.to_string())?;
    let package = write_package("project.xml", &project).map_err(|e| e.to_string())?;
    let mut meta = Meta {
        name: name.to_string(),
        source: format!("blank-{:x}", store::now_ms()),
        ..Default::default()
    };
    describe(&mut meta, &scene);
    store::create(root, meta, &package).map_err(|e| format!("could not make the project: {e}"))
}

impl Player {
    /// Opens the new-project sheet with its last choices.
    pub(crate) fn open_blank_sheet(&mut self) {
        self.blank.error = None;
        self.blank.open = true;
    }

    /// Makes the project the sheet describes and opens it.
    pub(crate) fn create_blank_project(&mut self) {
        match create_blank(&store::data_dir(), &self.blank) {
            Ok(entry) => {
                if self.open_project(entry) {
                    self.blank.open = false;
                    self.blank.error = None;
                    self.notice = Some("new project".into());
                } else {
                    self.blank.error = self.notice.clone();
                }
            }
            Err(e) => self.blank.error = Some(e),
        }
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

    /// Opens a file from outside: it is kept as a project and read on a worker,
    /// so the screen keeps moving while a big preset comes apart.
    pub(crate) fn begin_import(&mut self, path: PathBuf) {
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "the file".into());
        let now = Instant::now();
        let step_was_download = self.importing.as_ref().is_some_and(|i| i.step == ImportStep::Download);
        let mut state = match self.importing.take() {
            Some(state) if step_was_download => state,
            _ => Importing::new(ImportStep::Open, label, None),
        };
        if step_was_download {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            state.downloaded = Some((size, state.step_started.elapsed()));
        }
        state.step = ImportStep::Open;
        state.step_started = now;
        state.file = None;
        self.importing = Some(state);
        self.url_error = None;
        let job = self.job.clone();
        std::thread::Builder::new()
            .name("import".into())
            .spawn(move || {
                let outcome = match keep(&store::data_dir(), &path) {
                    Ok((entry, known)) => {
                        let loaded = crate::read_loaded(&entry.project());
                        Ok(crate::Work::Opened(Box::new(Opened { entry, known, loaded })))
                    }
                    Err(e) => {
                        println!("failed to import {}: {e}", path.display());
                        Err(e)
                    }
                };
                if let Ok(mut slot) = job.lock() {
                    *slot = Some(outcome);
                }
            })
            .ok();
    }

    /// The worker is done: open what it made.
    pub(crate) fn finish_import(&mut self, opened: Opened) {
        let Opened { entry, known, loaded } = opened;
        let name = entry.meta.name.clone();
        self.importing = None;
        if self.open_project_with(entry, loaded) {
            self.url_open = false;
            self.url_text.clear();
            self.url_error = None;
            self.notice = Some(if known {
                format!("{name} is already in your projects")
            } else {
                format!("added {name} to your projects")
            });
        } else {
            self.url_error = self.notice.clone();
        }
    }

    pub(crate) fn open_project(&mut self, entry: Entry) -> bool {
        let loaded = crate::read_loaded(&entry.project());
        self.open_project_with(entry, loaded)
    }

    /// Opens a project whose file has already been read (by a worker).
    pub(crate) fn open_project_with(
        &mut self,
        mut entry: Entry,
        loaded: Result<crate::Loaded, String>,
    ) -> bool {
        self.flush();
        // Leaving the one that is open: it is closed the proper way.
        if let Some(old) = &self.current {
            if old.dir != entry.dir {
                store::session_close(&old.dir);
            }
        }
        let before = self.opened;
        self.take_loaded(&entry.project(), loaded);
        if self.opened == before {
            self.notice = self.error.clone();
            return false;
        }
        // A note left from a run that never closed this project: it ended
        // abruptly. What was settled is on disk; keep it as a version too.
        let left_open = store::session_open(&entry.dir);
        if left_open {
            if let Some(loaded) = &self.loaded {
                let _ = crate::versions::keep(&entry.dir, "Recovered", &loaded.xml);
            }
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
        if left_open {
            self.notice = Some("Mota closed unexpectedly last time: your last autosave is open, and kept as a version".into());
        }
        true
    }

    /// Back to the project page.
    pub(crate) fn close_project(&mut self) {
        self.flush();
        if let Some(open) = &self.current {
            store::session_close(&open.dir);
        }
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
        // A batch has photos in the project that are not the person's edit.
        if self.variant_run.is_some() {
            return false;
        }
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

    /// The window is closing: write what is left, and say the project closed fine.
    pub(crate) fn finish(&mut self) {
        self.flush();
        if let Some(open) = &self.current {
            store::session_close(&open.dir);
        }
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
    #[test]
    fn a_blank_project_is_kept_and_opens_again() {
        let root = std::env::temp_dir().join(format!("mota-blank-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let blank = Blank {
            name: "A \"fine\" <one> & co".into(),
            width: "1080".into(),
            height: "1350".into(),
            fps: 24,
            seconds: "7".into(),
            background: 1,
            ..Default::default()
        };
        let entry = create_blank(&root, &blank).expect("made");
        assert_eq!((entry.meta.width, entry.meta.height, entry.meta.duration_ms), (1080, 1350, 7000));
        let package = am_import::open_package(&entry.project().to_string_lossy()).expect("opens");
        assert_eq!(package.scene.fps, 24.0);
        assert_eq!(package.scene.title.as_deref(), Some("A \"fine\" <one> & co"));
        assert_eq!(package.scene.bg_color.r, 1.0);
        // A second one is its own project.
        let again = create_blank(&root, &blank).expect("made again");
        assert_ne!(entry.dir, again.dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_sheet_refuses_sizes_and_lengths_that_make_no_sense() {
        for (w, h, secs) in [("0", "1920", "10"), ("1080", "99999", "10"), ("abc", "10", "10"), ("1080", "1920", "0"), ("1080", "1920", "100000")] {
            let blank = Blank {
                width: w.into(),
                height: h.into(),
                seconds: secs.into(),
                ..Default::default()
            };
            assert!(blank.checked().is_err(), "{w}x{h} {secs}s");
        }
        assert_eq!(Blank::default().checked(), Ok((1080, 1920, 2)));
    }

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
