//! Versions of a project: restore points kept beside it.
//!
//! A version is the project's XML at the moment it was kept, in
//! `projects/<id>/versions/<unix ms>-<name>.xml`. Pictures, videos and sounds
//! are not copied: a project only ever adds to its library, so an older version
//! still finds everything it used.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const DIR: &str = "versions";
/// The most versions listed; older ones stay on disk.
pub const LISTED: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub path: PathBuf,
    /// Unix milliseconds it was kept at.
    pub at: u64,
    pub name: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A name that is safe in a file name: letters, digits, spaces and `_ -`.
fn clean(name: &str) -> String {
    let kept: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '_') { c } else { ' ' })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect()
}

/// Keeps `xml` as a version of the project in `project_dir`.
pub fn keep(project_dir: &Path, name: &str, xml: &str) -> std::io::Result<Version> {
    let dir = project_dir.join(DIR);
    std::fs::create_dir_all(&dir)?;
    let at = now_ms();
    let name = clean(name);
    let file = if name.is_empty() {
        format!("{at}.xml")
    } else {
        // A dash in the name would read as the end of the number.
        format!("{at}-{}.xml", name.replace('-', " "))
    };
    let path = dir.join(file);
    let part = path.with_extension("xml.part");
    std::fs::write(&part, xml)?;
    std::fs::rename(&part, &path)?;
    Ok(Version { path, at, name })
}

/// The versions of the project, newest first.
pub fn list(project_dir: &Path) -> Vec<Version> {
    let Ok(read) = std::fs::read_dir(project_dir.join(DIR)) else {
        return Vec::new();
    };
    let mut found: Vec<Version> = read
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()?.to_str()? != "xml" {
                return None;
            }
            let stem = path.file_stem()?.to_str()?.to_string();
            let (number, name) = stem.split_once('-').unwrap_or((stem.as_str(), ""));
            Some(Version {
                at: number.parse().ok()?,
                name: name.to_string(),
                path,
            })
        })
        .collect();
    found.sort_by(|a, b| b.at.cmp(&a.at));
    found
}

pub fn read(version: &Version) -> std::io::Result<String> {
    std::fs::read_to_string(&version.path)
}

/// Takes a version off the list. The file goes to `trash/` inside the
/// versions folder, never erased.
pub fn remove(version: &Version) -> std::io::Result<()> {
    let Some(dir) = version.path.parent() else {
        return Ok(());
    };
    let trash = dir.join("trash");
    std::fs::create_dir_all(&trash)?;
    let name = version.path.file_name().unwrap_or_default();
    std::fs::rename(&version.path, trash.join(name))
}

/// How long ago, in a few words.
pub fn ago(at: u64) -> String {
    let secs = now_ms().saturating_sub(at) / 1000;
    match secs {
        0..=44 => "just now".into(),
        45..=3_599 => format!("{} min ago", (secs / 60).max(1)),
        3_600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mota-versions-{name}-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn versions_are_kept_listed_newest_first_and_removed() {
        let dir = temp("a");
        let first = keep(&dir, "Before the drop", "<scene>one</scene>").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let second = keep(&dir, "", "<scene>two</scene>").unwrap();
        let listed = list(&dir);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0], second);
        assert_eq!(listed[1].name, "Before the drop");
        assert_eq!(read(&first).unwrap(), "<scene>one</scene>");
        remove(&second).unwrap();
        assert_eq!(list(&dir), vec![first]);
        assert!(dir.join(DIR).join("trash").is_dir());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_name_cannot_break_the_file_name() {
        let dir = temp("b");
        let v = keep(&dir, "a/b\\c: d-e*", "x").unwrap();
        assert!(v.path.starts_with(dir.join(DIR)));
        assert_eq!(list(&dir)[0].name, "a b c d e");
        let _ = std::fs::remove_dir_all(dir);
    }
}
