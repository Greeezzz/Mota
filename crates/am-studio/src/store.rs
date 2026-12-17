//! The projects Mota keeps, so that one imported once is there the next time.
//!
//! Each is a folder of its own under the data folder:
//!
//! ```text
//! projects/<id>/project.alight   the project, with every edit so far
//! projects/<id>/meta.txt         what the project page shows
//! projects/<id>/thumb.png        a frame of it
//! projects/<id>/library/         every photo, video and sound it has used
//! ```
//!
//! A removed project is moved to `trash/`, never erased.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROJECT: &str = "project.alight";
pub const THUMB: &str = "thumb.png";
const META: &str = "meta.txt";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub name: String,
    /// What the imported file hashed to, so importing it again opens this
    /// project instead of making a second one.
    pub source: String,
    /// Unix milliseconds of the last time it was opened or saved.
    pub used: u64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: i64,
    pub layers: usize,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub dir: PathBuf,
    pub meta: Meta,
}

impl Entry {
    pub fn project(&self) -> PathBuf {
        self.dir.join(PROJECT)
    }

    pub fn thumb(&self) -> PathBuf {
        self.dir.join(THUMB)
    }

    pub fn library(&self) -> PathBuf {
        self.dir.join("library")
    }

    /// Writes `meta.txt` again.
    pub fn write_meta(&self) -> std::io::Result<()> {
        let m = &self.meta;
        let text = format!(
            "name={}\nsource={}\nused={}\nwidth={}\nheight={}\nduration_ms={}\nlayers={}\n",
            m.name.replace(['\r', '\n'], " "),
            m.source,
            m.used,
            m.width,
            m.height,
            m.duration_ms,
            m.layers
        );
        write_whole(&self.dir.join(META), text.as_bytes())
    }
}

/// Where Mota keeps its things. `MOTA_DATA` moves it, which the tests use.
pub fn data_dir() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(dir) = var("MOTA_DATA") {
        return PathBuf::from(dir);
    }
    if let Some(dir) = var("APPDATA") {
        return PathBuf::from(dir).join("Mota");
    }
    if let Some(dir) = var("XDG_DATA_HOME") {
        return PathBuf::from(dir).join("mota");
    }
    var("HOME")
        .map(|home| PathBuf::from(home).join(".local/share/mota"))
        .unwrap_or_else(|| PathBuf::from("mota-data"))
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn hash(bytes: &[u8]) -> String {
    sha1_smol::Sha1::from(bytes).digest().to_string()
}

/// One remembered choice, from `settings.txt` in the data folder.
pub fn setting(name: &str) -> Option<String> {
    read_setting(&data_dir(), name)
}

/// Remembers a choice, keeping the others.
pub fn set_setting(name: &str, value: &str) -> std::io::Result<()> {
    write_setting(&data_dir(), name, value)
}

fn read_setting(dir: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("settings.txt")).ok()?;
    text.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.trim().to_string())
}

fn write_setting(dir: &Path, name: &str, value: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("settings.txt");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut text: String = old
        .lines()
        .filter(|line| line.split_once('=').is_some_and(|(key, _)| key != name))
        .map(|line| format!("{line}\n"))
        .collect();
    text.push_str(&format!("{name}={}\n", value.replace(['\r', '\n'], " ")));
    write_whole(&path, text.as_bytes())
}

/// Writes beside and moves into place, so a failure half way leaves the old
/// file as it was.
pub fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut part = path.as_os_str().to_owned();
    part.push(format!(".{}.part", std::process::id()));
    let part = PathBuf::from(part);
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, path)
}

const LOCK: &str = "open.lock";

/// Notes that this run has the project open. Returns true when an earlier run
/// left its note behind, which means it never got to close the project.
pub fn session_open(dir: &Path) -> bool {
    let lock = dir.join(LOCK);
    let mine = std::process::id().to_string();
    let earlier = std::fs::read_to_string(&lock)
        .ok()
        .is_some_and(|text| text.trim() != mine);
    let _ = write_whole(&lock, mine.as_bytes());
    earlier
}

/// Takes the note away: the project was closed the proper way.
pub fn session_close(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(LOCK));
}

fn read_meta(dir: &Path) -> Option<Meta> {
    let text = std::fs::read_to_string(dir.join(META)).ok()?;
    let mut meta = Meta::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "name" => meta.name = value.to_string(),
            "source" => meta.source = value.to_string(),
            "used" => meta.used = value.parse().unwrap_or(0),
            "width" => meta.width = value.parse().unwrap_or(0),
            "height" => meta.height = value.parse().unwrap_or(0),
            "duration_ms" => meta.duration_ms = value.parse().unwrap_or(0),
            "layers" => meta.layers = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    Some(meta)
}

/// Every project, the last one used first.
pub fn list(root: &Path) -> Vec<Entry> {
    let Ok(dirs) = std::fs::read_dir(root.join("projects")) else {
        return Vec::new();
    };
    let mut out: Vec<Entry> = dirs
        .flatten()
        .map(|d| d.path())
        .filter(|dir| dir.join(PROJECT).is_file())
        .filter_map(|dir| read_meta(&dir).map(|meta| Entry { dir, meta }))
        .collect();
    out.sort_by(|a, b| b.meta.used.cmp(&a.meta.used).then(a.dir.cmp(&b.dir)));
    out
}

pub fn find_by_source(root: &Path, source: &str) -> Option<Entry> {
    list(root).into_iter().find(|e| e.meta.source == source)
}

/// A new project from the bytes of an `.alight` package.
pub fn create(root: &Path, mut meta: Meta, package: &[u8]) -> std::io::Result<Entry> {
    let projects = root.join("projects");
    std::fs::create_dir_all(&projects)?;
    let stem = format!(
        "{:x}-{}",
        now_ms(),
        meta.source.chars().take(6).collect::<String>()
    );
    let mut dir = projects.join(&stem);
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = projects.join(format!("{stem}-{n}"));
    }
    std::fs::create_dir_all(dir.join("library"))?;
    write_whole(&dir.join(PROJECT), package)?;
    meta.used = now_ms();
    let entry = Entry { dir, meta };
    entry.write_meta()?;
    Ok(entry)
}

/// Takes a project off the list by moving its folder to the trash.
pub fn remove(root: &Path, entry: &Entry) -> std::io::Result<()> {
    let trash = root.join("trash");
    std::fs::create_dir_all(&trash)?;
    let name = entry.dir.file_name().unwrap_or_default().to_string_lossy();
    std::fs::rename(&entry.dir, trash.join(format!("{name}-{:x}", now_ms())))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Photo,
    Video,
    Sound,
}

impl Kind {
    pub fn of(name: &str) -> Option<Self> {
        let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" => Self::Photo,
            "mp4" | "mov" | "m4v" | "webm" | "mkv" | "3gp" => Self::Video,
            "mp3" | "m4a" | "aac" | "wav" => Self::Sound,
            _ => return None,
        })
    }
}

/// One file in a project's library.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
}

/// The library, photos first, then videos, then sounds, each by name.
pub fn library(folder: &Path) -> Vec<Item> {
    let Ok(files) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<Item> = files
        .flatten()
        .map(|f| f.path())
        .filter(|path| path.is_file())
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            let kind = Kind::of(&name)?;
            Some(Item { path, name, kind })
        })
        .collect();
    out.sort_by(|a, b| (a.kind as u8, &a.name).cmp(&(b.kind as u8, &b.name)));
    out
}

/// Puts a file into the library, unless the same bytes are there already, and
/// says where it is.
pub fn add_to_library(folder: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    for file in std::fs::read_dir(folder)?.flatten() {
        let same_size = file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64);
        if same_size && std::fs::read(file.path()).is_ok_and(|b| b == bytes) {
            return Ok(file.path());
        }
    }
    let clean: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let mut path = folder.join(&clean);
    if path.exists() {
        path = folder.join(format!("{}-{clean}", &hash(bytes)[..8]));
    }
    write_whole(&path, bytes)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mota-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_kept_project_is_listed_again_and_removed_to_the_trash() {
        let root = fresh("list");
        let meta = Meta {
            name: "#773".into(),
            source: hash(b"one"),
            width: 1080,
            height: 1920,
            duration_ms: 10915,
            layers: 34,
            used: 0,
        };
        let made = create(&root, meta, b"package").unwrap();
        let listed = list(&root);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].meta, made.meta);
        assert_eq!(std::fs::read(listed[0].project()).unwrap(), b"package");
        assert!(find_by_source(&root, &hash(b"one")).is_some());
        assert!(find_by_source(&root, &hash(b"two")).is_none());

        remove(&root, &made).unwrap();
        assert!(list(&root).is_empty());
        assert_eq!(std::fs::read_dir(root.join("trash")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_library_keeps_one_copy_of_the_same_file() {
        let folder = fresh("library");
        let first = add_to_library(&folder, "a.png", b"pixels").unwrap();
        let again = add_to_library(&folder, "b.png", b"pixels").unwrap();
        assert_eq!(first, again);
        let other = add_to_library(&folder, "a.png", b"other").unwrap();
        assert_ne!(first, other);
        add_to_library(&folder, "song.mp3", b"la").unwrap();
        let items = library(&folder);
        assert_eq!(items.len(), 3);
        assert_eq!(items.last().unwrap().kind, Kind::Sound);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_setting_is_kept_and_changed_without_touching_the_others() {
        let dir = std::env::temp_dir().join(format!("mota-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(read_setting(&dir, "preview"), None);
        write_setting(&dir, "preview", "light").unwrap();
        write_setting(&dir, "other", "x").unwrap();
        write_setting(&dir, "preview", "sharp").unwrap();
        assert_eq!(read_setting(&dir, "preview").as_deref(), Some("sharp"));
        assert_eq!(read_setting(&dir, "other").as_deref(), Some("x"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_project_left_open_is_noticed_the_next_time() {
        let dir = std::env::temp_dir().join(format!("mota-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A first run opens it and closes it properly.
        assert!(!session_open(&dir));
        session_close(&dir);
        assert!(!session_open(&dir), "closed the proper way, nothing to report");
        // Opening it again in the same run is not a crash.
        assert!(!session_open(&dir));
        // Another run's note, never taken away, is.
        std::fs::write(dir.join(LOCK), "1").unwrap();
        assert!(session_open(&dir));
        session_close(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
