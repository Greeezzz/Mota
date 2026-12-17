//! Many videos from one project: put a photo in a slot, export, and again for
//! the next photo. What a preset needs for each of its photos, done by itself.

use std::path::{Path, PathBuf};

use crate::export::Format;
use crate::slots::{Slot, SlotKind};
use crate::{history, Player, Work};

/// The video formats a batch can make.
pub(crate) const FORMATS: [Format; 5] = [
    Format::Mp4,
    Format::Mov,
    Format::Mkv,
    Format::Webm,
    Format::Gif,
];

/// What the panel has gathered so far.
pub(crate) struct Plan {
    /// The media the photos go into, by its URI.
    pub(crate) slot: Option<String>,
    pub(crate) files: Vec<PathBuf>,
    /// Where the videos go; by default a `variants` folder beside the photos.
    pub(crate) folder: Option<PathBuf>,
    pub(crate) format: Format,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            slot: None,
            files: Vec::new(),
            folder: None,
            format: Format::Mp4,
        }
    }
}

/// A batch under way.
pub(crate) struct Run {
    uri: String,
    files: Vec<PathBuf>,
    folder: PathBuf,
    format: Format,
    /// Which file is being exported now.
    pub(crate) next: usize,
    /// The project as it was, to put back at the end.
    original: history::State,
    made: usize,
    failed: Vec<(String, String)>,
    /// The name of the photo being exported.
    pub(crate) current: String,
}

impl Run {
    pub(crate) fn total(&self) -> usize {
        self.files.len()
    }
}

/// How a batch ended, for the panel.
pub(crate) struct Report {
    pub(crate) made: usize,
    pub(crate) total: usize,
    pub(crate) folder: PathBuf,
    pub(crate) failed: Vec<(String, String)>,
    pub(crate) stopped: bool,
}

/// `name.ext` in `folder`, or `name-2.ext` and on when that is taken.
fn free_path(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = folder.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| folder.join(format!("{stem}-{n}.{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// A file name's own part, safe to use in another name.
fn stem_of(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let clean: String = stem
        .chars()
        .filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control())
        .collect();
    let clean = clean.trim().to_string();
    if clean.is_empty() {
        "video".into()
    } else {
        clean
    }
}

impl Player {
    /// The photo and video slots of the open project.
    pub(crate) fn variant_slots(&self) -> Vec<Slot> {
        let Some(loaded) = &self.loaded else {
            return Vec::new();
        };
        crate::slots::media_slots(&loaded.scene, &loaded.media)
            .into_iter()
            .filter(|s| matches!(s.kind, SlotKind::Photo | SlotKind::Video))
            .collect()
    }

    /// The photos of the plan's slot, for the file dialog.
    fn variant_kind(&self) -> SlotKind {
        let uri = self.variant_plan.slot.as_deref();
        self.variant_slots()
            .into_iter()
            .find(|s| Some(s.uri.as_str()) == uri)
            .map_or(SlotKind::Photo, |s| s.kind)
    }

    /// Opens the Variants panel, aimed at the selected layer's media if it
    /// has some, else the first photo.
    pub(crate) fn open_variants(&mut self) {
        self.export_menu = false;
        if self.variant_run.is_some() {
            return;
        }
        let slots = self.variant_slots();
        if slots.is_empty() {
            self.notice = Some("this project has no photo or video to swap".into());
            return;
        }
        let known = self
            .variant_plan
            .slot
            .as_ref()
            .is_some_and(|u| slots.iter().any(|s| &s.uri == u));
        if !known {
            let selected = self.selected;
            let chosen = slots
                .iter()
                .find(|s| selected.is_some() && s.layer == selected)
                .or_else(|| slots.iter().find(|s| s.kind == SlotKind::Photo))
                .unwrap_or(&slots[0]);
            self.variant_plan.slot = Some(chosen.uri.clone());
            self.variant_plan.files.clear();
        }
        self.variant_report = None;
        self.variants_open = true;
    }

    /// Aims the plan at another slot. Files picked for the old one go.
    pub(crate) fn pick_variant_slot(&mut self, uri: &str) {
        if self.variant_plan.slot.as_deref() != Some(uri) {
            self.variant_plan.slot = Some(uri.to_string());
            self.variant_plan.files.clear();
        }
    }

    /// Asks which files to put in, on a worker so the window stays alive.
    pub(crate) fn pick_variant_files(&mut self) {
        let video = self.variant_kind() == SlotKind::Video;
        let job = self.job.clone();
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new();
            let dialog = if video {
                dialog.add_filter("videos", &["mp4", "mov", "m4v", "webm", "mkv"])
            } else {
                dialog.add_filter("photos", &["png", "jpg", "jpeg", "webp", "bmp", "gif"])
            };
            if let Some(files) = dialog.pick_files() {
                if let Ok(mut slot) = job.lock() {
                    *slot = Some(Ok(Work::VariantFiles(files)));
                }
            }
        });
    }

    /// Asks where the videos go.
    pub(crate) fn pick_variant_folder(&mut self) {
        let job = self.job.clone();
        std::thread::spawn(move || {
            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                if let Ok(mut slot) = job.lock() {
                    *slot = Some(Ok(Work::VariantFolder(folder)));
                }
            }
        });
    }

    pub(crate) fn add_variant_files(&mut self, files: Vec<PathBuf>) {
        for file in files {
            if !self.variant_plan.files.contains(&file) {
                self.variant_plan.files.push(file);
            }
        }
    }

    /// Where the videos will go.
    pub(crate) fn variant_folder(&self) -> Option<PathBuf> {
        self.variant_plan.folder.clone().or_else(|| {
            self.variant_plan
                .files
                .first()
                .and_then(|f| f.parent())
                .map(|p| p.join("variants"))
        })
    }

    /// Starts the batch: the first photo goes in and its export starts.
    pub(crate) fn start_variants(&mut self) {
        if self.export.as_ref().is_some_and(|p| p.outcome().is_none()) {
            self.notice = Some("an export is already running".into());
            return;
        }
        let (Some(uri), Some(folder)) = (self.variant_plan.slot.clone(), self.variant_folder())
        else {
            return;
        };
        if self.variant_plan.files.is_empty() {
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&folder) {
            self.notice = Some(format!("could not make {}: {e}", folder.display()));
            return;
        }
        // What is open now is the state to come back to.
        self.commit(false);
        let Some(loaded) = &self.loaded else { return };
        let original = crate::state_of(loaded);
        self.variant_run = Some(Run {
            uri,
            files: self.variant_plan.files.clone(),
            folder,
            format: self.variant_plan.format,
            next: 0,
            original,
            made: 0,
            failed: Vec::new(),
            current: String::new(),
        });
        self.variants_open = false;
        self.variant_report = None;
        self.next_variant();
    }

    /// Puts the next photo in and starts its export; or ends the batch when
    /// there is none left.
    fn next_variant(&mut self) {
        loop {
            let Some(run) = self.variant_run.as_mut() else {
                return;
            };
            let Some(file) = run.files.get(run.next).cloned() else {
                self.finish_variants(false);
                return;
            };
            let (uri, format, folder) = (run.uri.clone(), run.format, run.folder.clone());
            let stem = stem_of(&file);
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| stem.clone());
            run.current = name.clone();
            let put = self.put_media(&uri, &file, false);
            let Some(run) = self.variant_run.as_mut() else {
                return;
            };
            if !put {
                run.failed.push((name, "could not read that file".into()));
                run.next += 1;
                continue;
            }
            let out = free_path(&folder, &stem, format.ext());
            // The card of the video before it has said its piece.
            self.export = None;
            self.begin_export_video_to(format, Some(out));
            if self.export.is_none() {
                self.finish_variants(true);
            }
            return;
        }
    }

    /// An export of the batch has ended.
    pub(crate) fn variant_step(&mut self, result: Result<(), String>) {
        let Some(run) = self.variant_run.as_mut() else {
            return;
        };
        match result {
            Ok(()) => {
                run.made += 1;
                run.next += 1;
                self.next_variant();
            }
            Err(e) => {
                // A stop is the person's; a failure would repeat for the rest.
                if !e.contains("cancelled") {
                    let name = run.current.clone();
                    run.failed.push((name, e));
                }
                self.finish_variants(true);
            }
        }
    }

    /// Puts the project back as it was and says how it went.
    fn finish_variants(&mut self, stopped: bool) {
        let Some(run) = self.variant_run.take() else {
            return;
        };
        self.export = None;
        self.restore(run.original);
        let report = Report {
            made: run.made,
            total: run.files.len(),
            folder: run.folder,
            failed: run.failed,
            stopped,
        };
        self.notice = Some(if stopped {
            format!("stopped after {} of {} videos", report.made, report.total)
        } else {
            format!("made {} videos", report.made)
        });
        self.variant_report = Some(report);
        self.variants_open = true;
    }

    /// Opens the folder the videos went to.
    pub(crate) fn open_variant_folder(&mut self) {
        let Some(folder) = self.variant_report.as_ref().map(|r| r.folder.clone()) else {
            return;
        };
        let opener = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(opener).arg(folder).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("mota-variants-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = free_path(&dir, "face", "mp4");
        assert_eq!(first, dir.join("face.mp4"));
        std::fs::write(&first, b"x").unwrap();
        let second = free_path(&dir, "face", "mp4");
        assert_eq!(second, dir.join("face-2.mp4"));
        std::fs::write(&second, b"x").unwrap();
        assert_eq!(free_path(&dir, "face", "mp4"), dir.join("face-3.mp4"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_name_is_made_safe_to_reuse() {
        assert_eq!(stem_of(Path::new("/a/b/my:photo?.jpg")), "myphoto");
        assert_eq!(stem_of(Path::new("???.png")), "video");
    }
}
