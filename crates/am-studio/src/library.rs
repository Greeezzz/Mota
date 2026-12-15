//! A project's library: the photos, videos and sounds it has used, ready to be
//! dragged back in. Dropped on a layer a file becomes what the layer shows;
//! dropped on open ground it becomes a new layer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use am_import::edit::{self, NewMedia};

use crate::store::{self, Item, Kind};
use crate::{mime_of, thumbnail, Player, Work};

/// A file being dragged out of the library.
#[derive(Clone, Debug)]
pub(crate) struct Dragged(pub Item);

/// Where something was let go.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Onto {
    /// A media slot: every layer showing that file takes the new one.
    Slot(String),
    /// A layer: it now shows the file.
    Layer(u32),
    /// Open ground: a new layer starting here.
    New { at_ms: i64 },
}

/// A file name short enough for the line at the top of the window.
fn short(name: &str) -> String {
    crate::ui::shorten(name, 22)
}

/// A file read and ready to go into the project.
struct Incoming {
    media: NewMedia,
    bytes: Vec<u8>,
}

fn read(path: &Path) -> Result<Incoming, String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mime = mime_of(path).ok_or_else(|| format!("{name} is not a photo, video or sound"))?;
    let bytes = std::fs::read(path).map_err(|e| format!("could not read {name}: {e}"))?;
    let (dimensions, duration_us) = am_media::describe(path);
    Ok(Incoming {
        media: NewMedia {
            name,
            mime: mime.into(),
            hash: store::hash(&bytes).to_uppercase(),
            size: bytes.len(),
            dimensions,
            duration_us,
        },
        bytes,
    })
}

impl Player {
    pub(crate) fn refresh_library(&mut self) {
        self.library = self
            .current
            .as_ref()
            .map(|entry| store::library(&entry.library()))
            .unwrap_or_default();
    }

    /// Small pictures for the library, decoded once each.
    pub(crate) fn make_library_thumbs(&mut self) {
        for item in &self.library {
            if item.kind == Kind::Sound || self.library_thumbs.contains_key(&item.path) {
                continue;
            }
            let picture = std::fs::read(&item.path).ok().and_then(|bytes| {
                let mut one = am_media::MediaStore::new();
                let hash = store::hash(&bytes);
                one.insert(&hash, mime_of(&item.path), bytes);
                let uri = format!("am-internal:///{hash}");
                one.video_frame(&uri, 0.0).or_else(|| one.image(&uri))
            });
            // A file that would not decode is not tried again.
            self.library_thumbs.insert(
                item.path.clone(),
                picture.map(|picture| thumbnail(&picture)),
            );
        }
    }

    /// Copies files from anywhere into the library; returns those that went in.
    pub(crate) fn add_to_library(&mut self, paths: &[PathBuf]) -> Vec<Item> {
        let Some(folder) = self.current.as_ref().map(|e| e.library()) else {
            return Vec::new();
        };
        let mut put = Vec::new();
        for path in paths {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if Kind::of(&name).is_none() {
                self.notice = Some(format!("{name} is not a photo, video or sound"));
                continue;
            }
            let done = std::fs::read(path)
                .and_then(|bytes| store::add_to_library(&folder, &name, &bytes));
            match done {
                Ok(path) => put.push(path),
                Err(e) => self.notice = Some(format!("could not add {name}: {e}")),
            }
        }
        self.refresh_library();
        self.library
            .iter()
            .filter(|item| put.contains(&item.path))
            .cloned()
            .collect()
    }

    /// Asks for files to put in the library, on a worker thread.
    pub(crate) fn begin_add_to_library(&mut self) {
        let job = self.job.clone();
        self.notice = Some("choosing files...".into());
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .add_filter(
                    "photo, video or sound",
                    &[
                        "png", "jpg", "jpeg", "webp", "gif", "bmp", "mp4", "mov", "m4v", "webm", "mkv",
                        "mp3", "m4a", "aac", "wav",
                    ],
                )
                .pick_files();
            if let Ok(mut slot) = job.lock() {
                *slot = Some(match picked {
                    Some(paths) => Ok(Work::Add(paths)),
                    None => Err("nothing picked".into()),
                });
            }
        });
    }

    /// A press on a library tile: into the selected layers, or as the song.
    pub(crate) fn use_item(&mut self, item: &Item) {
        if item.kind == Kind::Sound {
            self.use_as_song(&item.path);
            return;
        }
        let ids = self.selection();
        if ids.is_empty() {
            self.notice = Some("select a layer first, or drag this onto one".into());
            return;
        }
        self.show_on(&item.path, &ids);
    }

    /// Picks files to put in as a new layer at the playhead.
    pub(crate) fn begin_add_layer(&mut self) {
        let job = self.job.clone();
        self.notice = Some("choosing files...".into());
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .add_filter(
                    "photo or video",
                    &["png", "jpg", "jpeg", "webp", "gif", "bmp", "mp4", "mov", "m4v", "webm", "mkv"],
                )
                .pick_files();
            if let Ok(mut slot) = job.lock() {
                *slot = Some(match picked {
                    Some(paths) => Ok(Work::AddLayer(paths)),
                    None => Err("nothing picked".into()),
                });
            }
        });
    }

    /// A drop from the library.
    pub(crate) fn drop_item(&mut self, item: &Item, onto: Onto) {
        match (item.kind, onto) {
            (_, Onto::Slot(uri)) => self.replace_media(&uri, &item.path),
            (Kind::Sound, _) => self.use_as_song(&item.path),
            (_, Onto::Layer(id)) => {
                // Dropped on one of several selected layers, they all take it.
                let ids = if self.is_selected(id) {
                    self.selection()
                } else {
                    vec![id]
                };
                self.show_on(&item.path, &ids);
            }
            (_, Onto::New { at_ms }) => self.add_layer(&item.path, item.kind, at_ms),
        }
    }

    /// Files dropped from outside the app.
    pub(crate) fn drop_files(&mut self, paths: &[PathBuf], onto: Option<Onto>) {
        let project = paths.iter().find(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "alight" | "xml"))
        });
        if let Some(project) = project {
            self.import(&project.clone());
            return;
        }
        let items = self.add_to_library(paths);
        match (onto, items.as_slice()) {
            (Some(onto), [first, ..]) => self.drop_item(&first.clone(), onto),
            (None, [_, ..]) => {
                self.notice = Some(format!("added {} to the library", items.len()));
            }
            _ => {}
        }
    }

    /// Makes the layers show this photo or video.
    fn show_on(&mut self, path: &Path, ids: &[u32]) {
        let file = match read(path) {
            Ok(file) => file,
            Err(e) => {
                self.notice = Some(e);
                return;
            }
        };
        self.commit(false);
        let Some((uri, done)) = self.restructure(|xml| edit::set_media(xml, ids, &file.media))
        else {
            return;
        };
        if done == 0 {
            self.notice = Some("that layer cannot show a photo or video".into());
            return;
        }
        let name = short(&file.media.name);
        self.hold(&uri, file);
        self.notice = Some(if done == 1 {
            format!("put in {name}")
        } else {
            format!("put {name} in {done} layers")
        });
        self.commit(false);
    }

    /// A new layer on top, showing this photo or video.
    fn add_layer(&mut self, path: &Path, kind: Kind, at_ms: i64) {
        let file = match read(path) {
            Ok(file) => file,
            Err(e) => {
                self.notice = Some(e);
                return;
            }
        };
        let Some(total) = self.loaded.as_ref().map(|l| l.scene.total_time_ms) else {
            return;
        };
        // Let go at the very end, it would never be seen.
        let start = if at_ms >= total - 100 { 0 } else { at_ms.max(0) };
        let mut end = total;
        if let (Kind::Video, Some(us)) = (kind, file.media.duration_us) {
            end = end.min(start + (us / 1000) as i64);
        }
        self.commit(false);
        let span = (start, end.max(start + 1));
        let Some((id, uri)) =
            self.restructure(|xml| edit::add_media_layer(xml, &file.media, span))
        else {
            return;
        };
        let name = short(&file.media.name);
        self.hold(&uri, file);
        self.select(id);
        self.notice = Some(format!("added {name} as a new layer"));
        self.commit(false);
    }

    /// The window a new text or shape lives in: from the playhead to the end,
    /// or the whole project when the playhead is at the very end.
    fn new_layer_span(&self) -> Option<(i64, i64)> {
        let total = self.loaded.as_ref()?.scene.total_time_ms;
        let at = self.playhead_ms as i64;
        let start = if at >= total - 100 { 0 } else { at.max(0) };
        Some((start, total.max(start + 1)))
    }

    /// A new text layer on top, with words to replace.
    pub(crate) fn add_text_layer(&mut self) {
        let Some(span) = self.new_layer_span() else {
            return;
        };
        self.commit(false);
        let Some(id) = self.restructure(|xml| edit::add_text_layer(xml, "Text", span)) else {
            return;
        };
        self.select(id);
        self.notice = Some("added a text layer".into());
        self.commit(false);
    }

    /// A new rectangle on top.
    pub(crate) fn add_shape_layer(&mut self) {
        let Some(span) = self.new_layer_span() else {
            return;
        };
        self.commit(false);
        let Some(id) = self.restructure(|xml| edit::add_shape_layer(xml, span)) else {
            return;
        };
        self.select(id);
        self.notice = Some("added a rectangle".into());
        self.commit(false);
    }

    fn use_as_song(&mut self, path: &Path) {
        let file = match read(path) {
            Ok(file) => file,
            Err(e) => {
                self.notice = Some(e);
                return;
            }
        };
        self.commit(false);
        let Some(uri) = self.restructure(|xml| edit::set_song(xml, &file.media)) else {
            return;
        };
        let name = short(&file.media.name);
        self.hold(&uri, file);
        self.reload_soundtrack(&uri, path);
        self.notice = Some(format!("song: {name}"));
        self.commit(false);
    }

    /// Takes the file's bytes into the project's media under `uri`, unless they
    /// are there already.
    fn hold(&mut self, uri: &str, file: Incoming) {
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        if loaded.media.bytes(uri).is_some() {
            return;
        }
        let mut next = loaded.media.snapshot();
        next.insert(&file.media.hash, Some(&file.media.mime), file.bytes);
        next.alias(crate::slots::file_name(uri), &file.media.hash);
        std::mem::replace(&mut loaded.media, Arc::new(next)).trim();
        self.thumbs.clear();
    }
}
