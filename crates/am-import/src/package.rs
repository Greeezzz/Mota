//! Reads a shared Alight Motion **project package** (`.alight`, or the zip an
//! `.xapk`/`alight.link` download produces) without the app.
//!
//! A package is a plain zip holding the scene XML plus the media it references.
//! Media entries are matched to `<media>` declarations by the SHA-1 `sig` in the
//! filename, which is what the app itself uses as its cache key — so relinking
//! works even when the file was renamed by the person who shared it.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use am_core::scene::Scene;

use crate::{parse_scene, ImportError};

/// A parsed package: the scene plus the media bytes it could resolve.
#[derive(Debug)]
pub struct Package {
    pub scene: Scene,
    /// Content hash (uppercase hex) to raw file bytes.
    pub media: HashMap<String, Vec<u8>>,
    /// `<media>` refs that had no matching entry in the zip.
    pub missing: Vec<String>,
    /// Every entry name in the archive, for diagnostics.
    pub entries: Vec<String>,
}

impl Package {
    /// Media bytes for a scene's `<media>` entry, if present in the package.
    pub fn media_for(&self, m: &am_core::scene::MediaRef) -> Option<&[u8]> {
        let hash = m.content_hash()?;
        self.media.get(&hash.to_uppercase()).map(|v| v.as_slice())
    }

    /// Fraction of media refs that resolved, for a "how complete is this preset"
    /// indicator in the UI.
    pub fn completeness(&self) -> f32 {
        let total = self.scene.media.len();
        if total == 0 {
            return 1.0;
        }
        (total - self.missing.len()) as f32 / total as f32
    }
}

/// Opens a package from bytes (works for `.alight`, `.zip`, `.xapk`).
pub fn open_package_bytes(bytes: &[u8]) -> Result<Package, ImportError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ImportError::Io(format!("not a zip package: {e}")))?;

    let mut entries = Vec::new();
    let mut scene_xml: Option<(String, String)> = None;
    let mut media: HashMap<String, Vec<u8>> = HashMap::new();

    for i in 0..zip.len() {
        let mut file = zip
            .by_index(i)
            .map_err(|e| ImportError::Io(format!("entry {i}: {e}")))?;
        if file.is_dir() {
            continue;
        }
        let name = file.name().to_string();
        entries.push(name.clone());

        // A nested APK/xapk is not a scene package — skip it rather than
        // trying to decompress 140 MB into memory.
        if name.ends_with(".apk") {
            continue;
        }

        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            continue;
        }

        if name.ends_with(".xml") && scene_xml.is_none() {
            let text = String::from_utf8_lossy(&buf).to_string();
            if text.contains("<scene") {
                scene_xml = Some((name, text));
            }
            continue;
        }

        // Media: keyed by the uppercase hex hash in the filename, which is what
        // `<media sig="...">` refers to.
        if let Some(stem) = media_key(&name) {
            media.insert(stem, buf);
        }
    }

    let (xml_name, xml) = scene_xml.ok_or_else(|| {
        ImportError::Io("package has no scene XML (looked for *.xml containing <scene>)".into())
    })?;
    let _ = xml_name;

    let scene = parse_scene(&xml)?;
    let missing = scene
        .media
        .iter()
        .filter(|m| {
            m.content_hash()
                .map(|h| !media.contains_key(&h.to_uppercase()))
                .unwrap_or(true)
        })
        .map(|m| m.uri.clone())
        .collect();

    Ok(Package {
        scene,
        media,
        missing,
        entries,
    })
}

/// Opens a package from disk.
pub fn open_package(path: &str) -> Result<Package, ImportError> {
    let bytes = std::fs::read(path).map_err(|e| ImportError::Io(format!("{path}: {e}")))?;
    open_package_bytes(&bytes)
}

/// Extracts the content hash from a media entry name.
///
/// Handles `abc123.png`, `media/abc123.jpg` and `media/abc123/abc123.png`.
fn media_key(name: &str) -> Option<String> {
    let base = name.rsplit('/').next()?;
    let stem = base.split('.').next()?;
    if stem.len() >= 16 && stem.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(stem.to_uppercase())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(Cursor::new(&mut buf));
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, data) in entries {
                w.start_file(*name, opts).unwrap();
                w.write_all(data).unwrap();
            }
            w.finish().unwrap();
        }
        buf
    }

    const SCENE: &str = r##"<scene title="pkg" width="1080" height="1080" totalTime="2000" fps="30">
  <media uri="am-internal:///AABBCCDDEEFF00112233445566778899AABBCCDD.png"
         filename="AABBCCDDEEFF00112233445566778899AABBCCDD.PNG" type="image/png"
         size="4" sig="AABBCCDDEEFF00112233445566778899AABBCCDD"/>
  <media uri="am-internal:///11112222333344445555666677778888" type="video/mp4"
         sig="11112222333344445555666677778888"/>
  <shape id="1" label="a" startTime="0" endTime="2000" fillType="media"
         fillImage="am-internal:///AABBCCDDEEFF00112233445566778899AABBCCDD.png"/>
</scene>"##;

    #[test]
    fn reads_scene_and_media_from_a_package() {
        let zip = build_zip(&[
            ("project/scene.xml", SCENE.as_bytes()),
            (
                "media/AABBCCDDEEFF00112233445566778899AABBCCDD.png",
                b"PNG!",
            ),
        ]);
        let pkg = open_package_bytes(&zip).unwrap();
        assert_eq!(pkg.scene.title.as_deref(), Some("pkg"));
        assert_eq!(pkg.scene.layers.len(), 1);
        assert_eq!(pkg.media.len(), 1);
        assert_eq!(pkg.media_for(&pkg.scene.media[0]), Some(&b"PNG!"[..]));
    }

    #[test]
    fn reports_media_that_is_missing_from_the_package() {
        let zip = build_zip(&[
            ("scene.xml", SCENE.as_bytes()),
            (
                "media/AABBCCDDEEFF00112233445566778899AABBCCDD.png",
                b"PNG!",
            ),
        ]);
        let pkg = open_package_bytes(&zip).unwrap();
        // The second media ref (video) is not in the zip.
        assert_eq!(pkg.missing.len(), 1);
        assert!(pkg.missing[0].contains("11112222"));
        assert!((pkg.completeness() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn package_without_scene_is_an_error() {
        let zip = build_zip(&[("readme.txt", b"nothing here")]);
        assert!(open_package_bytes(&zip).is_err());
    }

    #[test]
    fn media_key_handles_nested_paths() {
        assert_eq!(
            media_key("media/abcdef0123456789abcdef0123456789.png").as_deref(),
            Some("ABCDEF0123456789ABCDEF0123456789")
        );
        assert_eq!(media_key("scene.xml"), None);
    }
}
